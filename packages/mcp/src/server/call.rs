use super::*;
use serde::de::DeserializeOwned;

#[derive(serde::Serialize)]
pub struct Validation {
    pub(crate) path: &'static str,
    pub(super) reason: &'static str,
}

/// Entry-specific dispatch can reuse this without exposing serde's input-dependent errors.
pub fn parse<T: DeserializeOwned>(value: Value) -> std::result::Result<T, Validation> {
    serde_path_to_error::deserialize(value).map_err(|e| {
        use serde_path_to_error::Segment::Map;
        let mut segments = e.path().iter();
        let path = match (segments.next(), segments.next()) {
            (Some(Map { key }), Some(Map { key: child })) if key == "options" => {
                match child.as_str() {
                    "model" => "options.model",
                    "effort" => "options.effort",
                    "permission_mode" => "options.permission_mode",
                    "ignore_daily_limit" => "options.ignore_daily_limit",
                    "collaboration_mode" => "options.collaboration_mode",
                    _ => "options",
                }
            }
            (Some(segment), _) => match segment {
                serde_path_to_error::Segment::Map { key } => [
                    "template",
                    "template_id",
                    "rule",
                    "rule_id",
                    "context",
                    "overrides",
                    "runtime_id",
                    "kind",
                    "filters",
                    "parent",
                    "action",
                    "target",
                    "input",
                    "options",
                    "background",
                    "max_wait_secs",
                    "turn_refs",
                    "idempotency_key",
                    "ref",
                    "view",
                    "file",
                    "bytes",
                    "device",
                    "limit",
                    "answers",
                    "message",
                    "category",
                    "tool",
                    "expected",
                    "severity",
                    "error_code",
                    "value",
                    "definition",
                ]
                .into_iter()
                .find(|k| *k == key),
                _ => None,
            }
            .unwrap_or("$"),
            _ => "$",
        };
        // Serde may quote the input. Only export a fixed classification.
        let detail = e.inner().to_string();
        let reason = [
            ("missing field", "missing_field"),
            ("unknown field", "unknown_field"),
            ("invalid type", "invalid_type"),
            ("unknown variant", "unknown_variant"),
            ("invalid value", "invalid_value"),
            ("invalid length", "invalid_length"),
        ]
        .into_iter()
        .find_map(|(prefix, tag)| detail.starts_with(prefix).then_some(tag))
        .unwrap_or("schema_mismatch");
        Validation { path, reason }
    })
}

#[test]
fn mcp_invalid_option_reports_the_field_without_echoing_input() {
    let error = parse::<Submit>(json!({
        "target":{"runtime_ref":"target"}, "input":{"text":"test"},
        "options":{"permission_mode":["private"]}
    }))
    .unwrap_err();
    assert_eq!(error.path, "options.permission_mode");
    assert_eq!(error.reason, "invalid_type");
}

pub enum Dispatch {
    Standard(Result),
    Protocol(Box<CallToolResponse>),
    /// xurl_instructions returns a bare structured value on success.
    Raw(Result),
    Invalid(Validation),
    Unknown,
}

pub enum Extension {
    Turns(local::Turns),
    Environments(local::Environments),
    FollowUp(local::FollowUp),
    Track(local::Track),
    Instructions,
    ChatGpt(crate::ChatGptAttach),
}

pub(super) enum Action {
    Standard(Request),
    Unknown,
    Watch(crate::Watch),
    Feedback(feedback::Feedback),
    Extension(Extension),
}

pub(super) fn registered<B: Backend>(
    tool: Tool,
    decode: impl Fn(Value) -> std::result::Result<Action, Validation> + Send + Sync + Copy + 'static,
) -> ToolRoute<B> {
    ToolRoute::new_dyn(tool, move |call| Box::pin(invoke(call, decode)))
}

fn intent(value: Option<Value>) -> (&'static str, Option<String>) {
    match value {
        None => ("missing", None),
        Some(Value::Null) => ("null", None),
        Some(Value::String(s)) if s.chars().nth(512).is_some() => ("too_long", None),
        Some(Value::String(s)) if s.trim().is_empty() => ("empty", None),
        Some(Value::String(s)) => ("present", Some(s)),
        _ => ("invalid_type", None),
    }
}

