use super::*;

fn normalize_stream_update(update: &mut StreamUpdate) {
    for message in [
        update.user_message.as_mut(),
        update.live_assistant_message.as_mut(),
        update.turn_error_message.as_mut(),
        update.transient_error_message.as_mut(),
    ]
    .into_iter()
    .flatten()
    {
        super::super::failures::normalize_message(message);
    }
}

impl CohubSession {
    pub fn update_resume_basis(&self, basis: &mut super::super::history::CohubResumeBasis) {
        basis.head_sequence = self.head_sequence.or(basis.head_sequence);
        basis.accounted_costs.extend(
            self.observed_costs
                .iter()
                .map(|(id, cost)| (id.clone(), *cost)),
        );
    }

    pub fn apply_retained_usage(&self, snapshot: &mut ConversationSnapshot) {
        if self.retained_usage.is_empty() && self.session_cost_micro_usd.is_none() {
            return;
        }
        for message in &mut snapshot.messages {
            if let Some(usage) = message
                .id
                .strip_prefix("cohub-user:")
                .and_then(|id| self.retained_usage.get(id))
            {
                let mut amended = usage.clone();
                amended.session_cost_micro_usd = message
                    .turn_usage
                    .as_ref()
                    .and_then(|previous| previous.session_cost_micro_usd);
                message.turn_usage = Some(amended);
            }
        }
        if let Some(cost) = self.session_cost_micro_usd
            && let Some(latest) = snapshot
                .messages
                .iter_mut()
                .rev()
                .find(|message| message.role == MessageRole::User)
        {
            latest
                .turn_usage
                .get_or_insert_with(Default::default)
                .session_cost_micro_usd = Some(cost);
        }
    }

    pub(super) fn apply_pending_events(&mut self) -> Result<()> {
        while let Some(record) = self.pending.pop() {
            self.apply_rpc_event(record)?;
        }
        Ok(())
    }

    pub(super) fn apply_rpc_event(&mut self, mut record: Value) -> Result<()> {
        if record["type"] != "event" {
            return Ok(());
        }
        match record["event"].as_str() {
            Some("snapshot") => {
                let mut parsed: RpcSnapshot = serde_json::from_value(record["snapshot"].take())
                    .map_err(|error| Error::new(format!("Cohub 快照格式无效：{error}")))?;
                super::super::failures::normalize_messages(&mut parsed.messages);
                normalize_stream_update(&mut parsed.update);
                self.base_messages = parsed.messages;
                self.base_executions = parsed.executions;
                self.dirty_message = 0;
                self.dirty_execution = 0;
                self.apply_stream_update(parsed.update);
            }
            Some("stream_update") => {
                let mut update = serde_json::from_value(record["update"].take())
                    .map_err(|error| Error::new(format!("Cohub 流式更新格式无效：{error}")))?;
                normalize_stream_update(&mut update);
                self.apply_stream_update(update);
            }
            _ => {}
        }
        Ok(())
    }

