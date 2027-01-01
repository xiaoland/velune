//! A CLI bridge exports caller-executed Messages tools over MCP. Provider
//! tools cannot be represented as functions, even if a schema is present.
use crate::translation::{IncomingRequest, PrepareError, PreparedRequest};
use serde_json::Value;
use velune_ai::NativeErrorKind as Error;

mod incoming;

/// Shared by adapters that expose only caller-owned tools over MCP. Inspect
/// even native Messages requests, which bypass protocol translation.
pub(crate) fn prepare_request(mut input: IncomingRequest) -> Result<PreparedRequest, PrepareError> {
    let omitted = incoming::prepare(input.from, &mut input.body).map_err(|message| {
        PrepareError::Unsupported {
            code: "unsupported_tools",
            message,
        }
    })?;
    let mut prepared = if input.from == velune_ai::Protocol::Messages {
        PreparedRequest::native(input.body)
    } else {
        crate::translation::prepare_cli(input.from, &input.body, input.target_output_limit)
            .map_err(PrepareError::Translation)?
    };
    if omitted {
        prepared.notes.push(crate::translation::ConversionNote {
            field: "tools".into(),
            code: "optional_web_search_omitted".into(),
        });
    }
    Ok(prepared)
}

pub(crate) fn caller_tools(body: &Value) -> Result<&[Value], Error> {
    match body.get("tool_choice").filter(|v| !v.is_null()) {
        None => {}
        Some(choice) => match choice["type"].as_str() {
            Some("none") => return Ok(&[]),
            Some("auto") => {}
            Some(_) => return Err(Error::Unsupported),
            None => return Err(Error::InvalidInput),
        },
    }
    let Some(tools) = body.get("tools") else {
        return Ok(&[]);
    };
    let tools = tools.as_array().ok_or(Error::InvalidInput)?;
    let mut names = std::collections::HashSet::new();
    for tool in tools {
        if let Some(kind) = tool.get("type")
            && kind.as_str().ok_or(Error::InvalidInput)? != "custom"
        {
            return Err(Error::Unsupported);
        }
        let name = tool["name"].as_str().ok_or(Error::InvalidInput)?;
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            || !names.insert(name)
            || !tool["input_schema"].is_object()
        {
            return Err(Error::InvalidInput);
        }
    }
    Ok(tools)
}

#[test]
fn hosted_tools_are_not_functions_and_malformed_functions_are_not_retryable() {
    use serde_json::json;
    for kind in [
        "web_search_20250305",
        "computer_20250124",
        "code_execution_20250522",
    ] {
        let mut body =
            json!({"tools":[{"type":kind,"name":"read","input_schema":{"type":"object"}}]});
        assert!(matches!(caller_tools(&body), Err(Error::Unsupported)));
        body["tool_choice"] = json!({"type":"none"});
        assert!(caller_tools(&body).unwrap().is_empty());
    }
    assert!(matches!(
        caller_tools(&json!({"tools":[{"name":"read"}]})),
        Err(Error::InvalidInput)
    ));
    let local = json!({"tools":[{"name":"web_search","input_schema":{"type":"object"}}]});
    assert_eq!(caller_tools(&local).unwrap().len(), 1);
}
