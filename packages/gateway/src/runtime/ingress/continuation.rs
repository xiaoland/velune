use super::{ExecutionBackends, Ingress, Protocol, Route, Value};
use velune_ai_provider::claude_code::Continuation;

fn tail_tool_result_ids(protocol: Protocol, body: &Value) -> Vec<String> {
    match protocol {
        Protocol::Messages => body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .take_while(|message| message["role"] == "user")
            .filter_map(|message| message["content"].as_array())
            .flatten()
            .filter(|block| block["type"] == "tool_result")
            .filter_map(|block| block["tool_use_id"].as_str().map(str::to_owned))
            .collect(),
        Protocol::ChatCompletions => body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .take_while(|message| matches!(message["role"].as_str(), Some("tool" | "user")))
            .filter(|message| message["role"] == "tool")
            .filter_map(|message| message["tool_call_id"].as_str().map(str::to_owned))
            .collect(),
        Protocol::Responses => body["input"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .take_while(|item| {
                item["role"] == "user"
                    || matches!(
                        item["type"].as_str(),
                        Some("function_call_output" | "custom_tool_call_output")
                    )
            })
            .filter(|item| item["role"] != "user")
            .filter_map(|item| item["call_id"].as_str().map(str::to_owned))
            .collect(),
        Protocol::Gemini => body["contents"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .take_while(|content| matches!(content["role"].as_str(), None | Some("user")))
            .filter_map(|content| content["parts"].as_array())
            .flatten()
            .filter_map(|part| {
                part.get("functionResponse")
                    .or_else(|| part.get("function_response"))?["id"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect(),
    }
}

impl Ingress {
    pub(in crate::runtime) fn backend_session(&self) -> Option<String> {
        self.session
            .as_ref()
            .map(|session| ExecutionBackends::session_key(&self.gateway_id, session))
    }
    pub(super) fn continuation_route(
        &self,
        route: &Route,
        protocol: Protocol,
        body: &Value,
    ) -> Result<Option<Route>, &'static str> {
        let unavailable =
            "CLI tool continuation is unavailable for this session and provider binding";
        let continuation = self.backends.resolve_continuation(
            self.backend_session().as_deref(),
            &tail_tool_result_ids(protocol, body),
        );
        let (binding, model) = match continuation {
            Ok(Continuation::None) => return Ok(None),
            Ok(Continuation::Pinned { binding, model }) => (binding, model),
            Ok(Continuation::Invalidated) => {
                return Err(unavailable);
            }
            Err(_) => {
                return Err("tool results have no matching CLI interaction for this session");
            }
        };
        let Some(mut target) = route
            .iter()
            .find(|target| {
                target.execution_backend.is_cli()
                    && model
                        .as_deref()
                        .is_none_or(|model| target.model.as_str() == model)
                    && self.backend_bindings.get(&target.provider_id) == Some(&binding)
            })
            .cloned()
        else {
            return Err(unavailable);
        };
        target.continuation_required = true;
        Ok(Some(Route::from([target])))
    }
}

#[test]
fn a_following_user_message_does_not_hide_a_tool_result_or_capture_an_older_turn() {
    use serde_json::json;
    for (protocol, body) in [
        (
            Protocol::ChatCompletions,
            json!({"messages":[{"role":"tool","tool_call_id":"old"},{"role":"assistant"},{"role":"tool","tool_call_id":"new"},{"role":"user","content":"correction"}]}),
        ),
        (
            Protocol::Responses,
            json!({"input":[{"type":"function_call_output","call_id":"old"},{"type":"function_call"},{"type":"function_call_output","call_id":"new"},{"role":"user","content":"correction"}]}),
        ),
        (
            Protocol::Gemini,
            json!({"contents":[{"parts":[{"functionResponse":{"id":"old"}}]},{"role":"model"},{"role":"user","parts":[{"function_response":{"id":"new"}}]},{"role":"user","parts":[{"text":"correction"}]}]}),
        ),
    ] {
        assert_eq!(tail_tool_result_ids(protocol, &body), ["new"]);
    }
}
