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
        let handed_off = matches!(
            head.control_handoff,
            Some(ControlHandoff::Releasing | ControlHandoff::Released)
        );
        let common = if handed_off {
            Err("会话已申请交还，请先恢复 Velune 控制")
        } else if head.input_access != InputAccess::Editable {
            Err("当前会话不能提交输入")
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
        let handed_off = matches!(
            snapshot.follow_up.control_handoff,
            Some(ControlHandoff::Releasing | ControlHandoff::Released)
        );
        if snapshot.actions.input_access != InputAccess::Editable || handed_off {
            for editable in &mut snapshot.follow_up.editable {
                editable.in_place = false;
            }
            if !snapshot.follow_up.editable.is_empty() {
                snapshot.follow_up.edit_in_place_unavailable_reason = Some(
                    match snapshot.actions.input_access {
                        InputAccess::CheckingControl => "正在确认会话控制权",
                        InputAccess::ExternalController => "会话由另一客户端控制",
                        InputAccess::ControlUnavailable => "暂时无法取得会话控制权",
                        InputAccess::ExternalExecution => "当前回复在另一客户端中执行",
                        InputAccess::ReadOnly => "此会话为只读",
                        InputAccess::Editable => "会话已交还原生客户端",
                    }
                    .into(),
                );
            }
        }
        if handed_off {
            snapshot.follow_up.can_fork = false;
            for turn in &mut snapshot.transcript_turns {
                turn.can_fork = false;
            }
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

    pub(super) fn apply_submission_admission(&self, snapshot: &mut ConversationSnapshot) {
        let admission = Self::submission_admission(
            &self.session,
            &ConversationHead::from_native_state(snapshot),
        );
        admission.apply(snapshot);
        if self.session.send_queue.preparation_cancellable() {
            snapshot.actions.can_cancel = true;
        }
        if matches!(&self.session.active_state, ActiveState::Native(native) if native.claude_later_pending())
        {
            snapshot.actions.can_send = false;
            snapshot.actions.can_cancel = true;
        }
        if self.session.side.is_some() {
            snapshot.follow_up.can_resume = false;
            snapshot.follow_up.can_compact = false;
        }
    }
}

#[cfg(test)]
mod tests;
