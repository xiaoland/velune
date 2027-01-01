use super::*;

fn claude_questions(request: &Value) -> Result<Vec<InteractionQuestion>> {
    let mut ids = std::collections::BTreeSet::new();
    let questions = request["input"]["questions"]
        .as_array()
        .ok_or_else(|| Error::new("Claude 用户问题格式无效"))?
        .iter()
        .map(|question| {
            let text = question["question"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| Error::new("Claude 用户问题为空"))?;
            // Claude keys the returned map by the question text. Duplicates
            // within one request cannot be answered independently.
            if !ids.insert(text) {
                return Err(Error::new("Claude 的同一请求包含重复问题"));
            }
            // Labels are also option ids on the wire. Silently discarding an
            // invalid option or conflating two labels changes the question.
            let mut labels = std::collections::BTreeSet::new();
            let mut options = Vec::new();
            if let Some(choices) = question.get("options") {
                for option in choices
                    .as_array()
                    .ok_or_else(|| Error::new("Claude 问题选项格式无效"))?
                {
                    let label = option["label"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty() && labels.insert(*s))
                        .ok_or_else(|| Error::new("Claude 问题选项为空或重复"))?;
                    options.push(InteractionOption {
                        id: label.into(),
                        label: label.into(),
                        approval_kind: None,
                    });
                }
            }
            Ok(InteractionQuestion {
                id: text.into(),
                text: text.into(),
                options,
                secret: question["secret"].as_bool().unwrap_or(false)
                    || question["isSecret"].as_bool().unwrap_or(false),
                default_text: None,
                multiline: false,
                allow_other: true,
                multiple: question["multiSelect"].as_bool().unwrap_or(false),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if questions.is_empty() {
        return Err(Error::new("Claude 用户问题为空"));
    }
    Ok(questions)
}

fn claude_approval(request: &Value) -> InteractionKind {
    let name = request["tool_name"].as_str().unwrap_or("工具操作");
    let plan = name == "ExitPlanMode";
    let mode = if plan || request["requires_user_interaction"] == true {
        ApprovalMode::NativeOnly
    } else if request["default_to_no"] == true {
        ApprovalMode::Explicit
    } else {
        ApprovalMode::Standard
    };
    let (title, options) = if mode == ApprovalMode::NativeOnly {
        let title = if plan {
            "请在 Claude Code 中审阅计划".to_owned()
        } else {
            format!("请在 Claude Code 中处理 {name}")
        };
        (title, Vec::new())
    } else {
        let mut options = vec![
            InteractionOption {
                id: "allow".into(),
                label: "允许这一次".into(),
                approval_kind: Some(ApprovalOptionKind::AllowOnce),
            },
            InteractionOption {
                id: "deny".into(),
                label: "拒绝".into(),
                approval_kind: Some(ApprovalOptionKind::RejectOnce),
            },
        ];
        if mode == ApprovalMode::Explicit {
            options.reverse();
        }
        (format!("允许 {name}？"), options)
    };

    // Display only what travelled with this request. Neither an earlier
    // assistant message nor a path in tool input identifies the reviewed plan.
    let mut detail = Vec::new();
    for field in ["title", "description"] {
        if let Some(text) = request[field]
            .as_str()
            .filter(|text| !text.trim().is_empty())
        {
            detail.push(text.to_owned());
        }
    }
    match request["input"].clone() {
        Value::Object(mut fields) => {
            if plan
                && fields.get("plan").is_some_and(Value::is_string)
                && let Some(Value::String(text)) = fields.remove("plan")
                && !text.trim().is_empty()
            {
                detail.push(text);
            }
            if !fields.is_empty() {
                detail.push(Value::Object(fields).to_string());
            }
        }
        Value::Null => {}
        input => detail.push(input.to_string()),
    }
    if mode == ApprovalMode::NativeOnly && detail.is_empty() {
        detail.push("此请求需要在 Claude Code 中处理，你可以在这里取消。".to_owned());
    }
    InteractionKind::Approval {
        title,
        detail: detail.join("\n\n"),
        options,
        mode,
    }
}

impl NativeSession {
    fn claude_interaction_source(&self, request: &Value) -> Option<InteractionSource> {
        let id = self.claude_agent_conversation(request["agent_id"].as_str()?)?;
        self.sub_agents.contains(&id).then_some(InteractionSource {
            conversation_id: id,
            turn_id: None,
            sub_agent: true,
            approval: None,
        })
    }

    pub(super) fn claude_control_request(&mut self, record: &Value) -> Result<()> {
        let request = &record["request"];
        let id = record["request_id"].clone();
        let background = !self.turn_running()
            && (self.detached_handle().is_some()
                || self.claude.bound_session_id.is_some() && self.work_status().is_pending());
        let can_prompt =
            request["subtype"] == "can_use_tool" && (self.turn_running() || background);
        if can_prompt {
            let (method, kind) = if request["tool_name"] == "AskUserQuestion" {
                match claude_questions(request) {
                    Ok(questions) => ("AskUserQuestion", InteractionKind::UserInput { questions }),
                    Err(error) => {
                        // A malformed question is the peer's mistake, not a dead connection.
                        if !self.detached.replaying {
                            self.rpc.enqueue_claude_automatic_reply(&json!({"type":"control_response","response":{"subtype":"error","request_id":id,"error":error.to_string()}}))?;
                        }
                        return Ok(());
                    }
                }
            } else {
                ("can_use_tool", claude_approval(request))
            };
            let (options, question_ids) = match &kind {
                InteractionKind::Approval { options, .. } => {
                    (options.iter().map(|o| o.id.clone()).collect(), Vec::new())
                }
                InteractionKind::UserInput { questions } => {
                    (Vec::new(), questions.iter().map(|q| q.id.clone()).collect())
                }
                InteractionKind::AsyncUserInput { .. } => unreachable!(),
            };
            self.add_interaction_from(
                PendingRequest {
                    background,
                    id,
                    method: method.into(),
                    options,
                    question_ids,
                    payload: request.clone(),
                },
                kind,
                self.claude_interaction_source(request),
            );
        } else if !self.detached.replaying {
            // MCP elicitation has no UI yet; declining is the SDK default, not a fault.
            let reply = if request["subtype"] == "elicitation" {
                json!({"subtype":"success","request_id":id,"response":{"action":"decline"}})
            } else {
                json!({"subtype":"error","request_id":id,"error":"Unsupported control request"})
            };
            self.rpc.enqueue_claude_automatic_reply(
                &json!({"type":"control_response","response":reply}),
            )?;
        }
        Ok(())
    }

    pub(in crate::native) fn claude_expire_request(&mut self, request_id: &Value) {
        let expired = self
            .interactions
            .iter()
            .find(|(_, pending)| &pending.id == request_id)
            .map(|(id, _)| id.clone());
        if let Some(id) = expired {
            self.interactions.remove(&id);
            if let Some(snapshot) = &mut self.snapshot {
                snapshot
                    .pending_interactions
                    .retain(|interaction| interaction.id != id);
                snapshot.revision += 1;
            }
        }
    }

    pub(in crate::native) fn claude_reply(
        &mut self,
        pending: &PendingRequest,
        reply: RuntimeInteractionReply,
    ) -> Result<()> {
        let response = match reply {
            RuntimeInteractionReply::Answers { answers } if pending.method == "AskUserQuestion" => {
                let mut selected = serde_json::Map::new();
                for answer in answers {
                    let Some(index) = pending
                        .question_ids
                        .iter()
                        .position(|id| id == &answer.question_id)
                    else {
                        return Err(Error::new("Claude 答案与当前问题不匹配"));
                    };
                    let multi = pending.payload["input"]["questions"][index]["multiSelect"] == true;
                    if selected.contains_key(&answer.question_id)
                        || answer.values.is_empty()
                        || (!multi && answer.values.len() != 1)
                        || answer.values.iter().any(|s| s.trim().is_empty())
                        || answer
                            .values
                            .iter()
                            .collect::<std::collections::BTreeSet<_>>()
                            .len()
                            != answer.values.len()
                    {
                        return Err(Error::new("Claude 答案与当前问题不匹配"));
                    }
                    selected.insert(answer.question_id, json!(answer.values.join(", ")));
                }
                if selected.len() != pending.question_ids.len() {
                    return Err(Error::new("请回答所有问题"));
                }
                let mut input = pending.payload["input"].clone();
                input["answers"] = json!(selected);
                json!({"behavior":"allow","updatedInput":input})
            }
            RuntimeInteractionReply::Decision { option_id }
                if pending.method == "can_use_tool" && pending.options.contains(&option_id) =>
            {
                match option_id.as_str() {
                    "allow" => json!({"behavior":"allow","updatedInput":pending.payload["input"]}),
                    "deny" => json!({"behavior":"deny","message":"User denied this operation"}),
                    _ => return Err(Error::new("Claude 工具权限回复无效")),
                }
            }
            RuntimeInteractionReply::Cancel => {
                json!({"behavior":"deny","message":"User cancelled this operation","interrupt":true})
            }
            _ => return Err(Error::new("Claude 工具权限回复无效")),
        };
        let denied = response["behavior"] == "deny" && response["interrupt"] != true;
        let frame = json!({"type":"control_response","response":{"subtype":"success","request_id":pending.id,"response":response}});
        self.rpc
            .write_with_class(&frame, crate::transport::WriteClass::ProtocolReplyCancel)?;
        if self.detached_handle().is_some() {
            self.rpc
                .wait_detached_input(&frame, "/response/request_id")?;
        }
        if denied
            && let Some(id) = pending.payload["tool_use_id"].as_str()
            && let Some(snapshot) = &mut self.snapshot
            && let Some(activity) = snapshot
                .messages
                .iter_mut()
                .rev()
                .flat_map(|message| &mut message.blocks)
                .find_map(|block| match block {
                    crate::conversation::MessageBlock::Tool {
                        tool_id: Some(tool_id),
                        activity,
                        ..
                    } if tool_id == id => Some(activity),
                    _ => None,
                })
        {
            activity
                .get_or_insert_with(|| {
                    crate::conversation::ToolActivity::new(crate::conversation::ToolAction::Other)
                })
                .declined = true;
            snapshot.revision += 1;
        }
        Ok(())
    }
}