pub async fn call(
    backend: &impl Backend,
    request: CallToolRequestParams,
    context: RequestContext<RoleServer>,
) -> std::result::Result<CallToolResponse, ErrorData> {
    if let Err(error) = backend.authorize(&context) {
        return Ok(tool_result::<Value>(Err(error)).into());
    }
    let router = backend.router();
    let call = ToolCallContext::new(backend, request, context);
    if router.get(call.name()).is_none() {
        return invoke(call, |_| Ok(Action::Unknown)).await;
    }
    router.call(call).await
}

async fn invoke<B: Backend>(
    mut call: ToolCallContext<'_, B>,
    decode: impl FnOnce(Value) -> std::result::Result<Action, Validation> + Send,
) -> std::result::Result<CallToolResponse, ErrorData> {
    let backend = call.service;
    let context = &call.request_context;
    let mut args = call.arguments.take().unwrap_or_default();
    let (status, _intent) = intent(args.remove("intent"));
    let name = call.name();
    let arguments = Value::Object(args);
    #[cfg(feature = "observability")]
    let mut observation = backend
        .recorder()
        .map(|r| r.begin(name, status, _intent.as_deref().map(str::trim), &arguments));

    let answering = call.request_state.is_some() || call.input_responses.is_some();
    let dispatched = if matches!(status, "invalid_type" | "too_long") {
        Dispatch::Invalid(Validation {
            path: "intent",
            reason: status,
        })
    } else {
        match decode(arguments) {
            Err(e) => Dispatch::Invalid(e),
            Ok(Action::Unknown) => Dispatch::Unknown,
            Ok(action)
                if answering && !matches!(action, Action::Extension(Extension::Track(_))) =>
            {
                Dispatch::Standard(Err(Error::new(
                    Code::InvalidArgument,
                    "该工具不接受表单续答",
                )))
            }
            Ok(Action::Standard(Request::Read(read))) if read.reference == CONNECTION_REF => {
                Dispatch::Standard(connection::read(backend, &read, context))
            }
            Ok(Action::Standard(request)) => {
                Dispatch::Standard(backend.execute(request, context).await)
            }
            Ok(Action::Watch(watch)) => {
                let result = backend
                    .execute(Request::Watch(watch), context)
                    .await
                    .and_then(|value| {
                        serde_json::from_value::<crate::WatchResult>(value)
                            .map(|receipt| json!(receipt))
                            .map_err(|_| Error::new(Code::Unavailable, "设备返回的订阅回执无效"))
                    });
                Dispatch::Standard(result)
            }
            Ok(Action::Feedback(_feedback)) => {
                #[cfg(feature = "observability")]
                if let Some(call) = observation.as_mut() {
                    return Ok(tool_result(call.feedback(_feedback).await).into());
                }
                Dispatch::Standard(Err(Error::new(
                    Code::Unavailable,
                    "当前 MCP 服务无法保存本地反馈。",
                )))
            }
            Ok(Action::Extension(op)) => backend.extension(op, &call).await,
        }
    };

    let raw = matches!(dispatched, Dispatch::Raw(_));
    let (result, _validation) = match dispatched {
        Dispatch::Protocol(response) => {
            #[cfg(feature = "observability")]
            if let Some(call) = observation.as_mut() {
                call.finish(&Ok(json!({})), None);
            }
            return Ok(*response);
        }
        Dispatch::Unknown => {
            #[cfg(feature = "observability")]
            if let Some(call) = observation.as_mut() {
                call.unknown();
            }
            return Err(ErrorData::invalid_params("未知 Velune 工具", None));
        }
        Dispatch::Standard(r) | Dispatch::Raw(r) => (r, None),
        Dispatch::Invalid(v) => {
            let message = if v.path == "intent" {
                "intent 须为不超过 512 字符的字符串或 null"
            } else if name == "velune_send_feedback" {
                "反馈参数与 schema 不匹配"
            } else {
                "工具参数与 schema 不匹配"
            };
            (
                Err(Error::new(Code::InvalidArgument, message).with_details(json!(&v))),
                Some(v),
            )
        }
    };
    #[cfg(feature = "observability")]
    if let Some(call) = observation.as_mut() {
        call.finish(&result, _validation.as_ref());
    }
    Ok(match result {
        Ok(value) if raw => CallToolResult::structured(value),
        result => tool_result(result),
    }
    .into())
}
