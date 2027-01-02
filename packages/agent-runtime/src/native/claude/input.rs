use super::*;

fn steer_settings_changed(detail: impl std::fmt::Display) -> Error {
    Error::with_code(
        format!("Claude Code 已确认切换权限，插入消息未发送：{detail}"),
        "steer_settings_changed",
    )
}

impl NativeSession {
    pub(in crate::native) fn claude_send_input(
        &mut self,
        input: &crate::TurnInput,
        composed_id: Option<&str>,
        resuming: bool,
    ) -> Result<()> {
        if self.side {
            return self.claude_side_send(input);
        }
        let id = composed_id
            .map(str::to_owned)
            .map_or_else(claude_uuid, Ok)?;
        let (frame, message) = self.claude_user_input(input, &id);
        let pending_write = if composed_id.is_some() {
            let deadline = std::time::Instant::now() + rpc::CONTROL_TIMEOUT;
            let (write, _) = self.rpc.enqueue_claude_frame_receipt(
                &frame,
                crate::transport::WriteClass::Ordinary,
                deadline,
                crate::transport::writer_policy_limit(),
            )?;
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.executions.begin(ExecutionKind::UserTurn, resuming);
            }
            Some((write, deadline))
        } else {
            self.rpc.write(&frame)?;
            if self.detached_handle().is_some() {
                self.rpc.wait_detached_input(&frame, "/uuid")?;
                self.confirm_detached_input(&id);
            }
            None
        };
        self.claude_begin_input(&id);
        if !message.blocks.is_empty() || composed_id.is_some() {
            if let Some((write, deadline)) = pending_write {
                self.claude.composed_prompt = Some(
                    crate::native::claude_composed::PendingPrompt::new(message, write, deadline),
                );
            } else {
                self.message(message);
            }
        }
        self.claude.start = ClaudeStart::Resume;
        self.running();
        Ok(())
    }
    pub(super) fn claude_user_input(&self, input: &crate::TurnInput, id: &str) -> (Value, Message) {
        let text = input.text.as_str();
        let content = input
            .images
            .iter()
            .map(|image| json!({"type":"image","source":{"type":"base64","media_type":image.kind.media_type(),"data":image.base64()}}))
            .chain((!text.is_empty()).then(|| json!({"type":"text","text":text})))
            .collect::<Vec<_>>();
        let frame = json!({"type":"user","uuid":id,"session_id":self.native_id,"parent_tool_use_id":null,"priority":"later","message":{"role":"user","content":content}});
        let blocks = input
            .images
            .iter()
            .map(crate::TurnImage::message_block)
            .chain((!text.is_empty()).then(|| MessageBlock::Text { text: text.into() }))
            .collect();
        let message = Self::claude_user_message(id, blocks);
        (frame, message)
    }

    pub(super) fn claude_user_message(id: &str, blocks: Vec<MessageBlock>) -> Message {
        Message {
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            completed: true,
            id: id.into(),
            role: MessageRole::User,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks,
        }
    }

    pub(super) fn claude_begin_input(&mut self, id: &str) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.follow_up.can_resume = false;
        }
        self.claude.idle_since_input = false;
        self.compaction_message_id = None;
        self.claude.result = None;
        self.claude.result_is_terminal = false;
        self.claude.safety_stopped = false;
        self.claude.api_failed = false;
        self.claude.failure_message_id = None;
        self.claude.stream_can_prove_progress = false;
        self.claude.context = None;
        self.claude.cache_write = None;
        self.claude.result_usage = None;
        self.claude.foreground = Some(ForegroundCommand {
            id: id.into(),
            result_confirmed: false,
            command_completed: false,
        });
        self.claude_settle_response_phases(None);
        self.claude.response_phases.clear();
        self.claude.stream_id = None;
        self.claude.stream_timestamp = None;
        self.turn_id = if self.detached_handle().is_some() {
            self.claude.detached_input_id = Some(id.into());
            Some(id.into())
        } else {
            Some(format!(
                "{}:{}",
                self.epoch,
                self.snapshot.as_ref().map_or(0, |s| s.revision)
            ))
        };
    }

    pub(in crate::native) fn claude_replay_user_input(
        &mut self,
        id: &str,
        content: &Value,
        timestamp: Option<i64>,
    ) {
        if self.claude.steers.contains(id)
            || self
                .claude
                .foreground
                .as_ref()
                .is_some_and(|command| command.id == id)
        {
            return;
        }
        let steer = self.turn_running();
        if let Some(snapshot) = &mut self.snapshot {
            // The journal may include rows already read from native history.
            // Re-open only those commands for which it supplies a new lifecycle.
            snapshot
                .executions
                .records
                .retain(|record| record.message_ids.first().is_none_or(|first| first != id));
            snapshot.executions.detach(id);
        }
        if !steer {
            self.claude_begin_input(id);
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.executions.begin(
                    ExecutionKind::UserTurn,
                    content.as_array().is_some_and(Vec::is_empty),
                );
            }
            self.running();
        }
        if let Some(snapshot) = &mut self.snapshot
            && let Some(message) = snapshot
                .messages
                .iter_mut()
                .find(|message| message.id == id)
        {
            let previous = message.timestamp_unix_ms;
            message.set_native_time(timestamp);
            if message.timestamp_unix_ms != previous {
                snapshot.revision += 1;
            }
            if steer {
                self.claude.steers.insert(id.into());
            } else {
                snapshot.executions.attach(id);
            }
            return;
        }
        let blocks = claude_blocks(content, None);
        if !blocks.is_empty() {
            let mut message = Message {
                id: id.into(),
                role: MessageRole::User,
                blocks,
                completed: true,
                timestamp_unix_ms: timestamp,
                timestamp_is_observed: false,
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
            };
            if steer {
                self.claude_track_input(&message, true);
                message.delivery = MessageDelivery::Written;
                self.publish_message(message, false);
            } else {
                self.historical_message(message);
            }
        }
    }

    pub(in crate::native) fn claude_steer(&mut self, input: &crate::TurnInput) -> Result<()> {
        self.claude_poll_steer_boundary()?;

        let turn_id = self
            .turn_id
            .clone()
            .filter(|_| self.claude_can_insert())
            .ok_or_else(|| Error::new("Claude Code 当前轮次不能插入消息"))?;
        let permission_mode = input
            .permission_mode
            .as_deref()
            .map(|mode| {
                claude_permission_mode(mode)
                    .ok_or_else(|| Error::new("Claude Code 不接受此权限模式"))
            })
            .transpose()?
            .filter(|mode| self.claude.permission_mode.as_deref() != Some(*mode));
        if let Some(mode) = permission_mode {
            self.claude_set_steer_permission(mode)?;
            self.claude_poll_steer_boundary()
                .map_err(steer_settings_changed)?;
            if self.turn_id.as_deref() != Some(turn_id.as_str()) || !self.claude_can_insert() {
                return Err(steer_settings_changed("原轮次已结束或不可插入"));
            }
            if self.claude.permission_mode.as_deref() != Some(mode) {
                return Err(steer_settings_changed("运行时报告权限模式已再次变化"));
            }
        }
        let result = self.claude_write_steer(input);
        match (permission_mode, result) {
            (Some(_), Err(error)) if matches!(error.code(), "transport" | "timeout") => {
                Err(Error::with_code(
                    format!(
                        "Claude Code 已确认切换权限。插入消息交付未确认，请查看会话记录：{error}"
                    ),
                    error.code(),
                ))
            }
            (Some(_), Err(error)) => Err(steer_settings_changed(error)),
            (_, result) => result,
        }
    }

    fn claude_poll_steer_boundary(&mut self) -> Result<()> {
        self.poll()?;
        self.rpc
            .check_failure()
            .inspect_err(|error| self.fail_connection(error))
    }

    fn claude_can_insert(&self) -> bool {
        self.can_steer()
            && !self.failed
            && !self.process_ended
            && !self.compacting
            && !self.claude.result_is_terminal
            && self.claude.bound_session_id.is_some()
            && self.claude.bound_session_id == self.native_id
    }

    fn claude_set_steer_permission(&mut self, mode: &str) -> Result<()> {
        let method = "set_permission_mode";
        let deadline = std::time::Instant::now() + rpc::CONTROL_TIMEOUT;
        let result = rpc::observe_request(method, || {
            let id = self.rpc.begin_claude_control(
                &json!({"subtype":method,"mode":mode}),
                crate::transport::WriteClass::Ordinary,
                deadline,
            )?;
            loop {
                let record = self.rpc.receive(method, deadline)?;
                if record["type"] == "control_response" && record["response"]["request_id"] == id {
                    let response = &record["response"];
                    return match response["subtype"].as_str() {
                        Some("success") => Ok(()),
                        Some("error") => {
                            let reason = response["error"]
                                .as_str()
                                .filter(|text| !text.is_empty())
                                .map(|text| text.chars().take(512).collect::<String>())
                                .unwrap_or_else(|| "运行时未提供原因".into());
                            Err(Error::with_code(
                                format!("Claude Code 拒绝切换权限，插入消息未发送：{reason}"),
                                "steer_permission_rejected",
                            ))
                        }
                        _ => Err(Error::with_code("Claude 权限控制回执无效", "transport")),
                    };
                }
                self.claude_receive_record(record)?;
            }
        });
        match result {
            Ok(()) => {
                self.claude.permission_mode = Some(mode.into());
                Ok(())
            }
            Err(error) if error.code() == "steer_permission_rejected" => Err(error),
            Err(error) => {
                if matches!(error.code(), "transport" | "timeout") {
                    self.fail_connection(&error);
                }
                Err(Error::with_code(
                    format!("Claude Code 权限切换未确认，插入消息未发送：{error}"),
                    "steer_permission_unconfirmed",
                ))
            }
        }
    }

    fn claude_write_steer(&mut self, input: &crate::TurnInput) -> Result<()> {
        let text = input.text.as_str();
        let content = input
            .images
            .iter()
            .map(|image| json!({"type":"image","source":{"type":"base64","media_type":image.kind.media_type(),"data":image.base64()}}))
            .chain((!text.is_empty()).then(|| json!({"type":"text","text":text})))
            .collect::<Vec<_>>();
        let detached = self.detached_handle().is_some();
        let id = claude_uuid()?;
        let frame = json!({"type":"user","uuid":id,"session_id":self.native_id,"parent_tool_use_id":null,"message":{"role":"user","content":content}});
        self.rpc.write(&frame)?;
        if detached {
            self.rpc.wait_detached_input(&frame, "/uuid")?;
        }
        let mut written = Message {
            turn_settings: self.claude.permission_mode.clone().map(|permission_mode| {
                crate::conversation::TurnSettings {
                    permission_mode: Some(permission_mode),
                    ..Default::default()
                }
            }),
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            completed: true,
            id,
            role: MessageRole::User,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: input
                .images
                .iter()
                .map(crate::TurnImage::message_block)
                .chain((!text.is_empty()).then(|| MessageBlock::Text { text: text.into() }))
                .collect(),
        };
        self.claude_track_input(&written, true);
        written.delivery = MessageDelivery::Written;
        self.publish_message(written, true);
        Ok(())
    }
    pub(in crate::native) fn claude_cancel(&mut self) -> Result<()> {
        if self.side {
            self.rpc.retire();
            self.tunnel = None;
            self.process_ended = true;
            self.claude.side_question = None;
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.executions.finish(Some(TurnOutcome::Cancelled));
            }
            return self.finish_turn(RunState::Idle);
        }
        self.claude_start_interrupt()?;
        if self.turn_running() {
            self.stopping(false);
        }
        Ok(())
    }
}

pub(in crate::native) fn claude_uuid() -> Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| Error::new(format!("Claude 身份生成失败：{error}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}
