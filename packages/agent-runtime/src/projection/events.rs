use super::*;

impl PiProjection {
    pub fn apply_event(&mut self, event: &Value) {
        if self.lifecycle == Lifecycle::Closed {
            return;
        }
        let Some(mut snapshot) = self.snapshot.take() else {
            return;
        };
        let before = snapshot.messages.len();
        match event["type"].as_str().unwrap_or_default() {
            "agent_start" | "turn_start" if self.lifecycle != Lifecycle::Stopping => {
                if event["type"] == "agent_start" {
                    if snapshot.executions.active_record_mut().is_none() {
                        snapshot.executions.begin(ExecutionKind::Independent, false);
                        self.terminal = None;
                    }
                    self.lifecycle = Lifecycle::Running;
                }
                snapshot.run_state = RunState::Running;
                snapshot.actions.can_send = false;
                snapshot.actions.can_cancel = true;
            }

            "message_update" => self.apply_message_delta(event, &mut snapshot),
            "message_start" | "message_end" => self.apply_message_boundary(event, &mut snapshot),
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => {
                Self::apply_tool_execution(event, &mut snapshot)
            }
            "extension_ui_request"
                if event["method"] == "setStatus"
                    && event["statusKey"] == "velune.message-identity" =>
            {
                self.next_native_identity = event["statusText"].as_str().map(str::to_owned);
                self.snapshot = Some(snapshot);
                return;
            }
            "extension_ui_request"
                if event["method"] == "setStatus"
                    && event["statusKey"] == "velune.session-metadata" =>
            {
                let Some(metadata) = event["statusText"]
                    .as_str()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                else {
                    tracing::warn!(target: "velune_agent_runtime", event="pi_projection_metadata_invalid");
                    snapshot.run_state = RunState::Failed;
                    snapshot.actions.can_send = false;
                    snapshot.messages.push(Message {
                        turn_settings: None,
                        turn_usage: None,
                        branch_point: None,
                        agent_source: None,
                        phase: None,
                        delivery: Default::default(),
                        completed: true,
                        id: format!("notice-{}", self.next_message_id),
                        role: MessageRole::System,
                        timestamp_unix_ms: None,
                        timestamp_is_observed: false,
                        blocks: vec![MessageBlock::Notice {
                            text: "运行时会话元数据格式无效".into(),
                        }],
                    });
                    self.next_message_id += 1;
                    snapshot.revision += 1;
                    self.snapshot = Some(snapshot);
                    return;
                };
                if let Some(path) = metadata["sessionFile"].as_str() {
                    let id = self.session_reference(
                        &snapshot.conversation.runtime_id,
                        Some(&snapshot.conversation.id),
                        &metadata,
                        path,
                    );
                    self.set_session_file(Path::new(path));
                    if snapshot.conversation.id != id {
                        snapshot.sub_agents.clear();
                    }
                    snapshot.conversation.id = id;
                }
                snapshot.conversation.cwd = metadata["cwd"].as_str().map(str::to_owned);
                snapshot.conversation.created_at_unix_ms = metadata["createdUnixMs"].as_i64();
                snapshot.conversation.title =
                    crate::conversation::conversation_title(metadata["name"].as_str(), None);
                self.history_synchronized = false;
            }
            "session_info_changed" => {
                snapshot.conversation.title = crate::conversation::conversation_title(
                    event["name"].as_str(),
                    first_user_text(&snapshot.messages),
                );
            }
            "compaction_start" => {
                self.compaction_aborted = false;
                self.active_compaction_id = event["veluneCompactionId"].as_str().map(str::to_owned);
                if !self.is_manually_compacting() && event["veluneCompactionInExecution"] == false {
                    snapshot.executions.finish(self.terminal);
                    snapshot
                        .executions
                        .begin(ExecutionKind::ContextMaintenance, false);
                }
                self.compaction_status(&mut snapshot, "正在压缩上下文".into(), false);
            }
            "compaction_end" if event["veluneCompactionWithoutOperation"] == true => {
                if let Some(error) = event["errorMessage"].as_str() {
                    self.diagnostic(
                        &mut snapshot,
                        crate::conversation::sanitize_upstream_failure_text(error),
                        false,
                    );
                }
            }
            "compaction_end" => self.apply_compaction_end(event, &mut snapshot),
            "response"
                if event["command"] == "compact"
                    && event["id"].as_str() == self.manual_compaction.as_deref() =>
            {
                let failed = event["success"] != true && !self.compaction_aborted;
                if failed && !self.compaction_completed(&snapshot) {
                    self.compaction_status(
                        &mut snapshot,
                        format!(
                            "上下文压缩失败：{}",
                            crate::conversation::sanitize_upstream_failure_text(
                                event["error"].as_str().unwrap_or("运行时未提供原因")
                            )
                        ),
                        true,
                    );
                }
                self.manual_compaction = None;
                self.active_compaction_id = None;
                self.terminal = Some(if self.compaction_aborted {
                    TurnOutcome::Cancelled
                } else if failed {
                    TurnOutcome::Failed
                } else {
                    TurnOutcome::Completed
                });
                self.lifecycle = Lifecycle::Ended;
                snapshot.executions.finish(self.terminal);
                snapshot.run_state = RunState::Idle;
                snapshot.actions.can_send = true;
                snapshot.actions.can_cancel = false;
                self.history_synchronized = false;
            }
            "agent_settled" => {
                if self.manual_compaction.is_some() {
                    self.snapshot = Some(snapshot);
                    return;
                }
                if !self.turn_running() {
                    self.snapshot = Some(snapshot);
                    return;
                }
                self.usage_before_failed_reply = None;
                self.failed_message_id = None;
                if event["aborted"] == true {
                    self.terminal = Some(TurnOutcome::Cancelled);
                }
                self.lifecycle = Lifecycle::Ended;
                snapshot.executions.finish(self.terminal);
                for message in &mut snapshot.messages {
                    message.completed = true;
                }
                self.history_synchronized = false;
                snapshot.run_state = if self.terminal == Some(TurnOutcome::Failed) {
                    RunState::Failed
                } else {
                    RunState::Idle
                };
                snapshot.actions.can_send = true;
                snapshot.actions.can_cancel = false;
                self.active_message_id = None;
                self.active_native_message = None;
                self.next_native_identity = None;
            }
            "auto_retry_start" => {
                self.begin_retry(&mut snapshot);
                let text = crate::conversation::sanitize_upstream_failure_text(
                    event["errorMessage"].as_str().unwrap_or("Pi 请求失败"),
                );
                let failure = crate::conversation::classify_upstream_failure_text(&text);
                let message = Message {
                    id: "pi-auto-retry".into(),
                    role: MessageRole::System,
                    timestamp_unix_ms: None,
                    timestamp_is_observed: false,
                    blocks: vec![MessageBlock::RuntimeFailure {
                        failure,
                        detail: text,
                        retry: Some(crate::conversation::RuntimeRetry::Native),
                    }],
                    completed: false,
                    turn_settings: None,
                    turn_usage: None,
                    branch_point: None,
                    agent_source: None,
                    phase: None,
                    delivery: Default::default(),
                };
                snapshot.executions.attach(&message.id);
                if let Some(old) = snapshot.messages.iter_mut().find(|m| m.id == message.id) {
                    *old = message;
                } else {
                    snapshot.messages.push(message);
                }
            }
            "auto_retry_end" => Self::discard_transient(&mut snapshot, "pi-auto-retry"),
            "extension_error" => {
                let event_name = event["event"].as_str().unwrap_or_default();
                let text = format!(
                    "Pi 扩展错误：{}\n扩展路径：{}\n事件：{}",
                    event["error"].as_str().unwrap_or("上游未提供错误详情"),
                    event["extensionPath"].as_str().unwrap_or_default(),
                    event_name
                );
                let startup = event_name == "session_start" && self.lifecycle == Lifecycle::Idle;
                self.diagnostic(&mut snapshot, text, startup);
            }
            "velune_error" | "velune_closed" => {
                let compacting = self.manual_compaction.is_some();
                let error = event["error"]
                    .as_str()
                    .unwrap_or("Pi 控制连接已关闭，请重新连接。");
                if (compacting || self.active_compaction_id.is_some())
                    && !self.compaction_completed(&snapshot)
                {
                    self.compaction_status(
                        &mut snapshot,
                        format!("上下文压缩已中断：{error}"),
                        true,
                    );
                }
                self.manual_compaction = None;
                self.lifecycle = Lifecycle::Closed;
                self.terminal = compacting.then_some(TurnOutcome::Failed);
                snapshot.run_state = RunState::Failed;
                snapshot.actions.can_send = false;
                snapshot.actions.can_cancel = false;
                Self::discard_transient(&mut snapshot, "pi-auto-retry");
                for message in &mut snapshot.messages {
                    message.completed = true;
                    for block in &mut message.blocks {
                        if let MessageBlock::Tool {
                            state, interrupted, ..
                        } = block
                            && matches!(state, ToolState::Pending | ToolState::Running)
                        {
                            *state = ToolState::Failed;
                            *interrupted = true;
                        }
                    }
                }
                if !compacting {
                    self.diagnostic(&mut snapshot, error.into(), false);
                }
                for message in &snapshot.messages[before.min(snapshot.messages.len())..] {
                    snapshot.executions.attach(&message.id);
                }
                snapshot.executions.finish(self.terminal);
            }
            _ => {
                self.snapshot = Some(snapshot);
                return;
            }
        }
        for message in &snapshot.messages[before.min(snapshot.messages.len())..] {
            snapshot.executions.attach(&message.id);
        }
        refresh_title(&mut snapshot);
        snapshot.revision = snapshot.revision.saturating_add(1);
        self.snapshot = Some(snapshot);
    }

