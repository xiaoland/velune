use super::*;
use crate::conversation::{
    ControlHandoff, ConversationSnapshot, InputAccess, QueueSteerAvailability,
};

#[derive(Clone, Copy, Default)]
pub(super) struct SubmissionState {
    pub(super) turn_running: bool,
    pub(super) cancel_requested: bool,
    pub(super) compacting: bool,
    pub(super) preparing_context: bool,
    pub(super) side_chat: bool,
    pub(super) native_can_steer: bool,
}

pub(super) struct SubmissionAdmission {
    pub(super) send: Result<(), &'static str>,
    pub(super) accept_queue: Result<(), &'static str>,
    pub(super) offer_queue: bool,
    pub(super) can_steer: bool,
    pub(super) steer_availability: QueueSteerAvailability,
}

pub(super) fn queue_steer_unavailable_reason(
    availability: QueueSteerAvailability,
    compacting: bool,
    run_state: &RunState,
) -> Option<&'static str> {
    use QueueSteerAvailability::*;
    match availability {
        Available => None,
        NoActiveTurn if compacting => Some("正在压缩上下文，暂不能插入消息"),
        NoActiveTurn if run_state == &RunState::Stopping => {
            Some("当前轮次正在停止，请等待结束后发送")
        }
        NoActiveTurn => Some("当前没有运行中的轮次，请直接发送"),
        PreparingContext => Some("正在准备接续，暂不能插入消息"),
        InputUnavailable => Some("当前会话不能插入消息"),
        NativeUnsupported => Some("此运行时不支持插入消息"),
        DifferentRuntime => Some("当前轮次不能切换运行时，请排队发送此消息"),
        PermissionUnavailable => Some("本轮无法使用这条消息的权限模式"),
    }
}

impl SubmissionAdmission {
    pub(super) fn resolve(head: &ConversationHead, state: SubmissionState) -> Self {
        if head.input_access == InputAccess::ExternalQueue
            && head.control_handoff.is_none()
            && head.conversation.parent_conversation_id.is_none()
            && !state.side_chat
        {
            return Self {
                send: Ok(()),
                accept_queue: Ok(()),
                offer_queue: true,
                can_steer: false,
                steer_availability: QueueSteerAvailability::NativeUnsupported,
            };
        }
        let handed_off = matches!(
            head.control_handoff,
            Some(ControlHandoff::Releasing | ControlHandoff::Released)
        );
        let common = if handed_off {
            Err("会话已申请交还，请先恢复 Velune 控制")
        } else if let Some(reason) = CoreRuntime::input_access_reason(head.input_access) {
            Err(reason)
        } else if head.conversation.parent_conversation_id.is_some() {
            Err("原生 sub-agent 会话由启动它的会话继续，不能直接发送")
        } else if matches!(head.run_state, RunState::Stopping | RunState::Elsewhere)
            || (state.turn_running && state.cancel_requested)
        {
            Err("请等待当前会话的执行结束")
        } else {
            Ok(())
        };
        let send = common.and_then(|()| {
            if state.compacting
                || state.preparing_context
                || state.turn_running
                || head.run_state == RunState::Running
            {
                Err("runtime is busy")
            } else if !head.native_can_send {
                Err("当前原生上下文不可用，请修复来源后重新打开；未自动重发")
            } else if head
                .pending_interactions
                .iter()
                .any(|interaction| interaction.blocks_turn())
            {
                Err("请先处理当前运行时请求")
            } else {
                Ok(())
            }
        });
        let accept_queue = common.and({
            if state.side_chat {
                Err("侧聊不提供发送队列")
            } else {
                Ok(())
            }
        });
        let offer_queue = accept_queue.is_ok()
            && (state.compacting
                || state.preparing_context
                || (state.turn_running && head.run_state == RunState::Running));
        let steer_availability = if state.preparing_context {
            QueueSteerAvailability::PreparingContext
        } else if !state.turn_running || head.run_state != RunState::Running || state.compacting {
            QueueSteerAvailability::NoActiveTurn
        } else if accept_queue.is_err() {
            QueueSteerAvailability::InputUnavailable
        } else if !state.native_can_steer {
            QueueSteerAvailability::NativeUnsupported
        } else {
            QueueSteerAvailability::Available
        };
        Self {
            send,
            accept_queue,
            offer_queue,
            can_steer: steer_availability == QueueSteerAvailability::Available,
            steer_availability,
        }
    }

