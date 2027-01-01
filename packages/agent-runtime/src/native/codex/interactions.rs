use super::*;
use crate::conversation::{ApprovalAction, ApprovalContext, InteractionSource};

fn label(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
        .map(str::to_owned)
}

fn approval_context(method: &str, params: &Value) -> Option<ApprovalContext> {
    label(&params["threadId"])?;
    if !matches!(
        params["additionalPermissions"],
        Value::Null | Value::Object(_)
    ) {
        return None;
    }
    let action = if method == "item/fileChange/requestApproval" {
        ApprovalAction::FileChange
    } else {
        match &params["kind"] {
            Value::Null => ApprovalAction::Command,
            Value::String(kind) if kind == "command" => ApprovalAction::Command,
            Value::String(kind) if kind == "writeStdin" => ApprovalAction::WriteStdin,
            _ => return None,
        }
    };
    let grant_root = match &params["grantRoot"] {
        Value::Null => None,
        root if action == ApprovalAction::FileChange => Some(label(root)?),
        _ => return None,
    };
    let environment_id = match &params["environmentId"] {
        Value::Null => None,
        id => Some(label(id)?),
    };
    let network = &params["networkApprovalContext"];
    let (network_host, network_protocol) = if network.is_null() {
        (None, None)
    } else {
        (
            Some(label(&network["host"])?),
            Some(label(&network["protocol"])?),
        )
    };
    Some(ApprovalContext {
        action,
        approval_id: label(&params["approvalId"]),
        environment_id,
        network_host,
        network_protocol,
        grant_root,
    })
}

fn approval_options(params: &Value, session_grant: bool) -> Vec<InteractionOption> {
    let mut options = Vec::<InteractionOption>::new();
    let mut push = |id: &str| {
        // A grantRoot can affect the rest of the session. One-shot controls
        // must not authorize it, even though the wire decision is "accept".
        let (name, approval_kind) = match id {
            "accept" if session_grant => ("允许", None),
            "accept" => ("允许这一次", Some(ApprovalOptionKind::AllowOnce)),
            "decline" => ("拒绝", Some(ApprovalOptionKind::RejectOnce)),
            "cancel" => ("取消", Some(ApprovalOptionKind::Cancel)),
            _ => return,
        };
        if !options.iter().any(|o| o.id == id) {
            options.push(InteractionOption {
                id: id.into(),
                label: name.into(),
                approval_kind,
            });
        }
    };
    match &params["availableDecisions"] {
        Value::Null => ["accept", "decline", "cancel"].into_iter().for_each(push),
        Value::Array(choices) => {
            for choice in choices.iter().filter_map(Value::as_str) {
                push(choice);
            }
        }
        _ => {}
    }
    options
}

fn approval_prompt(context: &ApprovalContext, params: &Value, sub_agent: bool) -> (String, String) {
    let action = match context.action {
        ApprovalAction::Command => "允许执行命令？",
        ApprovalAction::WriteStdin => "允许向运行中的终端写入输入？",
        ApprovalAction::FileChange if context.grant_root.is_some() => "允许本次会话写入此目录？",
        ApprovalAction::FileChange => "允许修改文件？",
    };
    let title = if sub_agent {
        format!("子 Agent：{action}")
    } else {
        action.into()
    };
    let mut lines = Vec::new();
    if let Some(environment) = &context.environment_id {
        lines.push(format!("environmentId = {environment}"));
    }
    if let (Some(host), Some(protocol)) = (&context.network_host, &context.network_protocol) {
        lines.push(format!("{protocol}://{host}"));
    }
    if let Some(root) = &context.grant_root {
        lines.push(root.clone());
    }
    if let Some(permissions) = params["additionalPermissions"].as_object() {
        for (scope, target) in permissions {
            if !target.is_null() {
                lines.push(format!("{scope} = {target}"));
            }
        }
    }
    for key in ["command", "reason", "cwd"] {
        if let Some(text) = params[key].as_str() {
            lines.push(text.into());
        }
    }
    (title, lines.join("\n"))
}