    fn apply_message_delta(&mut self, event: &Value, snapshot: &mut ConversationSnapshot) {
        if let (Some(id), Some(native)) = (&self.active_message_id, &mut self.active_native_message)
        {
            apply_assistant_delta(native, &event["assistantMessageEvent"]);
            if let Some(mut message) = message_from_pi(native, id.clone()) {
                message.completed = message.role != MessageRole::Assistant;
                Message::publish(
                    &mut snapshot.messages,
                    message,
                    Some(crate::creation::unix_ms_now()),
                );
            }
        }
    }

    fn begin_retry(&mut self, snapshot: &mut ConversationSnapshot) {
        if let Some(id) = self.failed_message_id.take() {
            Self::discard_transient(snapshot, &id);
        }
        if let Some((id, usage)) = self.usage_before_failed_reply.take()
            && let Some(user) = snapshot
                .messages
                .iter_mut()
                .find(|message| message.id == id)
        {
            user.turn_usage = usage;
        }
        self.terminal = None;
    }

    fn discard_transient(snapshot: &mut ConversationSnapshot, id: &str) {
        snapshot.messages.retain(|message| message.id != id);
        if let Some(record) = snapshot.executions.active_record_mut() {
            record.message_ids.retain(|member| member != id);
        }
    }

    fn observe_input(&mut self, snapshot: &mut ConversationSnapshot, native: &Value) {
        let user = native["role"] == "user";
        let external = matches!(
            native["role"].as_str(),
            Some("custom" | "bashExecution" | "system")
        );
        let executions = &mut snapshot.executions;
        // Pi can drain another prompt before agent_settled. Its outcome must
        // not overwrite the response that finished before this message.
        if self.terminal.is_some() && (user || external) {
            executions.finish(self.terminal.take());
            self.usage_before_failed_reply = None;
            self.failed_message_id = None;
        }
        if user
            && let Some(work) = executions.active_record_mut()
            && work.kind == ExecutionKind::Independent
        {
            if work.message_ids.is_empty() {
                work.kind = ExecutionKind::UserTurn;
            } else {
                executions.finish(None);
            }
        }
        if executions.active_record_mut().is_none() {
            executions.begin(
                if user {
                    ExecutionKind::UserTurn
                } else {
                    ExecutionKind::Independent
                },
                false,
            );
        }
        if let Some(work) = executions.active_record_mut() {
            work.confirm_native_membership();
        }
    }

