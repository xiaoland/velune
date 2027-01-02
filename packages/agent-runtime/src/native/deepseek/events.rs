use super::*;

impl NativeSession {
    pub(in crate::native) fn dsh_handle_record(&mut self, record: Value) -> Result<()> {
        if let Some(method) = record["method"].as_str() {
            let params = &record["params"];
            if method == "session/request_permission" {
                let request_id = record
                    .get("id")
                    .cloned()
                    .ok_or_else(|| Error::new("ACP 权限请求缺少身份"))?;
                if params["sessionId"].as_str() != self.native_id.as_deref() {
                    return self.dsh_auto_reply(
                        &request_id,
                        &json!({"outcome":{"outcome":"cancelled"}}),
                        None,
                    );
                }
                let options = params["options"]
                    .as_array()
                    .ok_or_else(|| Error::new("ACP 权限选项无效"))?;
                let mut options = options
                    .iter()
                    .map(|option| {
                        let approval_kind = serde_json::from_value(option["kind"].clone())
                            .ok()
                            .and_then(crate::acp::approval_option_kind);
                        Ok(InteractionOption {
                            id: option["optionId"]
                                .as_str()
                                .ok_or_else(|| Error::new("ACP 权限选项缺少身份"))?
                                .into(),
                            label: option["name"].as_str().unwrap_or("权限选项").into(),
                            approval_kind,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                if options.is_empty() {
                    return Err(Error::new("ACP 权限请求没有可用选项"));
                }
                let mut seen = std::collections::BTreeSet::new();
                if !options.iter().all(|option| seen.insert(&option.id)) {
                    for option in &mut options {
                        option.approval_kind = None;
                    }
                }
                self.add_interaction(
                    PendingRequest {
                        background: false,
                        id: request_id,
                        method: method.into(),
                        options: options.iter().map(|o| o.id.clone()).collect(),
                        question_ids: Vec::new(),
                        payload: params.clone(),
                    },
                    InteractionKind::Approval {
                        mode: Default::default(),
                        title: "运行时请求权限".into(),
                        detail: params["toolCall"]["title"]
                            .as_str()
                            .unwrap_or("请决定是否允许此工具操作")
                            .into(),
                        options,
                    },
                );
            } else if method == "session/update" {
                if params["sessionId"].as_str() == self.native_id.as_deref() {
                    self.dsh_update(&params["update"])?;
                    crate::acp::PromptConfirmation::update(
                        &mut self.deepseek_prompt_confirmation,
                        &params["update"],
                    );
                }
            } else if let Some(id) = record.get("id") {
                self.dsh_auto_reply(id, &Value::Null, Some("Unsupported client capability"))?;
            }
            return Ok(());
        }
        if let Some(id) = record["id"].as_u64()
            && self.turn_id.as_deref().and_then(|turn| turn.parse().ok()) == Some(id)
        {
            self.dsh_prompt_completed(&record)?;
        }
        Ok(())
    }

    pub(in crate::native) fn dsh_prompt_completed(&mut self, record: &Value) -> Result<()> {
        let end = crate::acp::PromptConfirmation::settle(
            &mut self.deepseek_prompt_confirmation,
            record,
            "DeepSeek",
            None,
        )?;
        if let Some((failure, detail)) = &end.failure {
            self.runtime_failure(*failure, detail);
        } else if let Some(detail) = &end.notice {
            self.notice(detail);
        }
        self.dsh_settle_usage();
        let state = end.finish(self.snapshot.as_mut());
        self.finish_turn(state)
    }

    fn dsh_settle_usage(&mut self) {
        let (Some(reply), Some(native_id), Some(message_id)) = (
            self.dsh_usage_anchor.take(),
            self.native_id.clone(),
            self.turn_usage_anchor().map(str::to_owned),
        ) else {
            return;
        };
        let config = self.history_configuration();
        self.enqueue_deepseek_settlement(message_id, move || {
            let read = || {
                crate::history::read_native_turn_facts(&config, &native_id, &reply)
                    .ok()
                    .filter(|facts| facts.usage.is_some() || facts.user_message_id.is_some())
            };
            read().or_else(|| {
                std::thread::sleep(std::time::Duration::from_millis(100));
                read()
            })
        });
    }

    fn dsh_update(&mut self, update: &Value) -> Result<()> {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk" | "agent_thought_chunk") => {
                let Some(text) = update["content"]["text"].as_str() else {
                    self.notice("运行时返回了非文本内容");
                    return Ok(());
                };
                let native = update["messageId"].as_str().filter(|id| !id.is_empty());
                if self.turn_running()
                    && let Some(id) = native
                {
                    self.dsh_usage_anchor = Some(id.into());
                }
                let native = native.unwrap_or("assistant");
                let thought = update["sessionUpdate"] == "agent_thought_chunk";
                let id = format!(
                    "{}:{}:{native}:{}",
                    self.epoch,
                    self.turn_id.as_deref().unwrap_or("idle"),
                    if thought { "thought" } else { "message" }
                );
                let (position, previous) = self.take_message(&id);
                let mut message = previous.unwrap_or(Message {
                    turn_settings: None,
                    turn_usage: None,
                    branch_point: None,
                    agent_source: None,
                    phase: None,
                    delivery: Default::default(),
                    completed: false,
                    id,
                    role: crate::conversation::MessageRole::Assistant,
                    timestamp_unix_ms: None,
                    timestamp_is_observed: false,
                    blocks: Vec::new(),
                });
                message.set_native_time(crate::activity::record_unix_ms(update));
                if thought {
                    message
                        .blocks
                        .push(MessageBlock::Reasoning { text: text.into() });
                } else {
                    message
                        .blocks
                        .push(MessageBlock::Text { text: text.into() });
                }
                self.message_at(message, position);
            }
            Some("tool_call" | "tool_call_update") => {
                let native = update["toolCallId"]
                    .as_str()
                    .ok_or_else(|| Error::new("ACP 工具更新缺少身份"))?;
                let id = format!("{}:tool:{native}", self.epoch);
                let (position, previous) = self.take_message(&id);
                let mut message = previous.unwrap_or(Message {
                    turn_settings: None,
                    turn_usage: None,
                    branch_point: None,
                    agent_source: None,
                    phase: None,
                    delivery: Default::default(),
                    completed: true,
                    id,
                    role: MessageRole::Tool,
                    timestamp_unix_ms: None,
                    timestamp_is_observed: false,
                    blocks: Vec::new(),
                });
                let (old_title, old_state, old_output) = std::mem::take(&mut message.blocks)
                    .into_iter()
                    .find_map(|block| match block {
                        MessageBlock::Tool {
                            title,
                            state,
                            output,
                            ..
                        } => Some((Some(title), state, output)),
                        _ => None,
                    })
                    .unwrap_or((None, ToolState::Pending, None));
                let title = update["title"]
                    .as_str()
                    .map(str::to_owned)
                    .or(old_title)
                    .unwrap_or_else(|| "工具操作".into());
                let state = match update["status"].as_str() {
                    Some("completed") => ToolState::Completed,
                    Some("failed") => ToolState::Failed,
                    Some("in_progress") => ToolState::Running,
                    Some("pending") => ToolState::Pending,
                    _ => old_state,
                };
                let output = update["content"]
                    .as_array()
                    .map(|parts| {
                        parts
                            .iter()
                            .filter_map(|part| part["content"]["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .or(old_output);
                message.blocks = vec![MessageBlock::Tool {
                    interrupted: false,
                    activity: None,
                    tool_id: Some(native.into()),
                    title,
                    state,
                    output,
                    conversation_id: None,
                }];
                self.message_at(message, position);
            }
            Some("config_option_update") => {
                self.data.replace(DataOwner::Catalog);
                self.available_models = update["configOptions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
            }
            Some("usage_update") => {}
            _ => {}
        }
        Ok(())
    }

    fn dsh_auto_reply(
        &mut self,
        id: &Value,
        result: &Value,
        rejection: Option<&str>,
    ) -> Result<()> {
        if let Some(message) = rejection {
            self.rpc.reject(id, message)
        } else {
            self.rpc.respond(id, result)
        }
    }

    pub(in crate::native) fn dsh_reply(
        &mut self,
        pending: &PendingRequest,
        reply: RuntimeInteractionReply,
    ) -> Result<()> {
        let result = self.dsh_permission_result(pending, reply)?;
        self.rpc.respond(&pending.id, &result)
    }

    pub(in crate::native) fn dsh_permission_result(
        &self,
        pending: &PendingRequest,
        reply: RuntimeInteractionReply,
    ) -> Result<Value> {
        if pending.method != "session/request_permission"
            || pending.payload["sessionId"].as_str() != self.native_id.as_deref()
        {
            return Err(Error::new("此权限请求不属于当前原生会话"));
        }
        let outcome = match reply {
            RuntimeInteractionReply::Cancel => json!({"outcome":"cancelled"}),
            RuntimeInteractionReply::Decision { option_id }
                if pending.options.contains(&option_id) =>
            {
                json!({"outcome":"selected","optionId":option_id})
            }
            _ => return Err(Error::new("此权限请求不接受该回复")),
        };
        Ok(json!({"outcome":outcome}))
    }
}
