use super::*;

impl NativeSession {
    pub(super) fn set_native_thread(&mut self, id: &str, runtime_id: &str, history: &[Message]) {
        if self.native_id.as_deref() != Some(id) {
            self.codex.thread_usage = None;
        }
        self.native_id = Some(id.into());
        self.codex.terminals = Default::default();
        self.codex_reset_activity();
        self.dsh_usage_anchor = None;
        self.resumed_user = None;
        self.resumed_execution_members.clear();
        self.codex.rollout_path = None;
        self.codex.live_usage = None;
        self.codex.usage_snapshot = None;
        self.turn_id = None;
        self.codex.turn_error = None;
        self.clear_requests();
        self.sub_agents = sub_agent_conversations(&format!("{runtime_id}:{id}"), history).collect();
    }

    pub(super) fn replace_snapshot(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
        history: Vec<Message>,
    ) {
        self.clear_snapshot_data();
        self.usage_reads = Default::default();
        let prior_created = (self.native_id.as_deref() == Some(id))
            .then(|| self.snapshot.as_ref()?.conversation.created_at_unix_ms)
            .flatten();
        self.set_native_thread(id, runtime_id, &history);
        self.snapshot = Some(ConversationSnapshot {
            work_notification_ids: Vec::new(),
            retained_reply_ids: Vec::new(),
            context_runtime_id: runtime_id.into(),
            revision: 1,
            conversation: ConversationSummary {
                initiator: None,
                native_read_state: None,
                native_activity: None,
                content_version: None,
                can_rename: false,
                can_delete: false,
                id: format!("{runtime_id}:{id}"),
                title: crate::conversation::conversation_title(
                    None,
                    crate::conversation::first_user_text(&history),
                ),
                updated_at_unix_ms: None,
                created_at_unix_ms: prior_created,
                runtime_id: runtime_id.into(),
                cwd: cwd.map(|path| path.to_string_lossy().into_owned()),
                parent_conversation_id: None,
                fork_parent_id: None,
            },
            resource_id: None,
            model_record_key: None,
            run_state: RunState::Idle,
            messages: history,
            executions: Default::default(),
            transcript_turns: Vec::new(),
            transcript_items: Vec::new(),
            transcript_outline: Vec::new(),
            transcript_message_identities: Vec::new(),
            message_identity_confirmations: Vec::new(),
            pending_interactions: Vec::new(),
            follow_up: Default::default(),
            sub_agents: Vec::new(),
            collaborators: Vec::new(),
            actions: ConversationActions {
                input_access: Default::default(),
                can_send: true,
                can_cancel: false,
                can_switch: true,
            },
        });
    }
    pub fn set_read_state(&mut self, receipt: Retained<NativeReadState>) {
        let (receipt, retention) = receipt.into_parts();
        if let Some(snapshot) = &mut self.snapshot
            && snapshot.conversation.id == receipt.conversation_id
        {
            snapshot.conversation.native_read_state = Some(receipt);
            self.data.insert(DataOwner::ReadState, retention);
            self.codex.read_state_written = true;
            snapshot.revision = snapshot.revision.saturating_add(1);
        }
    }
    pub fn set_conversation(&mut self, conversation: Retained<ConversationSummary>) {
        let (mut conversation, retention) = conversation.into_parts();
        if let Some(snapshot) = self.snapshot.as_mut() {
            conversation.created_at_unix_ms = conversation
                .created_at_unix_ms
                .or(snapshot.conversation.created_at_unix_ms);
            snapshot.conversation = conversation;
            self.data.merge_owner(DataOwner::Metadata, retention);
        }
    }
    pub fn set_observed_title(&mut self, title: String) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.conversation.title = ConversationTitle::Native(title);
            snapshot.revision = snapshot.revision.saturating_add(1);
        }
    }
    pub(super) fn running(&mut self) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.run_state = RunState::Running;
            snapshot.actions = ConversationActions {
                input_access: Default::default(),
                can_send: false,
                can_cancel: true,
                can_switch: false,
            };
            snapshot.revision += 1;
        }
    }
    pub(super) fn stopping(&mut self, can_force_end: bool) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.run_state = RunState::Stopping;
            snapshot.actions.can_cancel = can_force_end;
            snapshot.revision += 1;
        }
    }
    pub(super) fn take_message(&mut self, id: &str) -> (Option<usize>, Option<Message>) {
        let Some(snapshot) = &mut self.snapshot else {
            return (None, None);
        };
        let Some(index) = snapshot
            .messages
            .iter()
            .position(|message| message.id == id)
        else {
            return (None, None);
        };
        (Some(index), Some(snapshot.messages.remove(index)))
    }
    pub(super) fn message_at(&mut self, message: Message, position: Option<usize>) {
        self.attach_message(&message.id);
        self.publish_message(
            message,
            position.is_none() && !self.detached.replaying && !self.projecting_history,
        );
        if let (Some(position), Some(snapshot)) = (position, &mut self.snapshot) {
            let message = snapshot.messages.pop().expect("moved message row");
            snapshot.messages.insert(position, message);
        }
    }
    fn attach_message(&mut self, id: &str) {
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.attach(id);
        }
    }
    pub(super) fn message(&mut self, message: Message) {
        self.attach_message(&message.id);
        self.publish_message(
            message,
            !self.detached.replaying && !self.projecting_history,
        );
    }
    pub(super) fn historical_message(&mut self, message: Message) {
        self.attach_message(&message.id);
        self.publish_message(message, false);
    }

    /// A queued input can be visible before a runtime decides which execution
    /// consumes it. Publishing a receipt must not change that assignment.
    pub(super) fn publish_message(&mut self, message: Message, live: bool) {
        if let Some(snapshot) = &mut self.snapshot {
            self.data.retain(DataOwner::Message(message.id.clone()));
            if message.role == MessageRole::User {
                self.data.retain(DataOwner::Metadata);
            }
            let children =
                sub_agent_conversations(&snapshot.conversation.id, std::slice::from_ref(&message));
            let before = self.sub_agents.len();
            self.sub_agents.extend(children);
            if self.sub_agents.len() > before {
                self.data.retain(DataOwner::SubAgents);
            }
            Message::publish(
                &mut snapshot.messages,
                message,
                live.then(crate::creation::unix_ms_now),
            );
            if self.resumed_user.is_none() {
                snapshot
                    .conversation
                    .title
                    .refresh(first_user_text(&snapshot.messages));
            }
            snapshot.revision += 1;
        }
    }
    pub(super) fn context_usage(&mut self, tokens: Option<u64>, window: Option<u64>) {
        self.update_context_usage(|usage| {
            if let Some(tokens) = tokens {
                usage.context_tokens = Some(tokens);
            }
            if let Some(window) = window {
                usage.context_window = Some(window);
            }
        });
    }

    pub(super) fn update_context_usage(&mut self, update: impl FnOnce(&mut TurnUsage)) {
        if let Some(snapshot) = &mut self.snapshot {
            if snapshot
                .executions
                .latest_work()
                .is_some_and(|work| work.kind == ExecutionKind::Independent)
            {
                return;
            }
            let slot = snapshot
                .messages
                .iter_mut()
                .rev()
                .find(|message| message.role == MessageRole::User)
                .map(|message| &mut message.turn_usage)
                .or_else(|| self.resumed_user.as_mut().map(|(_, usage)| usage));
            let Some(slot) = slot else { return };
            let usage = slot.get_or_insert_with(TurnUsage::default);
            update(usage);
            snapshot.revision += 1;
        }
    }

    pub(super) fn turn_usage_anchor(&self) -> Option<&str> {
        if self.compacting {
            return None;
        }
        let snapshot = self.snapshot.as_ref()?;
        let activity = snapshot
            .executions
            .current
            .as_ref()
            .filter(|activity| !activity.ended)?;
        let execution = snapshot
            .executions
            .records
            .iter()
            .find(|r| r.id == activity.execution_id)?;
        snapshot
            .messages
            .iter()
            .rev()
            .find(|message| {
                message.role == MessageRole::User && execution.message_ids.contains(&message.id)
            })
            .map(|message| message.id.as_str())
            .or_else(|| {
                let (id, _) = self.resumed_user.as_ref()?;
                execution.message_ids.contains(id).then_some(id.as_str())
            })
    }

    pub fn apply_retained_usage(&self, snapshot: &mut ConversationSnapshot) {
        if let Some((id, Some(usage))) = &self.resumed_user
            && let Some(user) = snapshot
                .messages
                .iter_mut()
                .find(|message| &message.id == id)
        {
            user.turn_usage = Some(usage.clone());
        }
    }
    pub fn notice(&mut self, text: &str) {
        if let Some(snapshot) = &mut self.snapshot {
            let id = format!("notice-{}", snapshot.revision);
            self.message(Message {
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
                completed: true,
                id,
                role: MessageRole::System,
                timestamp_unix_ms: None,
                timestamp_is_observed: false,
                blocks: vec![MessageBlock::Notice { text: text.into() }],
            });
        }
    }

    pub fn runtime_failure(&mut self, failure: RuntimeFailureKind, detail: &str) {
        if let Some(snapshot) = &mut self.snapshot {
            let id = format!("failure-{}", snapshot.revision);
            self.message(Message {
                turn_settings: None,
                turn_usage: None,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
                completed: true,
                id,
                role: MessageRole::System,
                timestamp_unix_ms: None,
                timestamp_is_observed: false,
                blocks: vec![MessageBlock::RuntimeFailure {
                    failure,
                    detail: detail.into(),
                    retry: None,
                }],
            });
        }
    }
    pub(super) fn add_interaction(&mut self, pending: PendingRequest, kind: InteractionKind) {
        self.add_interaction_from(pending, kind, None);
    }

    pub(super) fn add_interaction_from(
        &mut self,
        pending: PendingRequest,
        kind: InteractionKind,
        source: Option<crate::conversation::InteractionSource>,
    ) {
        self.interaction_sequence += 1;
        let id = format!("{}-{}", self.epoch, self.interaction_sequence);
        if let Some(snapshot) = &mut self.snapshot {
            let interaction = RuntimeInteraction {
                source,
                tool_id: if matches!(kind, InteractionKind::Approval { .. }) {
                    pending.payload["itemId"]
                        .as_str()
                        .or_else(|| pending.payload["tool_use_id"].as_str())
                        .map(str::to_owned)
                } else {
                    None
                },
                id: id.clone(),
                kind,
            };
            if interaction.requires_live_reply() {
                self.live_interaction_sequence += 1;
            }
            snapshot.pending_interactions.push(interaction);
            snapshot.revision += 1;
            self.data.retain(DataOwner::Interaction(id.clone()));
            self.interactions.insert(id, pending);
        }
    }
}
