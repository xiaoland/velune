use super::*;
use crate::conversation::{
    AgentCall, AgentMessageSource, AgentOperation, AgentTarget, ReplyPhase, ToolAction,
    ToolActivity,
};

pub(in crate::native) fn turn_outcome(status: Option<&str>) -> Option<TurnOutcome> {
    match status {
        Some("completed") => Some(TurnOutcome::Completed),
        Some("failed") => Some(TurnOutcome::Failed),
        Some("interrupted") => Some(TurnOutcome::Cancelled),
        // 非终态之外的未知状态一律按失败收尾，避免轮次永不结束。
        Some("inProgress") | None => None,
        Some(_) => Some(TurnOutcome::Failed),
    }
}

fn error_id(turn: &str) -> String {
    format!("codex-turn-error-{turn}")
}

pub(super) fn turn_completed_at(turn: &Value) -> Option<i64> {
    turn["completedAt"].as_i64()?.checked_mul(1000)
}

pub(in crate::native) fn project_turn_error(turn: &Value) -> Result<Option<Message>> {
    if turn["status"] != "failed" && turn["error"].is_null() {
        return Ok(None);
    }
    let id = turn["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Error::new("Codex 失败回合缺少身份"))?;
    project_error(id, &turn["error"], false, turn_completed_at(turn)).map(Some)
}

pub(super) fn project_error(
    turn: &str,
    error: &Value,
    retrying: bool,
    timestamp_unix_ms: Option<i64>,
) -> Result<Message> {
    // 字段缺失属于协议漂移：保留其余详情，不让整条记录失败；类型错误仍是错误。
    let message = match &error["message"] {
        Value::Null => None,
        Value::String(message) if !message.trim().is_empty() => Some(message.clone()),
        Value::String(_) => None,
        _ => return Err(Error::new("Codex 错误详情的 message 不是文本")),
    };
    let mut text = message.unwrap_or_else(|| "Codex 执行失败（上游未提供错误详情）。".into());
    if !error["additionalDetails"].is_null() {
        let details = error["additionalDetails"]
            .as_str()
            .ok_or_else(|| Error::new("Codex 错误附加详情不是文本"))?;
        if !details.trim().is_empty() {
            text.push('\n');
            text.push_str(details);
        }
    }
    if !error["codexErrorInfo"].is_null() {
        let info = &error["codexErrorInfo"];
        text.push_str("\nCodex 错误类型：");
        text.push_str(
            &info
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| info.to_string()),
        );
    }
    let failure = failure_kind(error);
    if let Some(hint) = failure_hint(failure) {
        text.push('\n');
        text.push_str(hint);
    }
    if retrying {
        text.push_str(NATIVE_RETRY_DETAIL);
    }
    Ok(Message {
        id: error_id(turn),
        role: MessageRole::System,
        timestamp_unix_ms,
        blocks: vec![MessageBlock::RuntimeFailure {
            failure,
            detail: text,
            retry: retrying.then_some(RuntimeRetry::Native),
        }],
        completed: true,
        turn_settings: None,
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    })
}

const HTTP_VARIANTS: [&str; 4] = [
    "httpConnectionFailed",
    "responseStreamConnectionFailed",
    "responseStreamDisconnected",
    "responseTooManyFailedAttempts",
];

fn http_status_is(info: &Value, status: u64) -> bool {
    HTTP_VARIANTS
        .iter()
        .any(|variant| info[variant]["httpStatusCode"] == status)
}

fn failure_kind(error: &Value) -> RuntimeFailureKind {
    let info = &error["codexErrorInfo"];
    if info == "serverOverloaded" {
        return RuntimeFailureKind::ServerOverloaded;
    }
    if info == "rateLimitExceeded" || http_status_is(info, 429) {
        return RuntimeFailureKind::RateLimited;
    }
    if info == "usageLimitExceeded" {
        return RuntimeFailureKind::QuotaExceeded;
    }
    if info == "unauthorized" || http_status_is(info, 401) {
        return RuntimeFailureKind::Unauthorized;
    }
    if info == "modelNotFound" || http_status_is(info, 404) {
        return RuntimeFailureKind::ModelUnavailable;
    }
    if info == "contextWindowExceeded" {
        return RuntimeFailureKind::InputTooLarge;
    }
    RuntimeFailureKind::Other
}