    fn apply_stream_update(&mut self, parsed: StreamUpdate) {
        self.retained_usage = parsed.retained_usage;
        self.observed_costs.extend(parsed.observed_costs);
        self.head_sequence = parsed.head_sequence.or(self.head_sequence);
        self.session_cost_micro_usd = parsed
            .session_cost_micro_usd
            .or(self.session_cost_micro_usd);
        if let Some(space_id) = parsed.space_id {
            self.space_id = Some(space_id);
        }
        if let Some(session_id) = parsed.session_id {
            self.session_id = Some(session_id);
        }
        if let Some(native_id) = parsed.native_id {
            self.native_id = Some(native_id);
        }
        self.turn_running = parsed.turn_running;
        let message_identity_confirmations = parsed.message_identity_confirmations;
        let run_state = match (parsed.turn_running, parsed.active_turn_status.as_deref()) {
            (true, Some("abort_requested")) => RunState::Stopping,
            (true, _) => RunState::Running,
            (false, _) => RunState::Idle,
        };

        let previous = self.snapshot.take();
        if previous.is_none() {
            self.historical_active_turn.clone_from(&parsed.turn_id);
        }
        // The generation subscription can recover an existing active turn
        // after the initial snapshot, including its user and assistant content.
        let live =
            previous.is_some() && parsed.turn_id.as_ref() != self.historical_active_turn.as_ref();
        let (mut messages, mut executions) = previous
            .map(|snapshot| (snapshot.messages, snapshot.executions))
            .unwrap_or_default();
        let execution_id = parsed.turn_id.map(|id| format!("cohub-turn:{id}"));
        let execution_index = execution_id.as_ref().and_then(|id| {
            self.base_executions
                .records
                .iter()
                .position(|record| &record.id == id)
        });
        let existing = execution_index.map(|index| &self.base_executions.records[index]);
        let dirty_message = existing
            .and_then(|record| {
                let first = record.message_ids.first()?;
                self.base_messages
                    .iter()
                    .position(|message| message.id == *first)
            })
            .unwrap_or(self.base_messages.len());
        let dirty_execution = execution_index.unwrap_or(self.base_executions.records.len());
        let message_prefix = self.dirty_message.min(dirty_message).min(messages.len());
        let execution_prefix = self.dirty_execution.min(dirty_execution);
        self.dirty_message = dirty_message;
        self.dirty_execution = dirty_execution;

        let previous_tail = messages.split_off(message_prefix);
        let mut previous_by_id: std::collections::HashMap<_, _> = previous_tail
            .iter()
            .map(|message| (message.id.clone(), message))
            .collect();
        for confirmation in &message_identity_confirmations {
            if let Some(previous) = previous_by_id.get(&confirmation.previous_id).copied() {
                previous_by_id
                    .entry(confirmation.current_id.clone())
                    .or_insert(previous);
            }
        }
        for previous in &previous_tail {
            if let Some(turn) = previous.id.strip_prefix("cohub-live:") {
                previous_by_id
                    .entry(format!("cohub-assistant:{turn}"))
                    .or_insert(previous);
            }
        }
        messages.extend(
            self.base_messages[message_prefix..]
                .iter()
                .filter(|message| {
                    !(parsed.live_assistant_message.is_some()
                        && message.role == MessageRole::Assistant
                        && existing.is_some_and(|record| record.message_ids.contains(&message.id)))
                })
                .cloned(),
        );
        executions.records.truncate(execution_prefix);
        executions
            .records
            .extend_from_slice(&self.base_executions.records[execution_prefix..]);
        executions.current.clone_from(&self.base_executions.current);
        if let Some(id) = execution_id {
            let mut members = existing
                .map(|record| record.message_ids.clone())
                .unwrap_or_default();
            if parsed.live_assistant_message.is_some() {
                members.retain(|id| {
                    messages[message_prefix..]
                        .iter()
                        .any(|message| &message.id == id)
                });
            }
            for mut message in [
                parsed.user_message,
                parsed.live_assistant_message,
                parsed.turn_error_message,
            ]
            .into_iter()
            .flatten()
            {
                if let Some(previous) = previous_by_id.get(message.id.as_str()) {
                    message.inherit_metadata(previous);
                } else if live {
                    message.observe_time(crate::creation::unix_ms_now());
                }
                if !members.contains(&message.id) {
                    members.push(message.id.clone());
                    messages.push(message);
                } else if let Some(existing) = messages[message_prefix..]
                    .iter_mut()
                    .find(|existing| existing.id == message.id)
                {
                    existing.inherit_metadata(&message);
                }
            }
            if !members.is_empty() {
                let record = ExecutionRecord {
                    id: id.clone(),
                    kind: existing
                        .map(|record| record.kind)
                        .or(parsed.turn_kind)
                        .unwrap_or(ExecutionKind::UserTurn),
                    message_ids: members,
                    outcome: None,
                    membership: existing
                        .map_or(crate::conversation::ExecutionMembership::Native, |record| {
                            record.membership
                        }),
                    replay_through: None,
                    runs: Vec::new(),
                };
                if let Some(index) = execution_index {
                    executions.records[index] = record;
                } else {
                    executions.records.push(record);
                }
                executions.current = Some(Activity {
                    id: id.clone(),
                    execution_id: id,
                    ended: false,
                });
            }
        }
        if let Some(message) = parsed.transient_error_message {
            messages.push(message);
        }

        for message in &mut messages[message_prefix..] {
            if let Some(previous) = previous_by_id.get(message.id.as_str()) {
                message.inherit_metadata(previous);
            }
        }
        self.projection
            .replace_tail(&messages, &executions, message_prefix, execution_prefix);
        self.projection
            .apply(TranscriptEvent::ExecutionState(run_state.clone()));
        let transcript_turns = self.projection.turns();
        let transcript_items = self.projection.items_with_turns(&transcript_turns);
        let transcript_outline = self.projection.outline();
        let transcript_message_identities = self.projection.message_identities();
        let fallback_title =
            || conversation_title(parsed.title.as_deref(), first_user_text(&messages));
        let mut summary = self.conversation.clone().unwrap_or_else(|| {
            let native = self.native_id.as_deref().unwrap_or("");
            ConversationSummary {
                id: if native.is_empty() {
                    format!("{}:draft", self.runtime_id)
                } else {
                    format!("{}:{native}", self.runtime_id)
                },
                title: fallback_title(),
                updated_at_unix_ms: None,
                created_at_unix_ms: None,
                runtime_id: self.runtime_id.clone(),
                cwd: None,
                native_activity: None,
                content_version: None,
                can_rename: true,
                can_delete: false,
                parent_conversation_id: None,
                fork_parent_id: None,
                initiator: None,
                native_read_state: None,
            }
        });
        if let Some(native) = &self.native_id {
            summary.id = format!("{}:{native}", self.runtime_id);
        }
        summary.updated_at_unix_ms = parsed.updated_at_unix_ms.or(summary.updated_at_unix_ms);
        if let Some(version) = parsed.content_version
            && summary
                .content_version
                .as_ref()
                .is_none_or(|current| current.order() < version.order())
        {
            summary.content_version = Some(version);
        }
        summary.created_at_unix_ms = parsed.created_at_unix_ms.or(summary.created_at_unix_ms);
        summary.initiator = self
            .draft_initiator
            .or(parsed.initiator)
            .or(summary.initiator);
        if let Some(parent) = parsed.fork_parent_id {
            summary.fork_parent_id = Some(parent);
        }
        if let Some(title) = parsed.title.as_deref().filter(|t| !t.trim().is_empty()) {
            summary.title = ConversationTitle::Native(title.trim().to_owned());
        } else if matches!(summary.title, ConversationTitle::Untitled) {
            summary.title = fallback_title();
        }
        summary.can_rename = true;
        summary.can_delete = false;
        self.conversation = Some(summary.clone());

        self.revision = self.revision.wrapping_add(1);
        let running = parsed.turn_running;
        self.snapshot = Some(ConversationSnapshot {
            revision: self.revision,
            conversation: summary,
            context_runtime_id: self.runtime_id.clone(),
            resource_id: self.native_id.clone(),
            model_record_key: self.model_selection.clone(),
            run_state,
            messages,
            work_notification_ids: Vec::new(),
            retained_reply_ids: Vec::new(),
            executions,
            transcript_turns,
            transcript_items,
            transcript_outline,
            transcript_message_identities,
            message_identity_confirmations,
            pending_interactions: parsed.pending_interactions,
            actions: ConversationActions {
                input_access: Default::default(),
                can_send: !running,
                can_cancel: running,
                can_switch: true,
            },
            follow_up: FollowUp {
                queue: parsed.queued_messages,
                ..Default::default()
            },
            sub_agents: Vec::new(),
            collaborators: Vec::new(),
        });
    }
}
