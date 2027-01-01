use super::session::Session;
use super::*;
use crate::Command;
use velune_application_api::{CommandRoute, ExecutionCommandKind, RuntimeLifecycleAction};

impl CoreRuntime {
    pub(crate) fn user_intent_blocked(&self, command: &Command) -> bool {
        if let CommandRoute::Live(route) = command.traits().route
            && (route.kind.is_submission() || route.kind == ExecutionCommandKind::Delete)
            && let Some(id) = route.address.conversation_id
            && self.control_transition_pending(route.address.runtime_id, id)
        {
            return true;
        }
        match command {
            Command::ControlAgentRuntime { runtime_id, action }
                if *action != RuntimeLifecycleAction::Start =>
            {
                self.environment_interrupt_blocked(runtime_id)
            }
            Command::CompactConversation {
                runtime_id,
                conversation_id,
                ..
            } => {
                self.resolve_runtime_address(runtime_id)
                    .configured_instance()
                    .is_ok_and(|runtime| {
                        self.runtime_execution_enabled(runtime)
                            && velune_agent_runtime::version::variant(runtime.type_id).can_compact
                    })
                    && (self.control_transition_pending(runtime_id, conversation_id)
                        || self.intent_session(conversation_id).is_some_and(|session| self.compaction_blocked(session)))
            }
            Command::EditMessage {
                conversation_id, ..
            }
            | Command::DeleteUserMessage {
                conversation_id, ..
            } => self.intent_session(conversation_id).is_some_and(|session| {
                session.pi_edit.is_some()
                    || session.pi_control.is_some()
                    || session.pi_io_cleanup.is_some()
            }),
            Command::ReplyRuntimeInteraction {
                conversation_id,
                interaction_id,
                ..
            } => self.intent_session(conversation_id).is_some_and(|session| {
                session.pi_control.is_some()
                    || session.pi_io_cleanup.is_some()
                    || session.native_controls.answer_pending(interaction_id)
                    || matches!(session.active_state, ActiveState::Pending(_))
            }),
            Command::CancelObservedTurn {
                conversation_id, ..
            } => self.intent_session(conversation_id).is_some_and(|session| {
                session
                    .pi_control
                    .as_ref()
                    .is_some_and(|control| !control.is_cancel())
                    || session.pi_io_cleanup.is_some()
                    || matches!(&session.active_state, ActiveState::Pending(pending) if !pending.is_cancel())
            }),
            _ => false,
        }
    }

    pub(super) fn compaction_blocked(&self, session: &Session) -> bool {
        session.turn_running()
            || session.compacting
            || session.work_pending()
            || session.send_queue.prepares_context()
            || session.has_pending_execution()
            || session.projected().is_some_and(|snapshot| {
                snapshot
                    .pending_interactions
                    .iter()
                    .any(|interaction| interaction.blocks_turn())
            })
    }

    fn intent_session(&self, id: &str) -> Option<&Session> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.presents(id))
    }
}