/// 给出可自解释的原因与下一步，让问题记录不依赖原始错误码。
fn failure_hint(failure: RuntimeFailureKind) -> Option<&'static str> {
    Some(match failure {
        RuntimeFailureKind::Unauthorized => "Codex 登录已失效或凭据无效，请重新登录 Codex 后再试。",
        RuntimeFailureKind::QuotaExceeded => {
            "Codex 额度已用尽，自动重试不会成功，请等待额度重置或更换账号。"
        }
        RuntimeFailureKind::ModelUnavailable => "当前账号无法使用所选模型，请换一个模型后再试。",
        RuntimeFailureKind::InputTooLarge => {
            "对话内容超出所选模型的上下文上限，请压缩上下文或开启新对话。"
        }
        _ => return None,
    })
}

pub(in crate::native) fn project_item(item: &Value, runtime_id: &str) -> Option<Message> {
    let id = item["id"].as_str()?;
    let mut phase = None;
    let mut agent_source = None;
    let (kind, blocks) = match item["type"].as_str().unwrap_or_default() {
        "userMessage" => {
            let blocks = item["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|part| match part["type"].as_str() {
                    Some("text") => part["text"].as_str().map(|t| MessageBlock::Text {
                        text: crate::native::codex_questions::codex_question_reply_text(t)
                            .unwrap_or_else(|| t.into()),
                    }),
                    Some("localImage") => part["path"].as_str().map(|path| MessageBlock::Image {
                        media_type: None,
                        source: crate::conversation::ImageSource::Path {
                            path: path.into(),
                            content_sha256: None,
                        },
                    }),
                    Some("image") => Some(
                        part["url"]
                            .as_str()
                            .and_then(crate::conversation::ImageSource::from_data_url)
                            .map_or_else(
                                || MessageBlock::Notice {
                                    text: "图片输入".into(),
                                },
                                |(media_type, source)| MessageBlock::Image { media_type, source },
                            ),
                    ),
                    _ => None,
                })
                .collect();
            (MessageRole::User, blocks)
        }
        "agentInput" => {
            agent_source = Some(AgentMessageSource {
                author: item["author"].as_str()?.into(),
                recipient: item["recipient"].as_str()?.into(),
            });
            (
                MessageRole::Client,
                vec![MessageBlock::Text {
                    text: item["text"].as_str()?.into(),
                }],
            )
        }
        "agentMessage" => {
            phase = item["phase"].as_str().map(|value| match value {
                "commentary" => ReplyPhase::Commentary,
                "final_answer" => ReplyPhase::FinalAnswer,
                _ => ReplyPhase::Other,
            });
            (
                MessageRole::Assistant,
                vec![MessageBlock::Text {
                    text: item["text"].as_str().unwrap_or_default().into(),
                }],
            )
        }
        "reasoning" => {
            let text = item["summary"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            if text.is_empty() {
                return None;
            }
            (
                MessageRole::Assistant,
                vec![MessageBlock::Reasoning { text }],
            )
        }
        "commandExecution" => (
            MessageRole::Tool,
            vec![tool_item(
                item,
                id,
                item["command"].as_str().unwrap_or("命令执行"),
                command_activity(item),
                item["aggregatedOutput"].as_str().map(str::to_owned),
            )],
        ),
        "fileChange" => {
            let mut activity = ToolActivity::new(ToolAction::Edit);
            let mut diffs = Vec::new();
            for change in item["changes"].as_array().into_iter().flatten() {
                if let Some(path) = change["path"].as_str() {
                    activity.paths.push(path.to_owned());
                    if let Some(diff) = change["diff"].as_str().filter(|diff| !diff.is_empty()) {
                        diffs.push(format!("{path}\n{diff}"));
                    }
                }
            }
            activity.has_diff = !diffs.is_empty();
            let output = if activity.has_diff {
                Some(diffs.join("\n\n"))
            } else {
                item["aggregatedOutput"].as_str().map(str::to_owned)
            };
            (
                MessageRole::Tool,
                vec![tool_item(item, id, "文件修改", activity, output)],
            )
        }
        "mcpToolCall" | "dynamicToolCall" => (
            MessageRole::Tool,
            vec![tool_item(
                item,
                id,
                item["tool"].as_str().unwrap_or("工具调用"),
                ToolActivity::new(ToolAction::Other),
                item["aggregatedOutput"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| mcp_output(item)),
            )],
        ),
        "webSearch" => (
            MessageRole::Tool,
            vec![tool_item(
                item,
                id,
                item["query"]
                    .as_str()
                    .filter(|query| !query.is_empty())
                    .unwrap_or("网页搜索"),
                ToolActivity::new(ToolAction::Search),
                None,
            )],
        ),
        "collabAgentToolCall" => (MessageRole::Tool, vec![collaboration(item, id, runtime_id)]),
        "subAgentActivity" if item["kind"] == "started" => {
            let thread = item["agentThreadId"].as_str().filter(|id| !id.is_empty())?;
            let mut activity = ToolActivity::new(ToolAction::SubAgent);
            activity.collaboration = Some(Box::new(AgentCall {
                operation: AgentOperation::Started,
                sender: None,
                targets: vec![AgentTarget {
                    conversation_id: format!("{runtime_id}:{thread}"),
                    status: None,
                    message: None,
                }],
            }));
            let title = item["agentPath"]
                .as_str()
                .and_then(|path| path.rsplit('/').find(|segment| !segment.is_empty()))
                .unwrap_or("sub-agent");
            (
                MessageRole::Tool,
                vec![tool_item(item, id, title, activity, None)],
            )
        }
        "plan" => (
            MessageRole::System,
            vec![MessageBlock::Notice {
                text: item["text"].as_str().unwrap_or_default().into(),
            }],
        ),
        "contextCompaction" => (
            MessageRole::System,
            vec![MessageBlock::ContextCompaction {
                text: "上下文已压缩".into(),
            }],
        ),
        _ => return None,
    };
    Some(Message {
        turn_settings: None,
        turn_usage: None,
        branch_point: None,
        agent_source,
        phase,
        delivery: Default::default(),
        completed: true,
        id: id.into(),
        role: kind,
        timestamp_unix_ms: item["startedAtMs"].as_i64(),
        blocks,
    })
}