    fn apply_message_boundary(&mut self, event: &Value, snapshot: &mut ConversationSnapshot) {
        let native = &event["message"];
        if event["type"] == "message_start" && self.turn_running() && !self.is_manually_compacting()
        {
            self.observe_input(snapshot, native);
        }
        if event["type"] == "message_end" && native["role"] == "assistant" {
            self.terminal = pi_outcome(native);
            if snapshot
                .executions
                .active_record_mut()
                .is_some_and(|work| work.kind == ExecutionKind::UserTurn)
            {
                self.record_completed_usage(&mut snapshot.messages, native);
            }
        }
        if native["role"] == "toolResult" {
            if event["type"] == "message_start" {
                self.active_message_id = self.next_native_identity.take();
            }
            apply_tool_result(
                &mut snapshot.messages,
                native,
                self.active_message_id.as_deref(),
            );
            if event["type"] == "message_end" {
                self.active_message_id = None;
            }
        } else {
            let id = if event["type"] == "message_start" {
                let id = self
                    .next_native_identity
                    .take()
                    .or_else(|| native["id"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| {
                        let id = format!("pi-unconfirmed-{}", self.next_message_id);
                        self.next_message_id += 1;
                        id
                    });
                self.active_message_id = Some(id.clone());
                self.active_native_message =
                    (native["role"] == "assistant").then(|| native.clone());
                id
            } else {
                self.active_message_id
                    .clone()
                    .unwrap_or_else(|| format!("message-{}", self.next_message_id))
            };
            if let Some(mut message) = message_from_pi(native, id.clone()) {
                snapshot
                    .work_notification_ids
                    .retain(|known| known != &message.id);
                if is_work_notification(native) {
                    snapshot.work_notification_ids.push(message.id.clone());
                }
                if event["type"] == "message_end" && native["role"] == "assistant" {
                    self.failed_message_id =
                        (self.terminal == Some(TurnOutcome::Failed)).then(|| id.clone());
                }
                message.completed =
                    event["type"] == "message_end" || message.role != MessageRole::Assistant;
                Message::publish(
                    &mut snapshot.messages,
                    message,
                    Some(crate::creation::unix_ms_now()),
                );
            }
            if event["type"] == "message_end" {
                self.active_message_id = None;
                self.active_native_message = None;
            }
        }
    }

    fn apply_tool_execution(event: &Value, snapshot: &mut ConversationSnapshot) {
        let id = event["toolCallId"].as_str();
        let state = match event["type"].as_str() {
            Some("tool_execution_end") if event["isError"] == true => ToolState::Failed,
            Some("tool_execution_end") => ToolState::Completed,
            _ => ToolState::Running,
        };
        let output = text_content(
            event
                .get("result")
                .or_else(|| event.get("partialResult"))
                .unwrap_or(&Value::Null),
        );
        if !update_tool(&mut snapshot.messages, id, state.clone(), output.clone()) {
            snapshot.messages.push(Message {
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
                completed: true,
                id: format!("tool-{}", id.unwrap_or_default()),
                role: MessageRole::Tool,
                timestamp_unix_ms: None,
                timestamp_is_observed: false,
                blocks: vec![MessageBlock::Tool {
                    interrupted: false,
                    activity: Some(crate::conversation::ToolActivity::named(
                        event["toolName"].as_str().unwrap_or_default(),
                        &event["args"],
                    )),
                    tool_id: id.map(str::to_owned),
                    title: crate::conversation::ToolActivity::command_title(
                        event["toolName"].as_str().unwrap_or("工具"),
                        &event["args"],
                    )
                    .into(),
                    state,
                    output,
                    conversation_id: None,
                }],
            });
        }
    }

    fn record_completed_usage(&mut self, messages: &mut [Message], native: &Value) {
        let usage = &native["usage"];
        if self.active_message_id.is_none() || self.is_manually_compacting() || !usage.is_object() {
            return;
        }
        if let Some(user) = messages
            .iter_mut()
            .rfind(|message| message.role == MessageRole::User)
        {
            if self.terminal == Some(TurnOutcome::Failed) {
                self.usage_before_failed_reply = Some((user.id.clone(), user.turn_usage.clone()));
            }
            add_usage(&mut user.turn_usage, pi_usage(usage));
        }
    }

    pub(super) fn diagnostic(
        &mut self,
        snapshot: &mut ConversationSnapshot,
        text: String,
        startup: bool,
    ) {
        let message = Message {
            id: format!("pi-diagnostic-{}", self.next_message_id),
            role: MessageRole::System,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::Notice { text }],
            completed: true,
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        };
        self.next_message_id += 1;
        if startup {
            let index = snapshot
                .messages
                .iter()
                .position(|message| !message.id.starts_with("pi-diagnostic-"))
                .unwrap_or(snapshot.messages.len());
            snapshot.messages.insert(index, message);
        } else {
            snapshot.messages.push(message);
        }
    }

