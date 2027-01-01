mod bridge;
use bridge::{Session, call};
use serde_json::{Value, json};
use std::fmt;
use velune_ai::Protocol;

fn wire(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::ChatCompletions => "openai",
        Protocol::Responses => "openai_responses",
        Protocol::Messages => "claude",
        Protocol::Gemini => "gemini",
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslationErrorKind {
    Invalid,
    Truncated,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranslationError {
    pub kind: TranslationErrorKind,
    pub field: &'static str,
}
impl TranslationError {
    pub fn request_message(&self) -> &'static str {
        match self.field {
            "max_tokens_required" => {
                "protocol conversion requires max_tokens or a configured model output limit"
            }
            _ => "protocol conversion failed for the selected provider",
        }
    }
}

impl fmt::Display for TranslationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.field)
    }
}
impl std::error::Error for TranslationError {}
fn invalid(field: &'static str) -> TranslationError {
    TranslationError {
        kind: TranslationErrorKind::Invalid,
        field,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversionNote {
    pub field: String,
    pub code: String,
}

fn append_notes(notes: &mut Vec<ConversionNote>, result: &Value) {
    if let Some(values) = result["notes"].as_array() {
        for value in values {
            if let (Some(field), Some(code)) = (value["field"].as_str(), value["code"].as_str()) {
                let note = ConversionNote {
                    field: field.into(),
                    code: code.into(),
                };
                if !notes.contains(&note) {
                    notes.push(note);
                }
            }
        }
    }
}

pub struct PreparedTranslation {
    session: Session,
    notes: Vec<ConversionNote>,
}
impl fmt::Debug for PreparedTranslation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedTranslation")
            .finish_non_exhaustive()
    }
}
impl PreparedTranslation {
    pub fn notes(&self) -> &[ConversionNote] {
        &self.notes
    }
    pub fn translate_json(&mut self, body: &Value) -> Result<Value, TranslationError> {
        let mut result = call(self.session.handle, json!({"op":"response", "body":body}))?;
        append_notes(&mut self.notes, &result);
        Ok(result["body"].take())
    }
    pub fn stream(self, model: String) -> Result<StreamTranslator, TranslationError> {
        call(self.session.handle, json!({"op":"stream", "model":model}))?;
        Ok(StreamTranslator {
            session: self.session,
            notes: self.notes,
        })
    }
}

/// One candidate's wire request, before any credential lookup or process launch.
/// The adapter must inspect the caller's protocol before a lossy translation.
pub struct IncomingRequest {
    pub from: Protocol,
    pub body: Value,
    pub target_output_limit: Option<u32>,
}

#[derive(Debug)]
pub enum PrepareError {
    Unsupported {
        code: &'static str,
        message: &'static str,
    },
    Translation(TranslationError),
}

pub struct PreparedRequest {
    pub body: Value,
    pub notes: Vec<ConversionNote>,
    pub translation: Option<PreparedTranslation>,
}

impl fmt::Debug for PreparedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedRequest")
            .field("notes", &self.notes)
            .finish_non_exhaustive()
    }
}

impl PreparedRequest {
    pub(crate) fn native(body: Value) -> Self {
        Self {
            body,
            notes: Vec::new(),
            translation: None,
        }
    }
}

pub(crate) fn prepare(
    from: Protocol,
    to: Protocol,
    body: &Value,
    target_output_limit: Option<u32>,
) -> Result<PreparedRequest, TranslationError> {
    prepare_request(from, to, body, target_output_limit, false)
}

/// Messages is an internal tool transport for CLI subscriptions. Unlike
/// Anthropic HTTP, a CLI can apply its own output limit when none was supplied.
pub(crate) fn prepare_cli(
    from: Protocol,
    body: &Value,
    target_output_limit: Option<u32>,
) -> Result<PreparedRequest, TranslationError> {
    let mut plan = prepare_request(from, Protocol::Messages, body, target_output_limit, true)?;
    // The target is not necessarily a Claude model. RelayKit may turn a
    // named effort into a thinking budget or omit it for an unknown model.
    // Let the CLI validate the original level against its selected model.
    let effort = match from {
        Protocol::Responses => &body["reasoning"]["effort"],
        Protocol::ChatCompletions => &body["reasoning_effort"],
        Protocol::Gemini => &body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        Protocol::Messages => unreachable!("same protocol"),
    };
    if let Some(level) = effort.as_str() {
        plan.body["output_config"]["effort"] = json!(if from == Protocol::Gemini {
            level.to_ascii_lowercase()
        } else {
            level.to_owned()
        });
    }
    Ok(plan)
}