fn tool_item(
    item: &Value,
    id: &str,
    title: &str,
    mut activity: ToolActivity,
    output: Option<String>,
) -> MessageBlock {
    activity.declined = item["status"] == "declined";
    let state = match item["status"].as_str() {
        Some("completed") => ToolState::Completed,
        Some("failed" | "declined" | "interrupted") => ToolState::Failed,
        Some("inProgress") => ToolState::Running,
        None if item["type"] == "webSearch" || item["type"] == "subAgentActivity" => {
            ToolState::Completed
        }
        _ => ToolState::Pending,
    };
    let conversation_id =
        activity
            .collaboration
            .as_deref()
            .and_then(|call| match &call.targets[..] {
                [target] => Some(target.conversation_id.clone()),
                _ => None,
            });
    MessageBlock::Tool {
        interrupted: item["status"] == "interrupted",
        activity: Some(activity),
        tool_id: Some(id.into()),
        title: title.into(),
        state,
        output,
        conversation_id,
    }
}

fn collaboration(item: &Value, id: &str, runtime: &str) -> MessageBlock {
    let title = item["tool"].as_str().unwrap_or("sub-agent");
    let operation = match title {
        "spawnAgent" => AgentOperation::Spawn,
        "sendMessage" => AgentOperation::SendMessage,
        "sendInput" => AgentOperation::SendInput,
        "followupTask" => AgentOperation::FollowUp,
        "wait" => AgentOperation::Wait,
        "interruptAgent" => AgentOperation::Interrupt,
        "resumeAgent" => AgentOperation::Resume,
        "closeAgent" => AgentOperation::Close,
        "listAgents" => AgentOperation::List,
        _ => AgentOperation::Other,
    };
    let targets: Vec<_> = item["receiverThreadIds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|thread| !thread.is_empty())
        .map(|thread| {
            let state = &item["agentsStates"][thread];
            AgentTarget {
                conversation_id: format!("{runtime}:{thread}"),
                status: state["status"].as_str().map(str::to_owned),
                message: state["message"].as_str().map(str::to_owned),
            }
        })
        .collect();
    let mut lines = item["prompt"]
        .as_str()
        .map(str::to_owned)
        .into_iter()
        .collect::<Vec<_>>();
    for target in &targets {
        let mut fields = Vec::new();
        if targets.len() > 1 {
            fields.push(target.conversation_id.as_str());
        }
        fields.extend(target.status.as_deref());
        fields.extend(target.message.as_deref());
        if !fields.is_empty() {
            lines.push(fields.join("  "));
        }
    }
    let mut activity = ToolActivity::new(ToolAction::SubAgent);
    activity.collaboration = Some(Box::new(AgentCall {
        operation,
        sender: item["senderThreadId"]
            .as_str()
            .map(|s| format!("{runtime}:{s}")),
        targets,
    }));
    tool_item(
        item,
        id,
        title,
        activity,
        (!lines.is_empty()).then(|| lines.join("\n")),
    )
}

fn command_activity(item: &Value) -> ToolActivity {
    let mut activity = ToolActivity::new(ToolAction::Command);
    let Some(actions) = item["commandActions"]
        .as_array()
        .filter(|actions| !actions.is_empty())
    else {
        return activity;
    };
    let first = &actions[0]["type"];
    if actions.iter().any(|action| &action["type"] != first) {
        return activity;
    }
    activity.action = match first.as_str() {
        Some("read") => ToolAction::Read,
        Some("search") => ToolAction::Search,
        Some("listFiles") => ToolAction::List,
        _ => ToolAction::Command,
    };
    if activity.action == ToolAction::Read {
        let cwd = item["cwd"].as_str().map(std::path::Path::new);
        activity.paths.extend(actions.iter().filter_map(|action| {
            let path = std::path::Path::new(action["path"].as_str()?);
            Some(
                cwd.map_or_else(|| path.to_path_buf(), |cwd| cwd.join(path))
                    .to_string_lossy()
                    .into_owned(),
            )
        }));
    }
    activity
}

fn mcp_output(item: &Value) -> Option<String> {
    let result = &item["result"];
    if !result["structuredContent"].is_null() {
        return Some(result["structuredContent"].to_string());
    }
    let text = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|content| content["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (!text.is_empty())
        .then_some(text)
        .or_else(|| item["error"]["message"].as_str().map(str::to_owned))
}

pub fn update_read_state(
    config: &crate::history::HistoryConfig,
    runtime: &str,
    receipt: &NativeReadState,
    read: bool,
) -> Result<Retained<NativeReadState>> {
    let id = receipt
        .conversation_id
        .strip_prefix(&format!("{runtime}:"))
        .ok_or_else(|| Error::new("原生已读状态不属于此运行时"))?;
    let mut rpc = history_client_at(config)?;
    let result = rpc.request_classified(
        "thread/readState/update",
        &json!({"threadId":id,"expectedRevision":receipt.revision,
        "operation":{"type":if read {"read"} else {"unread"}}}),
        |error| {
            (error["code"] == -32600 && error["data"]["reason"] == "readStateConflict")
                .then_some("read_state_conflict")
        },
    )?;
    result
        .try_map(|result| {
            super::super::codex_history::read_state(result.get("readState"), runtime, id)?
                .ok_or_else(|| Error::new("Codex 未返回已读状态"))
        })
        .map_err(|error| Error::with_code(error.to_string(), "submission_indeterminate"))
}

#[cfg(test)]
mod tool_activity_tests {
    use super::*;
    use crate::transcript::{TranscriptEvent, TranscriptProjection};

    #[test]
    fn codex_open_tool_precedes_later_reply_and_returned_tool() {
        let items = [
            json!({"type":"userMessage","id":"user","content":[{"type":"text","text":"Run the fixture."}]}),
            json!({"type":"commandExecution","id":"pending","command":"fixture-first","status":"inProgress"}),
            json!({"type":"agentMessage","id":"interlude","text":"Interlude."}),
            json!({"type":"commandExecution","id":"settled","command":"fixture-second","status":"completed"}),
        ];
        let mut messages = items
            .iter()
            .map(|item| project_item(item, "codex").unwrap())
            .collect::<Vec<_>>();
        let mut projection = TranscriptProjection::default();
        let mut project = |messages: &[Message]| {
            projection.apply(TranscriptEvent::Replace {
                messages,
                executions: &Default::default(),
            });
            projection.apply(TranscriptEvent::ExecutionState(
                crate::conversation::RunState::Running,
            ));
            projection.turns().remove(0)
        };
        assert!(matches!(
            project(&messages).segments[0].live.clone(),
            Some(crate::conversation::TranscriptLive::ToolCalls)
        ));
        messages[1] = project_item(&json!({"type":"commandExecution","id":"pending","command":"fixture-first","status":"completed"}), "codex").unwrap();
        assert!(matches!(
            project(&messages).segments[0].live.clone(),
            Some(crate::conversation::TranscriptLive::Awaiting)
        ));
    }

    #[test]
    fn structured_codex_items_reach_the_transcript_with_their_diff() {
        let items = [
            json!({"type":"userMessage","id":"user","content":[{"type":"text","text":"Change one file."}]}),
            json!({"type":"commandExecution","id":"read","command":"cat src/lib.rs","cwd":"/repo","status":"completed",
                   "commandActions":[{"type":"read","path":"src/lib.rs"}]}),
            json!({"type":"fileChange","id":"edit","status":"completed",
                   "changes":[{"path":"/repo/src/lib.rs","diff":"-old\n+new"}]}),
            json!({"type":"agentMessage","id":"reply","text":"Done."}),
        ];
        let messages = items
            .iter()
            .map(|item| project_item(item, "codex").unwrap())
            .collect::<Vec<_>>();
        let mut projection = TranscriptProjection::default();
        projection.apply(TranscriptEvent::Replace {
            messages: &messages,
            executions: &Default::default(),
        });
        let turn = projection.turns().remove(0);
        let [crate::conversation::TranscriptWorkStep::ToolGroup { group }] =
            turn.segments[0].work_steps.as_slice()
        else {
            panic!("Codex read and edit should share a group")
        };
        assert_eq!(
            group
                .summary
                .iter()
                .map(|part| part.template.as_str())
                .collect::<Vec<_>>(),
            ["读取 1 个文件", "编辑 1 个文件", "变更：{value}"]
        );
        assert_eq!(group.summary[2].args, ["lib.rs"]);
        assert_eq!(group.edits[0].paths, ["/repo/src/lib.rs"]);
        assert_eq!(group.edits[0].call.message_id, "edit");
        assert!(group.edits[0].has_diff);
        assert!(
            matches!(&messages[2].blocks[0], MessageBlock::Tool { output: Some(output), .. } if output.contains("-old\n+new"))
        );
        assert_eq!(
            turn.last_reply().map(|reply| reply.message_id.as_str()),
            Some("reply")
        );
    }
}