impl NativeSession {
    pub(super) fn codex_request(&mut self, record: &Value, sub_agent: bool) -> Result<()> {
        let method = record["method"].as_str().unwrap_or_default();
        let params = &record["params"];
        let id = record["id"].clone();
        if !self.turn_running()
            && !sub_agent
            && !self.codex.commands.enabled
            && method != "mcpServer/elicitation/request"
        {
            self.rpc.enqueue_rejection(&id, "No active turn")?;
            return Ok(());
        }
        let mut source = self.snapshot.as_ref().and_then(|snapshot| {
            let thread = label(&params["threadId"])?;
            Some(InteractionSource {
                conversation_id: format!("{}:{thread}", snapshot.context_runtime_id),
                turn_id: label(&params["turnId"]),
                sub_agent,
                approval: None,
            })
        });
        match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                let Some(context) = approval_context(method, params) else {
                    self.rpc
                        .enqueue_rejection(&id, "Unsupported approval action or target")?;
                    self.notice("无法确认 Codex 审批的操作或目标，已拒绝请求。");
                    return Ok(());
                };
                let options = approval_options(params, context.grant_root.is_some());
                if options.is_empty() {
                    self.rpc
                        .enqueue_rejection(&id, "Unsupported approval decisions")?;
                    self.notice("此 Codex 审批方式尚不受支持。");
                    return Ok(());
                }
                let (title, detail) = approval_prompt(&context, params, sub_agent);
                if let Some(source) = &mut source {
                    source.approval = Some(context);
                }
                self.add_interaction_from(
                    PendingRequest {
                        background: sub_agent,
                        id,
                        method: method.into(),
                        options: options.iter().map(|o| o.id.clone()).collect(),
                        question_ids: Vec::new(),
                        payload: serde_json::json!({"itemId": params["itemId"]}),
                    },
                    InteractionKind::Approval {
                        mode: Default::default(),
                        title,
                        detail,
                        options,
                    },
                    source,
                );
            }
            "mcpServer/elicitation/request" => match crate::elicitation::questions(params) {
                Ok(questions) => self.add_interaction_from(
                    PendingRequest {
                        background: true,
                        id,
                        method: method.into(),
                        options: Vec::new(),
                        question_ids: questions.iter().map(|q| q.id.clone()).collect(),
                        payload: params.clone(),
                    },
                    InteractionKind::UserInput { questions },
                    source,
                ),
                Err(error) => {
                    self.rpc.enqueue_response(
                        &id,
                        &json!({"action":"cancel","content":null,"_meta":null}),
                    )?;
                    self.notice(error.detail());
                }
            },
            "item/tool/requestUserInput" => {
                let blocking = params["isBlocking"].as_bool().unwrap_or(true);
                let Some(raw_questions) = params["questions"].as_array() else {
                    // 协议漂移不应让整条记录失败：明确拒绝这一个请求。
                    self.rpc.enqueue_rejection(&id, "Invalid questions")?;
                    return Ok(());
                };
                let questions = raw_questions
                    .iter()
                    .map(|q| {
                        let options = q["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|o| {
                                o["label"].as_str().map(|label| InteractionOption {
                                    id: label.into(),
                                    label: label.into(),
                                    approval_kind: None,
                                })
                            })
                            .collect();
                        InteractionQuestion {
                            id: q["id"].as_str().unwrap_or_default().into(),
                            text: q["question"].as_str().unwrap_or_default().into(),
                            options,
                            secret: q["isSecret"].as_bool().unwrap_or(false),
                            default_text: None,
                            multiline: false,
                            allow_other: q["isOther"].as_bool().unwrap_or(false),
                            multiple: false,
                        }
                    })
                    .collect::<Vec<_>>();
                let unique = questions
                    .iter()
                    .map(|q| q.id.as_str())
                    .collect::<std::collections::HashSet<_>>();
                if questions.is_empty()
                    || questions.iter().any(|q| q.id.is_empty())
                    || unique.len() != questions.len()
                {
                    self.rpc.enqueue_rejection(&id, "Invalid questions")?;
                    return Ok(());
                }
                self.add_interaction_from(
                    PendingRequest {
                        background: sub_agent || !blocking,
                        id,
                        method: method.into(),
                        options: Vec::new(),
                        question_ids: questions.iter().map(|q| q.id.clone()).collect(),
                        payload: Value::Null,
                    },
                    if blocking {
                        InteractionKind::UserInput { questions }
                    } else {
                        InteractionKind::AsyncUserInput {
                            questions,
                            delivery: crate::conversation::AsyncQuestionDelivery::NativeReply,
                        }
                    },
                    source,
                );
            }
            _ => {
                self.rpc
                    .enqueue_rejection(&id, "This interaction is not supported by Velune")?;
                self.notice("运行时请求了一种尚未支持的交互，已明确拒绝。");
            }
        }
        Ok(())
    }

    pub(in crate::native) fn codex_reply(
        &mut self,
        pending: &PendingRequest,
        reply: RuntimeInteractionReply,
    ) -> Result<()> {
        let result = Self::codex_reply_result(pending, reply)?;
        self.rpc.respond(&pending.id, &result)
    }

    pub(super) fn codex_reply_result(
        pending: &PendingRequest,
        reply: RuntimeInteractionReply,
    ) -> Result<Value> {
        let result = if pending.method == "mcpServer/elicitation/request" {
            crate::elicitation::reply(&pending.payload, reply)?
        } else if pending.method == "item/tool/requestUserInput" {
            match reply {
                RuntimeInteractionReply::Answers { answers } => {
                    let mut map = serde_json::Map::new();
                    for answer in answers {
                        if !pending.question_ids.contains(&answer.question_id)
                            || map.contains_key(&answer.question_id)
                        {
                            return Err(Error::new("用户输入答案与当前问题不匹配"));
                        }
                        map.insert(answer.question_id, json!({"answers":answer.values}));
                    }
                    if map.len() != pending.question_ids.len() {
                        return Err(Error::new("请回答所有问题"));
                    }
                    json!({"answers":map})
                }
                RuntimeInteractionReply::Cancel => json!({"answers":{}}),
                _ => return Err(Error::new("此请求需要用户输入答案")),
            }
        } else {
            let decision = match reply {
                RuntimeInteractionReply::Decision { option_id } => {
                    if !pending.options.contains(&option_id) {
                        return Err(Error::new("审批选项已经失效"));
                    }
                    option_id
                }
                RuntimeInteractionReply::Cancel => pending
                    .options
                    .iter()
                    .find(|choice| choice.as_str() == "cancel")
                    .or_else(|| {
                        pending
                            .options
                            .iter()
                            .find(|choice| choice.as_str() == "decline")
                    })
                    .cloned()
                    .ok_or_else(|| Error::new("此审批请求没有可拒绝的选项"))?,
                _ => return Err(Error::new("此请求需要审批决定")),
            };
            json!({"decision":decision})
        };
        Ok(result)
    }
}
