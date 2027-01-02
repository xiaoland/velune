use super::*;

fn claude_error_text(error: &Value) -> String {
    error
        .as_str()
        .or_else(|| error["message"].as_str())
        .map_or_else(|| error.to_string(), str::to_owned)
}

fn claude_api_error_status(record: &Value) -> Option<u64> {
    record["api_error_status"]
        .as_u64()
        .or_else(|| record["error_status"].as_u64())
}

pub(super) fn claude_error_blocks(record: &Value) -> Vec<MessageBlock> {
    let mut details = Vec::new();
    if record["type"] == "assistant" {
        for block in claude_blocks(&record["message"]["content"], None) {
            if let MessageBlock::Text { text } = block {
                details.push(text);
            }
        }
        if let Some(code) = record["error"].as_str() {
            details.push(format!("Claude Code 错误类型：{code}"));
        }
    } else {
        // Native error entries are diagnostics: keep whatever shape arrives rather than
        // failing the whole connection over it.
        match &record["errors"] {
            Value::Null => {}
            Value::Array(errors) => details.extend(errors.iter().map(claude_error_text)),
            other => details.push(claude_error_text(other)),
        }
        if let Some(result) = record["result"].as_str() {
            details.push(result.into());
        }
        if let Some(code) = record["subtype"].as_str().filter(|code| *code != "success") {
            details.push(format!("Claude Code 错误类型：{code}"));
        }
        if let Some(status) = claude_api_error_status(record) {
            details.push(format!("HTTP {status}"));
        }
    }
    details
        .into_iter()
        .filter(|text| !text.trim().is_empty())
        .map(|text| MessageBlock::Notice {
            text: crate::conversation::sanitize_upstream_failure_text(&text),
        })
        .collect()
}

pub(crate) fn claude_failure_evidence(record: &Value) -> (RuntimeFailureKind, String) {
    let blocks = claude_error_blocks(record);
    let failure = claude_failure_kind(record, &blocks);
    let detail = blocks
        .iter()
        .filter_map(|block| match block {
            MessageBlock::Notice { text } | MessageBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (failure, detail)
}

pub(super) fn claude_failure_kind(record: &Value, blocks: &[MessageBlock]) -> RuntimeFailureKind {
    if let Some(failure) =
        claude_api_error_status(record).and_then(crate::conversation::http_status_failure_kind)
    {
        return failure;
    }
    let detail = blocks
        .iter()
        .filter_map(|block| match block {
            MessageBlock::Notice { text } | MessageBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    crate::conversation::classify_upstream_failure_text(&detail)
}

pub(super) fn claude_blocks(content: &Value, agent: Option<String>) -> Vec<MessageBlock> {
    fn visible(text: &Value) -> Option<&str> {
        text.as_str().filter(|text| !text.trim().is_empty())
    }
    if content.is_string() {
        return visible(content)
            .map(|text| MessageBlock::Text { text: text.into() })
            .into_iter()
            .collect();
    }
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| match block["type"].as_str() {
            Some("text") => {
                visible(&block["text"]).map(|text| MessageBlock::Text { text: text.into() })
            }
            Some("image") if block["source"]["type"] == "base64" => Some(MessageBlock::Image {
                media_type: block["source"]["media_type"].as_str().map(str::to_owned),
                source: ImageSource::Data {
                    data: block["source"]["data"].as_str()?.into(),
                },
            }),
            Some("thinking") => visible(&block["thinking"])
                .map(|text| MessageBlock::Reasoning { text: text.into() }),
            Some("tool_use") => Some(MessageBlock::Tool {
                interrupted: false,
                activity: Some(crate::conversation::ToolActivity::named(
                    block["name"].as_str().unwrap_or_default(),
                    &block["input"],
                )),
                tool_id: block["id"].as_str().map(str::to_owned),
                title: crate::conversation::ToolActivity::command_title(
                    block["name"].as_str().unwrap_or("工具操作"),
                    &block["input"],
                )
                .into(),
                state: ToolState::Running,
                output: None,
                conversation_id: None,
            }),
            Some("tool_result") => Some(MessageBlock::Tool {
                interrupted: false,
                activity: None,
                tool_id: block["tool_use_id"].as_str().map(str::to_owned),
                title: "工具结果".into(),
                state: if block["is_error"] == true {
                    ToolState::Failed
                } else {
                    ToolState::Completed
                },
                output: tool_output(&block["content"]),
                conversation_id: agent.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// Readable tool output. Inline image bytes stay in the provider's own file: nobody can
/// read base64, and retaining screenshots here dominated the memory of long sessions.
/// Mirrors `tool_output` in claude_history.py; both pass resources/claude_tool_output.json.
fn tool_output(content: &Value) -> Option<String> {
    let items = match content {
        Value::Null => return None,
        Value::String(text) => return Some(text.clone()),
        Value::Array(items) => items,
        other => return Some(other.to_string()),
    };
    let parts: Vec<String> = items
        .iter()
        .map(|item| {
            let image = (item["type"] == "image")
                .then(|| item["source"]["data"].as_str())
                .flatten();
            if let Some(data) = image {
                let media = item["source"]["media_type"].as_str().unwrap_or("image");
                let kilobytes = (data.len() * 3 / 4).div_ceil(1024).max(1);
                format!("[图片 {media}，{kilobytes} KB]")
            } else if let Some(text) = item["text"].as_str().filter(|_| item["type"] == "text") {
                text.to_owned()
            } else {
                item.to_string()
            }
        })
        .collect();
    Some(parts.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_results_describe_screenshots_instead_of_retaining_their_base64() {
        let cases: Value =
            serde_json::from_str(include_str!("../../../resources/claude_tool_output.json"))
                .unwrap();
        for case in cases.as_array().unwrap() {
            let blocks = claude_blocks(
                &json!([{"type":"tool_result","tool_use_id":"t","content":case["content"]}]),
                None,
            );
            let MessageBlock::Tool { output, .. } = &blocks[0] else {
                panic!("tool result stays a tool block");
            };
            assert_eq!(output.as_deref(), case["output"].as_str());
        }
    }

    #[test]
    fn failure_blocks_prefer_structured_status_and_redact_credentials() {
        let record = json!({
            "type":"assistant",
            "error":"authentication_failed",
            "api_error_status":401,
            "message":{"content":[{"type":"text","text":"Login expired. Authorization: Bearer claude-secret"}]}
        });
        let blocks = claude_error_blocks(&record);
        assert_eq!(
            claude_failure_kind(&record, &blocks),
            RuntimeFailureKind::Unauthorized
        );
        let detail = blocks
            .iter()
            .filter_map(|block| match block {
                MessageBlock::Notice { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(detail.contains("Login expired"), "{detail}");
        assert!(
            detail.contains("Authorization: Bearer [redacted]"),
            "{detail}"
        );
        assert!(!detail.contains("claude-secret"), "{detail}");
    }

    #[test]
    fn failure_text_does_not_treat_embedded_digits_as_http_statuses() {
        for text in ["request 84291 rejected", "after 14012ms"] {
            let record = json!({
                "type":"assistant",
                "message":{"content":[{"type":"text","text":text}]}
            });
            let blocks = claude_error_blocks(&record);
            assert_eq!(
                claude_failure_kind(&record, &blocks),
                RuntimeFailureKind::Other,
                "{text}"
            );
        }
    }
}
