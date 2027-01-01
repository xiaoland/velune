//! Decide what a caller-executed tool bridge can honor before translation.
//! Only an optional search declaration may be dropped. Never synthesize a
//! result, rewrite a past call, or identify a hosted tool by its name.
use serde_json::Value;
use velune_ai::Protocol;

const REQUIRED: &str = "The selected tool policy cannot be honored without hosted web search. Choose a provider that supports it.";
const UNSUPPORTED: &str = "CLI subscriptions support caller-executed functions only. Disable hosted tools or choose a compatible provider.";

fn search_type(kind: &str) -> bool {
    matches!(
        kind,
        "web_search"
            | "web_search_preview"
            | "web_search_preview_2025_03_11"
            | "web_search_2025_08_26"
    )
}

fn hosted_function(tool: &Value) -> bool {
    tool["type"]
        .as_str()
        .is_some_and(|kind| !matches!(kind, "function" | "custom"))
}

fn hosted(protocol: Protocol, tool: &Value) -> bool {
    match protocol {
        Protocol::Responses if tool["type"] == "namespace" => {
            // RelayKit flattens caller-owned namespaces and restores them on return.
            tool["tools"]
                .as_array()
                .is_some_and(|items| items.iter().any(hosted_function))
        }
        Protocol::Responses | Protocol::ChatCompletions => hosted_function(tool),
        Protocol::Messages => tool["type"].as_str().is_some_and(|kind| kind != "custom"),
        Protocol::Gemini => tool.as_object().is_some_and(|obj| {
            obj.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "functionDeclarations" | "function_declarations"
                )
            })
        }),
    }
}

fn remove_search(protocol: Protocol, tools: &mut Vec<Value>) -> bool {
    if protocol == Protocol::Gemini {
        // A single Gemini Tool can hold both a search and local declarations.
        let mut removed = false;
        tools.retain_mut(|tool| {
            let Some(fields) = tool.as_object_mut() else {
                return true;
            };
            let before = fields.len();
            for key in [
                "googleSearch",
                "google_search",
                "googleSearchRetrieval",
                "google_search_retrieval",
            ] {
                fields.remove(key);
            }
            removed |= fields.len() < before;
            before == 0 || !fields.is_empty()
        });
        return removed;
    }
    let before = tools.len();
    tools.retain(|tool| {
        let kind = tool["type"].as_str().unwrap_or_default();
        if protocol == Protocol::Messages {
            !matches!(
                kind,
                "web_search_20250305" | "web_search_20260209" | "web_search_20260318"
            )
        } else {
            !search_type(kind)
        }
    });
    tools.len() < before
}

/// Returns whether optional search was omitted from this candidate's request.
pub(super) fn prepare(protocol: Protocol, body: &mut Value) -> Result<bool, &'static str> {
    let choice = &body["tool_choice"];
    let kind = choice.as_str().or_else(|| choice["type"].as_str());
    if kind.is_some_and(search_type)
        || (protocol == Protocol::ChatCompletions && !body["web_search_options"].is_null())
    {
        return Err(REQUIRED);
    }
    let disabled = kind == Some("none");
    let optional = choice.is_null() || kind == Some("auto") || disabled;
    let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) else {
        return Ok(false);
    };
    let removed = remove_search(protocol, tools);
    if removed && !optional {
        return Err(REQUIRED);
    }
    if !disabled && tools.iter().any(|tool| hosted(protocol, tool)) {
        return Err(UNSUPPORTED);
    }
    if removed {
        let empty = tools.is_empty();
        let fields = body.as_object_mut().expect("has a tools field");
        if empty {
            fields.remove("tools");
            fields.remove("tool_choice");
        }
        if protocol == Protocol::Responses
            && let Some(include) = fields.get_mut("include").and_then(Value::as_array_mut)
        {
            include.retain(|item| {
                !matches!(
                    item.as_str(),
                    Some("web_search_call.action.sources" | "web_search_call.results")
                )
            });
            if include.is_empty() {
                fields.remove("include");
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn optional_web_search_preserves_caller_tools_even_with_the_same_name() {
        let local = json!({"name":"web_search","type":"function","parameters":{"type":"object"}});
        let ns = json!({"type":"namespace","name":"tools","tools":[local]});
        for (protocol, search, keep) in [
            (
                Protocol::Responses,
                json!({"type":"web_search_preview"}),
                json!([local, ns]),
            ),
            (
                Protocol::ChatCompletions,
                json!({"type":"web_search"}),
                json!([{"type":"function","function":{"name":"web_search"}}]),
            ),
            (
                Protocol::Messages,
                json!({"type":"web_search_20260209","name":"web_search"}),
                json!([{"name":"search","input_schema":{"type":"object"}}]),
            ),
            (
                Protocol::Gemini,
                json!({"googleSearch":{}}),
                json!([{"functionDeclarations":[{"name":"googleSearch"}]}]),
            ),
        ] {
            let mut body = json!({"tools":keep});
            body["tools"].as_array_mut().unwrap().push(search);
            assert_eq!(prepare(protocol, &mut body), Ok(true));
            assert_eq!(body["tools"], keep);
            assert_eq!(prepare(protocol, &mut body), Ok(false));
        }
        let mut combined =
            json!({"tools":[{"google_search":{},"function_declarations":[{"name":"echo"}]}]});
        assert_eq!(prepare(Protocol::Gemini, &mut combined), Ok(true));
        assert_eq!(
            combined,
            json!({"tools":[{"function_declarations":[{"name":"echo"}]}]})
        );
    }

    #[test]
    fn dropping_a_declaration_does_not_drop_history_or_unrelated_includes() {
        let previous = json!([{"type":"web_search_call","id":"ws_1","status":"completed"}]);
        let mut request = json!({"tools":[{"type":"web_search"}], "tool_choice":"auto","input":previous,
            "include":["web_search_call.action.sources","reasoning.encrypted_content"]});
        assert_eq!(prepare(Protocol::Responses, &mut request), Ok(true));
        assert_eq!(
            request,
            json!({"input":previous,"include":["reasoning.encrypted_content"]})
        );
    }

    #[test]
    fn explicitly_requested_search_and_other_hosted_tools_are_not_silently_removed() {
        for (protocol, mut body) in [
            (
                Protocol::Messages,
                json!({"tools":[{"type":"web_search_20250305","name":"web_search"}],"tool_choice":{"type":"tool","name":"web_search"}}),
            ),
            (
                Protocol::ChatCompletions,
                json!({"web_search_options":{"search_context_size":"high"}}),
            ),
            (
                Protocol::Responses,
                json!({"tools":[{"type":"web_search"},{"type":"image_generation"}]}),
            ),
            (
                Protocol::Responses,
                json!({"tools":[{"type":"namespace","tools":[{"type":"web_search"}]}]}),
            ),
            (
                Protocol::Messages,
                json!({"tools":[{"type":"code_execution_20250522","name":"execute"}]}),
            ),
            (
                Protocol::Gemini,
                json!({"tools":[{"googleSearch":{},"codeExecution":{}}]}),
            ),
        ] {
            assert!(prepare(protocol, &mut body).is_err());
        }
    }
}