    fn apply_compaction_end(&mut self, event: &Value, snapshot: &mut ConversationSnapshot) {
        self.compaction_aborted = event["aborted"] == true;
        let succeeded = !self.compaction_aborted
            && event["errorMessage"].is_null()
            && event["result"].is_object();
        let native = event.get("veluneCompactionMessage").cloned().unwrap_or_else(|| {
            if succeeded {
                serde_json::json!({"role":"compactionSummary","summary":event["result"]["summary"]})
            } else {
                let status = if self.compaction_aborted {"cancelled"} else if event["errorMessage"].is_string() {"failed"} else {"skipped"};
                serde_json::json!({"role":"compactionStatus","status":status,"errorMessage":event["errorMessage"]})
            }
        });
        if let Some(id) = event["veluneCompactionId"].as_str() {
            self.active_compaction_id = Some(
                snapshot
                    .message_identity_confirmations
                    .iter()
                    .find(|confirmation| confirmation.previous_id == id)
                    .map_or_else(
                        || id.to_owned(),
                        |confirmation| confirmation.current_id.clone(),
                    ),
            );
        }
        let id = self.compaction_id();
        if let Some(mut message) = message_from_pi(&native, id.clone()) {
            // A legacy/manual end without a result or cause still needs the command
            // receipt to tell whether it failed. Keep its operation open until then.
            if self.is_manually_compacting()
                && native["status"] == "skipped"
                && native["id"].is_null()
            {
                message.completed = false;
            }
            message.id = id.clone();
            self.publish_compaction(snapshot, message);
            if let Some(native_id) = native["id"].as_str()
                && let Some(pending) = self.pending_compactions.get_mut(&id)
            {
                *pending = Some(native_id.to_owned());
            }
        }
        if succeeded && event["willRetry"] == true {
            self.begin_retry(snapshot);
        }
        if !self.is_manually_compacting() {
            if snapshot
                .executions
                .active_record_mut()
                .is_some_and(|record| record.kind == ExecutionKind::ContextMaintenance)
            {
                snapshot.executions.finish(Some(if succeeded {
                    TurnOutcome::Completed
                } else if self.compaction_aborted {
                    TurnOutcome::Cancelled
                } else {
                    TurnOutcome::Failed
                }));
            }
            self.active_compaction_id = None;
        }
        self.history_synchronized = false;
    }

