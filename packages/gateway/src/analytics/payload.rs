use serde_json::Value;
use velune_ai::Protocol;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextPayloadBytes {
    pub system_tools: u64,
    pub current_input: u64,
    pub history: u64,
    pub tool_results: u64,
}

pub(super) fn measure(protocol: Protocol, body: &Value) -> ContextPayloadBytes {
    let mut result = ContextPayloadBytes {
        system_tools: [
            "system",
            "systemInstruction",
            "instructions",
            "tools",
            "functions",
        ]
        .iter()
        .filter_map(|key| body.get(key))
        .map(bytes)
        .sum(),
        current_input: 0,
        history: 0,
        tool_results: 0,
    };
    let Some(input) = body.get(protocol.input_field()) else {
        return result;
    };
    let Some(entries) = input.as_array() else {
        result.current_input = bytes(input);
        return result;
    };
    let parts_key = if protocol == Protocol::Gemini {
        "parts"
    } else {
        "content"
    };
    let current = entries.iter().rposition(|v| {
        matches!(role(v), Some("user") | None)
            && !is_tool_result(v)
            && (role(v).is_some() || v.is_string() || v.get("content").is_some())
            && parts(v, parts_key).is_none_or(|values| values.iter().any(|p| !is_tool_result(p)))
    });
    for (index, entry) in entries.iter().enumerate() {
        if matches!(role(entry), Some("system" | "developer")) {
            result.system_tools += bytes(entry);
        } else if matches!(role(entry), Some("tool" | "function")) || is_tool_result(entry) {
            result.tool_results += bytes(entry);
        } else {
            let size = bytes(entry);
            let results = parts(entry, parts_key)
                .into_iter()
                .flatten()
                .filter(|v| is_tool_result(v))
                .map(bytes)
                .sum::<u64>();
            result.tool_results += results;
            if current == Some(index) {
                result.current_input += size.saturating_sub(results);
            } else {
                result.history += size.saturating_sub(results);
            }
        }
    }
    result
}

fn parts<'a>(v: &'a Value, key: &str) -> Option<&'a Vec<Value>> {
    v.get(key).and_then(Value::as_array)
}
fn role(v: &Value) -> Option<&str> {
    v.get("role").and_then(Value::as_str)
}
pub(super) fn is_tool_result(v: &Value) -> bool {
    matches!(
        v.get("type").and_then(Value::as_str),
        Some(
            "tool_result"
                | "function_call_output"
                | "custom_tool_call_output"
                | "computer_call_output"
                | "local_shell_call_output"
        )
    ) || v.get("functionResponse").is_some()
}
pub(super) fn bytes(value: &Value) -> u64 {
    struct Counter(u64);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len() as u64;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value).expect("JSON value serializes to byte counter");
    counter.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn attributes_mixed_tool_results_and_utf8_in_provider_payload() {
        let previous = json!({"role":"user","content":"older"});
        let tool = json!({"type":"tool_result","tool_use_id":"id","content":"结果"});
        let current = json!({"role":"user","content":[tool, {"type":"text","text":"输入"}]});
        let system = json!("系统");
        let body = json!({"system":system,"messages":[previous,current]});
        assert_eq!(
            measure(Protocol::Messages, &body),
            ContextPayloadBytes {
                system_tools: bytes(&system),
                history: bytes(&previous),
                current_input: bytes(&current) - bytes(&tool),
                tool_results: bytes(&tool),
            }
        );
    }
}
