use crate::native::response::observe_sse;
use serde_json::Value;
use velune_ai::{InvalidContract, NativeErrorKind};

pub fn codex_user_agent(version: &str) -> String {
    format!("codex_cli_rs/{version} Velune/0.1")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Terminal {
    Completed,
    Incomplete,
    Failed,
    Cancelled,
}

fn terminal_from_status(status: &str) -> Option<Terminal> {
    match status {
        "completed" => Some(Terminal::Completed),
        "incomplete" => Some(Terminal::Incomplete),
        "failed" => Some(Terminal::Failed),
        "cancelled" | "canceled" => Some(Terminal::Cancelled),
        _ => None,
    }
}

fn terminal_from_event(event: Option<&str>, value: &Value) -> Option<Terminal> {
    value
        .get("status")
        .and_then(Value::as_str)
        .and_then(terminal_from_status)
        .or_else(|| event.and_then(|name| terminal_from_status(name.strip_prefix("response.")?)))
        .or_else(|| {
            value["type"]
                .as_str()
                .and_then(|name| terminal_from_status(name.strip_prefix("response.")?))
        })
}

pub(crate) fn body_terminal(body: &[u8]) -> Option<Terminal> {
    let value: Value = serde_json::from_slice(body).ok()?;
    value["status"].as_str().and_then(terminal_from_status)
}

pub(crate) async fn stream_terminal<T: AsRef<[u8]>>(
    chunks: impl futures_util::Stream<Item = reqwest::Result<T>>,
) -> Result<bool, NativeErrorKind> {
    let mut terminal = None;
    observe_sse(chunks, |event, value| {
        if let Some(value) = terminal_from_event(Some(event), value) {
            terminal = Some(value);
        }
    })
    .await?;
    terminal
        .map(|terminal| terminal == Terminal::Completed)
        .ok_or(NativeErrorKind::ProviderFailure)
}

pub(crate) fn codex_request(body: &mut Value) -> Result<(), InvalidContract> {
    adapt_codex_request(body, |top_level_fields, input_ids_removed| {
        tracing::info!(
            event = "codex_request_field_omitted",
            ?top_level_fields,
            input_ids_removed
        );
    })
}

fn adapt_codex_request(
    body: &mut Value,
    report_omissions: impl FnOnce(Vec<&'static str>, usize),
) -> Result<(), InvalidContract> {
    let object = body
        .as_object_mut()
        .ok_or(InvalidContract("Responses body"))?;
    if ["previous_response_id", "conversation"]
        .iter()
        .any(|key| object.get(*key).is_some_and(|v| !v.is_null()))
    {
        return Err(InvalidContract("Codex requires full history"));
    }
    let mut top_level_fields = Vec::new();
    let mut input_ids_removed = 0usize;
    for field in [
        "max_output_tokens",
        "max_completion_tokens",
        "temperature",
        "top_p",
        "user",
        "safety_identifier",
        "metadata",
        "prompt_cache_options",
        "prompt_cache_retention",
        "options",
        "previous_response_id",
        "conversation",
    ] {
        if object.remove(field).is_some() {
            top_level_fields.push(field);
        }
    }
    if object
        .get("service_tier")
        .is_some_and(|v| v != "priority" && v != "ultrafast")
    {
        object.remove("service_tier");
        top_level_fields.push("service_tier");
    }
    object
        .entry("instructions")
        .or_insert(Value::String(String::new()));
    object.insert("store".into(), Value::Bool(false));
    object.insert("stream".into(), Value::Bool(true));
    if let Some(Value::String(text)) = object.get("input") {
        object.insert(
            "input".into(),
            serde_json::json!([{"role":"user","content":[{"type":"input_text","text":text}]}]),
        );
    } else if let Some(Value::Array(input)) = object.get_mut("input") {
        for item in input {
            if let Some(item) = item.as_object_mut() {
                if item.get("type").and_then(Value::as_str) == Some("item_reference") {
                    return Err(InvalidContract("Codex requires inline history"));
                }
                input_ids_removed += usize::from(item.remove("id").is_some());
                if item.get("role").and_then(Value::as_str) == Some("system") {
                    item.insert("role".into(), Value::String("developer".into()));
                }
            }
        }
    }
    if !top_level_fields.is_empty() || input_ids_removed > 0 {
        report_omissions(top_level_fields, input_ids_removed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn responses_accept_utf8_bom_before_the_first_event() {
        let chunks = futures_util::stream::iter([
            Ok("\u{feff}event: response.completed\r\n"),
            Ok("data: {}\r\n\r\n"),
        ]);
        assert!(stream_terminal(chunks).await.unwrap());
    }

    #[test]
    fn codex_request_summarizes_omissions_once_and_preserves_inline_history() {
        let mut input =
            vec![json!({"role":"system","content":"synthetic instructions","id":null}); 256];
        input.push(json!({"role":"user","content":"keep this input"}));
        input.push(json!({"type":"function_call_output","call_id":"keep-call","output":"synthetic result"}));
        let mut body = json!({
            "model":"synthetic", "instructions":"caller instructions", "input":input,
            "temperature":0.5, "user":"synthetic user", "service_tier":"synthetic tier",
            "metadata":{"user_id":"synthetic-user"},
            "synthetic extension":{"id":"keep-nested-id"}
        });
        let mut omissions = Vec::new();
        adapt_codex_request(&mut body, |fields, count| omissions.push((fields, count))).unwrap();
        let mut expected_input =
            vec![json!({"role":"developer","content":"synthetic instructions"}); 256];
        expected_input.push(json!({"role":"user","content":"keep this input"}));
        expected_input.push(json!({"type":"function_call_output","call_id":"keep-call","output":"synthetic result"}));
        assert_eq!(
            body,
            json!({
                "model":"synthetic", "instructions":"caller instructions","input":expected_input,
                "synthetic extension":{"id":"keep-nested-id"},"stream":true,"store":false
            })
        );
        assert_eq!(
            omissions,
            [(vec!["temperature", "user", "metadata", "service_tier"], 256)]
        );
    }

    #[test]
    fn codex_request_only_reports_omissions_for_completed_conversions() {
        let unexpected_report = |fields, count| panic!("unexpected omissions: {fields:?}, {count}");
        for tier in ["priority", "ultrafast"] {
            let mut body = json!({"input":"synthetic text","service_tier":tier});
            adapt_codex_request(&mut body, unexpected_report).unwrap();
            assert_eq!(
                body,
                json!({
                    "input":[{"role":"user","content":[{"type":"input_text","text":"synthetic text"}]}],
                    "service_tier":tier, "instructions":"", "store":false, "stream":true
                })
            );
        }
        for (mut body, reason) in [
            (
                json!({"conversation":"synthetic"}),
                "Codex requires full history",
            ),
            (
                json!({"temperature":0, "input":[{"id":"synthetic"},{"type":"item_reference"}]}),
                "Codex requires inline history",
            ),
        ] {
            assert_eq!(
                adapt_codex_request(&mut body, unexpected_report),
                Err(InvalidContract(reason))
            );
        }
    }
}