    fn compaction_id(&mut self) -> String {
        self.active_compaction_id
            .get_or_insert_with(|| {
                self.next_message_id += 1;
                format!("pi-compaction-{}", self.next_message_id)
            })
            .clone()
    }

    fn compaction_completed(&self, snapshot: &ConversationSnapshot) -> bool {
        snapshot.messages.iter().any(|message| {
            Some(&message.id) == self.active_compaction_id.as_ref() && message.completed
        })
    }

    fn compaction_status(
        &mut self,
        snapshot: &mut ConversationSnapshot,
        text: String,
        completed: bool,
    ) {
        let message = Message {
            id: self.compaction_id(),
            role: MessageRole::System,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::ContextCompaction { text }],
            completed,
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        };
        self.publish_compaction(snapshot, message);
    }

    fn publish_compaction(&mut self, snapshot: &mut ConversationSnapshot, mut message: Message) {
        if let Some(confirmation) =
            snapshot
                .message_identity_confirmations
                .iter()
                .find(|confirmation| {
                    confirmation.previous_id == message.id || confirmation.current_id == message.id
                })
        {
            message.id = confirmation.current_id.clone();
        } else {
            self.pending_compactions
                .entry(message.id.clone())
                .or_default();
        }
        snapshot.executions.attach(&message.id);
        if let Some(old) = snapshot
            .messages
            .iter_mut()
            .find(|old| old.id == message.id)
        {
            *old = message;
        } else {
            snapshot.messages.push(message);
        }
    }
}
