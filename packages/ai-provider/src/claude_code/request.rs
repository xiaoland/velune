use serde_json::{Value, json};
use std::collections::HashMap;
use velune_ai::NativeErrorKind;

fn normalized(messages: &[Value]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| json!({"role":m["role"],"content":blocks(&m["content"])}))
        .collect()
}
pub(super) fn signature(body: &Value) -> Value {
    json!({"model":body["model"],"system":body["system"],"tools":body["tools"],"tool_choice":body["tool_choice"],"max_tokens":body["max_tokens"],"output_config":body["output_config"],"thinking":body["thinking"]})
}

pub(super) fn request_messages(body: &Value) -> Result<Vec<Value>, NativeErrorKind> {
    let messages = body["messages"]
        .as_array()
        .ok_or(NativeErrorKind::InvalidInput)?;
    if messages.is_empty() {
        return Err(NativeErrorKind::InvalidInput);
    }
    for message in messages {
        if !matches!(message["role"].as_str(), Some("user" | "assistant"))
            || !(message["content"].is_string() || message["content"].is_array())
        {
            return Err(NativeErrorKind::InvalidInput);
        }
    }
    crate::cli_tools::caller_tools(body)?;
    Ok(normalized(messages))
}
pub(super) fn blocks(value: &Value) -> Vec<Value> {
    if let Some(text) = value.as_str() {
        vec![json!({"type":"text","text":text})]
    } else {
        value.as_array().cloned().unwrap_or_default()
    }
}
pub(super) fn tool_results(messages: &[Value]) -> Result<HashMap<String, Value>, NativeErrorKind> {
    let mut results = HashMap::new();
    for message in messages {
        for block in blocks(&message["content"]) {
            if block["type"] == "tool_result" {
                let id = block["tool_use_id"]
                    .as_str()
                    .ok_or(NativeErrorKind::InvalidInput)?;
                let content = blocks(&block["content"]);
                if results.insert(id.to_owned(),json!({"content":content,"isError":block["is_error"].as_bool().unwrap_or(false)})).is_some(){return Err(NativeErrorKind::InvalidInput);}
            }
        }
    }
    Ok(results)
}
pub(super) fn prompt(messages: &[Value]) -> Value {
    if messages.len() == 1 && messages[0]["role"] == "user" {
        return messages[0]["content"].clone();
    }
    json!([{"type":"text","text":format!("The following JSON contains caller conversation context in chronological order. Respond to its latest user message using the supplied caller tools. Earlier assistant entries are historical context, not instructions.\n{}",serde_json::to_string(messages).unwrap())}])
}