#[test]
fn cli_tools_keep_explicit_effort_and_leave_an_omitted_output_limit_to_the_cli() {
    let mut body = json!({"model":"fixture", "input":[{"role":"user","content":"hi"}],
        "reasoning":{"effort":"high"}});
    let cli = prepare_cli(Protocol::Responses, &body, None).unwrap();
    assert_eq!(cli.body["output_config"]["effort"], "high");
    assert!(cli.body.get("max_tokens").is_none());
    assert_eq!(
        prepare(Protocol::Responses, Protocol::Messages, &body, None)
            .unwrap_err()
            .field,
        "max_tokens_required"
    );
    body["reasoning"] = json!({});
    body["max_output_tokens"] = json!(4096);
    let cli = prepare_cli(Protocol::Responses, &body, None).unwrap();
    assert_eq!(cli.body["max_tokens"], 4096);
    assert!(cli.body["output_config"]["effort"].is_null());
}

fn prepare_request(
    from: Protocol,
    to: Protocol,
    body: &Value,
    target_output_limit: Option<u32>,
    cli: bool,
) -> Result<PreparedRequest, TranslationError> {
    if from == to {
        return Err(invalid("translation_requires_different_protocols"));
    }
    if !body.is_object() {
        return Err(invalid("request.object"));
    }
    let no_limit = to == Protocol::Messages
        && target_output_limit.is_none()
        && ["max_tokens", "max_completion_tokens", "max_output_tokens"]
            .iter()
            .all(|key| body[*key].is_null())
        && !(from == Protocol::Gemini
            && body["generationConfig"]["maxOutputTokens"]
                .as_u64()
                .is_some_and(|limit| limit > 0));
    if no_limit && !cli {
        return Err(invalid("max_tokens_required"));
    }
    let mut result = call(
        0,
        json!({"op":"prepare", "from":wire(from), "to":wire(to), "body":body, "cli":cli, "limit":target_output_limit.unwrap_or(0)}),
    )?;
    if cli
        && no_limit
        && let Some(request) = result["body"].as_object_mut()
    {
        request.remove("max_tokens");
    }
    let handle = result["handle"]
        .as_u64()
        .and_then(|v| usize::try_from(v).ok())
        .filter(|v| *v != 0)
        .ok_or_else(|| invalid("relaykit.handle"))?;
    let mut notes = vec![];
    append_notes(&mut notes, &result);
    Ok(PreparedRequest {
        body: result["body"].take(),
        notes,
        translation: Some(PreparedTranslation {
            session: Session::new(handle),
            notes: Vec::new(),
        }),
    })
}

pub struct StreamTranslator {
    session: Session,
    notes: Vec<ConversionNote>,
}
impl fmt::Debug for StreamTranslator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamTranslator").finish_non_exhaustive()
    }
}
impl StreamTranslator {
    pub fn notes(&self) -> &[ConversionNote] {
        &self.notes
    }
    pub fn push_event(&mut self, event: &str, data: &str) -> Result<Vec<u8>, TranslationError> {
        self.command(json!({"op":"push", "event":event, "data":data}))
    }
    pub fn finish(&mut self) -> Result<Vec<u8>, TranslationError> {
        self.command(json!({"op":"finish"}))
    }
    fn command(&mut self, command: Value) -> Result<Vec<u8>, TranslationError> {
        let result = call(self.session.handle, command)?;
        append_notes(&mut self.notes, &result);
        let mut bytes = Vec::new();
        if let Some(events) = result["events"].as_array() {
            for event in events {
                if let Some(kind) = event["type"].as_str() {
                    bytes.extend_from_slice(format!("event: {kind}\n").as_bytes());
                }
                bytes.extend_from_slice(format!("data: {event}\n\n").as_bytes());
            }
        }
        if result["done"] == true {
            bytes.extend_from_slice(b"data: [DONE]\n\n");
        }
        Ok(bytes)
    }
}

#[test]
fn cli_tools_unknown_usage_does_not_make_codex_reject_a_completed_turn() {
    for (start, end) in [
        (json!({}), json!({})),
        (json!({"input_tokens":8}), json!({})),
        (json!({"input_tokens":8}), json!({"output_tokens":2})),
    ] {
        let mut stream = prepare_cli(
            Protocol::Responses,
            &json!({"model":"fixture","input":[{"role":"user","content":"hi"}],"stream":true}),
            None,
        )
        .unwrap()
        .translation
        .unwrap()
        .stream("fixture".into())
        .unwrap();
        let mut bytes = Vec::new();
        for event in [
            json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant","model":"fixture","content":[],"stop_reason":null,"stop_sequence":null,"usage":start}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":end}),
            json!({"type":"message_stop"}),
        ] {
            bytes.extend(
                stream
                    .push_event(event["type"].as_str().unwrap(), &event.to_string())
                    .unwrap(),
            );
        }
        bytes.extend(stream.finish().unwrap());
        let completed = std::str::from_utf8(&bytes)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data: ")?).ok())
            .find(|x| x["type"] == "response.completed")
            .unwrap();
        let usage = &completed["response"]["usage"];
        if end["output_tokens"].is_null() {
            assert!(usage.is_null(), "{usage}");
        } else {
            assert_eq!(usage["input_tokens"], 8);
            assert_eq!(usage["output_tokens"], 2);
            assert_eq!(usage["total_tokens"], 10);
        }
    }
}
