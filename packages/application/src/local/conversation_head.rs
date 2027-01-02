use super::*;
use crate::conversation::{ConversationSnapshot, InputAccess};

impl CoreRuntime {
    pub(super) fn conversation_head(&self) -> Option<ConversationHead> {
        let snapshot = self.session.projected()?;
        let mut head = if let Some(side) = &self.session.side {
            let mut head = ConversationHead::from_native_state(snapshot);
            head.context_runtime_id
                .clone_from(&snapshot.conversation.runtime_id);
            head.conversation.id.clone_from(&side.id);
            head.conversation.title.clone_from(&side.title);
            head.conversation.can_rename = false;
            head.conversation.can_delete = false;
            head.conversation.parent_conversation_id = None;
            for message in &side.prior {
                self.record_head_message(&mut head, message, &message.id);
            }
            for message in composer_choices::user_messages(snapshot)
                .filter(|message| !side.inherited.contains(&message.id))
            {
                self.record_head_message(
                    &mut head,
                    message,
                    &format!("side-{}:{}", side.segment, message.id),
                );
            }
            head
        } else if let Some(projection) = &self.session.logical_projection
            && let Some((index, _)) = projection.active_segment(&snapshot.conversation.id)
        {
            let mut head = ConversationHead::from_native_state(snapshot);
            head.context_runtime_id
                .clone_from(&snapshot.conversation.runtime_id);
            if index == 0 {
                head.conversation.id.clone_from(&projection.link.id);
            } else {
                head.conversation.clone_from(&projection.origin);
                head.conversation
                    .native_read_state
                    .clone_from(&snapshot.conversation.native_read_state);
            }
            head.conversation.content_version = snapshot
                .conversation
                .content_version
                .clone()
                .map(|version| continuation::display_content_version(index, version));
            head.conversation.updated_at_unix_ms = snapshot
                .conversation
                .updated_at_unix_ms
                .or(head.conversation.updated_at_unix_ms);
            for message in &projection.prefix {
                self.record_head_message(&mut head, message, &message.id);
            }
            let merged = self
                .session
                .resume_history_for(snapshot)
                .is_some()
                .then(|| self.native_snapshot())
                .flatten();
            let raw = merged.as_ref().unwrap_or(snapshot);
            match projection.verify_tail(index, &raw.messages) {
                Ok(verified) => {
                    for message in verified.visible_native_messages() {
                        self.record_head_message(
                            &mut head,
                            message,
                            &continuation::display_id(index, &message.id),
                        );
                    }
                }
                Err(_) => {
                    if index == 0 {
                        head.conversation.title.refresh(None);
                    }
                    head.native_can_send = false;
                    head.native_can_resume = false;
                    head.latest_user_turn_outcome = None;
                    head.conversation.native_read_state = None;
                    head.conversation.content_version = None;
                }
            }
            head
        } else if let Some(window) = &self.session.history_window {
            let mut head = ConversationHead::from_native_state(snapshot);
            head.settings.clone_from(&window.settings);
            head.latest_user_message_id.clone_from(&window.anchor);
            head.latest_request.clone_from(&window.latest_request);
            let start = window
                .anchor
                .as_ref()
                .and_then(|anchor| {
                    snapshot
                        .messages
                        .iter()
                        .position(|message| &message.id == anchor)
                })
                .map_or(0, |index| index + 1);
            for message in &snapshot.messages[start..] {
                self.record_head_message(&mut head, message, &message.id);
            }
            head
        } else if let Some(retained) = &self.session.resumed_history
            && retained.snapshot.conversation.id == snapshot.conversation.id
        {
            let mut head = ConversationHead::from_native_state(snapshot);
            head.settings.clone_from(&retained.head.settings);
            head.latest_user_message_id
                .clone_from(&retained.head.latest_user_message_id);
            head.latest_request
                .clone_from(&retained.head.latest_request);
            for message in composer_choices::user_messages(snapshot) {
                self.record_head_message(&mut head, message, &message.id);
            }
            head
        } else if self.turn_requests_for(&snapshot.conversation.id).is_none()
            && self.session.transcript_projection.requested().is_empty()
            && !matches!(self.session.active_state, ActiveState::Cohub(_))
            && let Some(head) = self
                .session
                .active_state
                .live()
                .and_then(LiveConversation::head)
        {
            head
        } else {
            self.head_with_requests(snapshot)
        };
        self.record_pending_request(&mut head);
        head.model_record_key
            .clone_from(&self.session.model_record_key);
        Some(head)
    }

