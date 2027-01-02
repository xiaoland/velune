use super::*;

pub(super) fn update_tool(
    messages: &mut [Message],
    id: Option<&str>,
    state: ToolState,
    output: Option<String>,
) -> bool {
    let Some(id) = id else {
        return false;
    };
    for message in messages.iter_mut().rev() {
        for block in &mut message.blocks {
            if let MessageBlock::Tool {
                tool_id,
                state: current,
                interrupted,
                output: current_output,
                ..
            } = block
                && tool_id.as_deref() == Some(id)
            {
                *current = state;
                *interrupted = false;
                if output.is_some() {
                    *current_output = output;
                }
                return true;
            }
        }
    }
    false
}

fn image_blocks(content: &Value) -> Vec<MessageBlock> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "image")
        .map(|block| match block["data"].as_str() {
            Some(data) => MessageBlock::Image {
                media_type: block["mimeType"].as_str().map(str::to_owned),
                source: crate::conversation::ImageSource::Data { data: data.into() },
            },
            None => MessageBlock::Notice {
                text: "图片".into(),
            },
        })
        .collect()
}

pub(super) fn apply_tool_result(
    messages: &mut Vec<Message>,
    native: &Value,
    identity: Option<&str>,
) {
    let id = native["toolCallId"].as_str();
    let state = if native["isError"] == true {
        ToolState::Failed
    } else {
        ToolState::Completed
    };
    let output = text_content(&native["content"]);
    let images = image_blocks(&native["content"]);
    if !update_tool(messages, id, state.clone(), output.clone()) {
        let name = native["toolName"].as_str().unwrap_or("工具");
        let mut blocks = vec![MessageBlock::Tool {
            interrupted: false,
            activity: Some(crate::conversation::ToolActivity::named(
                name,
                &native["arguments"],
            )),
            tool_id: id.map(str::to_owned),
            title: name.into(),
            state,
            output,
            conversation_id: None,
        }];
        blocks.extend(images);
        messages.push(Message {
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            completed: true,
            id: identity
                .map(str::to_owned)
                .unwrap_or_else(|| format!("tool-result-{}", messages.len())),
            role: MessageRole::Tool,
            timestamp_unix_ms: native["timestamp"].as_i64(),
            timestamp_is_observed: false,
            blocks,
        });
    } else {
        attach_tool_images(messages, id, &images);
    }
}

fn attach_tool_images(messages: &mut [Message], id: Option<&str>, images: &[MessageBlock]) {
    let Some(id) = id else { return };
    if images.is_empty() {
        return;
    }
    for message in messages.iter_mut().rev() {
        let owns_call = message.blocks.iter().any(|block| {
            matches!(block, MessageBlock::Tool { tool_id, .. } if tool_id.as_deref() == Some(id))
        });
        if !owns_call {
            continue;
        }
        for image in images {
            let duplicate = message.blocks.iter().any(|existing| existing == image);
            if !duplicate {
                message.blocks.push(image.clone());
            }
        }
        return;
    }
}

pub(super) fn is_custom_message(message: &Value) -> bool {
    matches!(message["role"].as_str(), Some("custom" | "hookMessage"))
}

pub(super) fn is_work_notification(message: &Value) -> bool {
    is_custom_message(message)
        && message["customType"].as_str().is_some_and(|kind| {
            kind == "background-task-notification"
                || kind.starts_with("subagent-")
                || kind.starts_with("subagent_")
        })
}

pub(super) fn is_background_task_notification(message: &Value) -> bool {
    is_custom_message(message) && message["customType"] == "background-task-notification"
}