    fn apply(&self, snapshot: &mut ConversationSnapshot) {
        snapshot.actions.can_send = self.send.is_ok();
        snapshot.follow_up.can_queue = self.offer_queue;
        snapshot.follow_up.can_steer = self.can_steer;
        snapshot.follow_up.can_resume &= self.send.is_ok();
        snapshot.follow_up.can_compact &= self.accept_queue.is_ok();
        if matches!(
            snapshot.actions.input_access,
            InputAccess::ExternalQueue
                | InputAccess::ExternalController
                | InputAccess::ExternalExecution
        ) {
            snapshot.actions.can_cancel = false;
            snapshot.actions.can_switch = false;
            snapshot.follow_up.can_resume = false;
            snapshot.follow_up.can_compact = false;
            snapshot.follow_up.can_stop_sub_agents = false;
        }
        let handed_off = matches!(
            snapshot.follow_up.control_handoff,
            Some(ControlHandoff::Releasing | ControlHandoff::Released)
        );
        if handed_off {
            snapshot.actions.can_cancel = false;
            snapshot.actions.can_switch = false;
            snapshot.follow_up.can_stop_sub_agents = false;
        }
    }
}

impl CoreRuntime {
    pub(super) fn check_steer_admission(
        &self,
        head: &ConversationHead,
    ) -> Result<(), RuntimeError> {
        self.check_head_handoff(head)?;
        let availability = Self::submission_admission(&self.session, head).steer_availability;
        match queue_steer_unavailable_reason(availability, self.session.compacting, &head.run_state)
        {
            None => Ok(()),
            Some(reason) => Err(RuntimeError::invalid(reason)),
        }
    }

    pub(super) fn submission_admission(
        session: &session::Session,
        head: &ConversationHead,
    ) -> SubmissionAdmission {
        SubmissionAdmission::resolve(
            head,
            SubmissionState {
                turn_running: session.turn_running(),
                cancel_requested: session.cancel_requested,
                compacting: session.compacting,
                preparing_context: session.send_queue.prepares_context()
                    || session.native_controls.submission_pending()
                    || session.rpc_submission.is_some()
                    || (!session.cohub_submissions.is_empty() && !session.turn_running())
                    || matches!(session.active_state, ActiveState::Pending(_)),
                side_chat: session.side.is_some(),
                native_can_steer: session
                    .active_state
                    .live()
                    .is_some_and(LiveConversation::can_steer)
                    || session.history_turn_running(),
            },
        )
    }

    fn question_controller_name(&self, head: &ConversationHead) -> Option<String> {
        let target = self.control_observation_target(
            &head.context_runtime_id,
            &head.conversation.id,
            self.control_target().ok().flatten()?,
        );
        let owner = self.control_observations.external_controller(&target)?;
        (owner.name != "外部进程" && !owner.name.is_empty()).then_some(owner.name)
    }