    /// The next turn inherits what was just submitted, even before the agent
    /// echoes the message that carries those settings.
    fn record_pending_request(&self, head: &mut ConversationHead) {
        if self.session.transcript_conversation_id.as_ref() == Some(&head.conversation.id)
            && let Some(settings) = self.session.transcript_projection.pending_request()
        {
            let runtime_id = head.context_runtime_id.clone();
            head.settings.record(settings.clone(), &runtime_id);
        }
    }

    pub(super) fn head_with_requests(&self, snapshot: &ConversationSnapshot) -> ConversationHead {
        let mut head = ConversationHead::from_native_state(snapshot);
        for message in composer_choices::user_messages(snapshot) {
            self.record_head_message(&mut head, message, &message.id);
        }
        head
    }

    fn record_head_message(
        &self,
        head: &mut ConversationHead,
        message: &crate::conversation::Message,
        id: &str,
    ) {
        if message.role != crate::conversation::MessageRole::User {
            return;
        }
        let requested = self
            .session
            .transcript_conversation_id
            .as_ref()
            .filter(|owner| *owner == &head.conversation.id)
            .and_then(|_| self.session.transcript_projection.requested().get(id))
            .or_else(|| self.saved_turn_request(&head.conversation, id));
        if message
            .turn_settings
            .as_ref()
            .is_some_and(|settings| settings.runtime_id.is_none())
            && self
                .resolve_runtime_address(&head.context_runtime_id)
                .configured_instance()
                .is_ok_and(|runtime| runtime.type_id == RuntimeKind::Cohub)
        {
            head.record_unattributed_user_turn(id, requested);
            return;
        }
        let named = message.turn_settings.as_ref().and_then(|settings| {
            self.named_turn_settings(
                settings
                    .runtime_id
                    .as_deref()
                    .unwrap_or(&head.context_runtime_id),
                settings,
                requested,
            )
        });
        head.record_user_turn(
            id,
            named.as_ref().or(message.turn_settings.as_ref()),
            requested,
        );
    }

    pub(super) fn submission_context(&mut self) -> Option<ConversationHead> {
        self.observe_current_external_turn();
        let mut head = self.conversation_head()?;
        if let Some(state) = self.child_summary_run_state(&head.conversation) {
            head.run_state = state;
        } else if self.current_external_turn_is_active()
            && matches!(
                head.run_state,
                RunState::Idle | RunState::Elsewhere | RunState::Failed
            )
        {
            head.run_state = RunState::Elsewhere;
        }
        let access = self.observed_input_access();
        self.apply_head_control(
            &mut head,
            access,
            matches!(self.session.active_state, ActiveState::History(_)),
        );
        Some(head)
    }

    pub(super) fn apply_head_control(
        &self,
        head: &mut ConversationHead,
        access: InputAccess,
        history: bool,
    ) {
        head.input_access = Self::resolved_input_access(
            &head.conversation,
            &head.run_state,
            head.native_can_send,
            access,
            history,
        );
        head.control_handoff =
            self.handoff_for_address(&head.conversation, &head.context_runtime_id);
        head.pending_interactions
            .retain(|interaction| self.interaction_is_visible(&head.conversation.id, interaction));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_test_support::TempRoot;

    /// Without this the composer offers "medium" right after an "xhigh" turn is
    /// sent, and a quick follow-up really runs at the wrong effort.
    #[test]
    fn a_submitted_turn_sets_the_next_effort_before_its_message_is_echoed() {
        let root = TempRoot::new("pending-turn-settings");
        let mut app = crate::Application::open(crate::Options {
            home_directory: root.to_path_buf(),
            resources_directory: root.to_path_buf(),
        })
        .unwrap();
        let core = &mut app.runtime;
        let snapshot = execution::gateway_execution_tests::snapshot("sent");
        let runtime_id = snapshot.context_runtime_id.clone();
        core.session
            .transcript_projection
            .request(crate::conversation::TurnSettings {
                runtime_id: Some(runtime_id.clone()),
                effort: Some("xhigh".into()),
                ..Default::default()
            });
        let effort = |core: &CoreRuntime| {
            let mut head = ConversationHead::from_native_state(&snapshot);
            core.record_pending_request(&mut head);
            head.settings
                .latest(&runtime_id)
                .and_then(|settings| settings.effort.clone())
        };
        core.session.transcript_conversation_id = Some("another".into());
        assert_eq!(effort(core), None);
        core.session.transcript_conversation_id = Some(snapshot.conversation.id.clone());
        assert_eq!(effort(core).as_deref(), Some("xhigh"));
    }
}