    pub(super) fn interaction_reply_admission(
        &self,
        head: &ConversationHead,
        interaction: &crate::conversation::RuntimeInteraction,
    ) -> Result<(), String> {
        if matches!(
            head.control_handoff,
            Some(ControlHandoff::Releasing | ControlHandoff::Released)
        ) {
            return Err("会话已申请交还，请先恢复 Velune 控制".into());
        }
        if interaction.requires_live_reply() {
            if matches!(
                head.input_access,
                InputAccess::ExternalController
                    | InputAccess::ExternalQueue
                    | InputAccess::ExternalExecution
            ) {
                return Err(self.question_controller_name(head).map_or_else(
                    || "由其他客户端控制，请在其他客户端中回答".into(),
                    |name| format!("由 {name} 控制，请在 {name} 中回答"),
                ));
            }
            if self.session.active_state.live().is_none() {
                return Err("原先等待回答的运行进程已不可用".into());
            }
            if head.input_access != InputAccess::Editable
                && head.conversation.parent_conversation_id.is_none()
            {
                return Err("当前会话不能提交输入".into());
            }
            return Ok(());
        }
        if self.question_delivery_unknown(&head.conversation.id, &interaction.id) {
            return Err("消息送达结果未知".into());
        }
        if self.async_question_answer_pending(&interaction.id) {
            return Err("正在提交回答".into());
        }
        if head.conversation.parent_conversation_id.is_some() {
            return Err("请回到父会话回答这个问题。".into());
        }
        let admission = Self::submission_admission(&self.session, head);
        if admission.offer_queue || admission.can_steer {
            Ok(())
        } else {
            admission.send.map_err(|reason| {
                match head.input_access {
                    InputAccess::ExternalController => self
                        .question_controller_name(head)
                        .map(|name| format!("{name} 正在控制此会话；草稿已保留，释放后可继续")),
                    InputAccess::ExternalExecution => self
                        .question_controller_name(head)
                        .map(|name| format!("此会话正在 {name} 中执行，请等待执行结束")),
                    _ => None,
                }
                .unwrap_or_else(|| reason.to_owned())
            })
        }
    }

    pub(super) fn apply_submission_admission(&self, snapshot: &mut ConversationSnapshot) {
        let admission = Self::submission_admission(
            &self.session,
            &ConversationHead::from_native_state(snapshot),
        );
        admission.apply(snapshot);
        let head = ConversationHead::from_native_state(snapshot);
        snapshot.follow_up.interaction_replies = head
            .pending_interactions
            .iter()
            .map(|interaction| {
                let access = self.interaction_reply_admission(&head, interaction);
                crate::conversation::InteractionReplyAccess {
                    interaction_id: interaction.id.clone(),
                    allowed: access.is_ok(),
                    answer_in_parent: !interaction.requires_live_reply()
                        && head.conversation.parent_conversation_id.is_some(),
                    reason: access.err().or_else(|| {
                        (head.input_access == InputAccess::ExternalQueue
                            && !interaction.requires_live_reply())
                        .then(|| {
                            self.question_controller_name(&head).map_or_else(
                                || "提交后由其他客户端执行".into(),
                                |name| format!("提交后由 {name} 执行"),
                            )
                        })
                    }),
                }
            })
            .collect();
        // A receipt can hide a question while its message is still in the local queue.
        // Keep its identity in the projection so clients can retain an unfinished draft.
        for id in self.queued_question_ids(&head.conversation.id) {
            if !snapshot
                .follow_up
                .interaction_replies
                .iter()
                .any(|reply| reply.interaction_id == id)
            {
                snapshot.follow_up.interaction_replies.push(
                    crate::conversation::InteractionReplyAccess {
                        interaction_id: id.to_owned(),
                        allowed: false,
                        answer_in_parent: false,
                        reason: None,
                    },
                );
            }
        }
        let owns_input = snapshot.actions.input_access == InputAccess::Editable
            && self.check_handoff_input(snapshot).is_ok();
        if owns_input && self.session.send_queue.preparation_cancellable() {
            snapshot.actions.can_cancel = true;
        }
        if matches!(&self.session.active_state, ActiveState::Native(native) if native.claude_later_pending())
        {
            snapshot.actions.can_send = false;
            snapshot.actions.can_cancel = owns_input;
        }
        if self.session.side.is_some() {
            snapshot.follow_up.can_resume = false;
            snapshot.follow_up.can_compact = false;
        }
    }
}

#[cfg(test)]
mod tests;
