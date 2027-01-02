use super::*;
use crate::conversation::{
    QueuedMessageActionReview, QueuedMessageActions, QueuedMessageMoveReview,
};
use crate::local::follow_up::edits::{
    COHUB_QUEUE_EDIT_UNAVAILABLE, EXTERNAL_QUEUE_EDIT_UNAVAILABLE,
};
use crate::local::submission::{SubmissionAdmission, queue_steer_unavailable_reason};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum QueueActionIntent {
    Edit,
    Withdraw,
    Remove,
    Steer,
    Move(u32),
    RetryUnknown,
    DiscardUnknown,
}

fn failure_message(error: &RuntimeError) -> String {
    velune_application_api::Failure::from(error).message.clone()
}

fn review(
    result: Result<(), RuntimeError>,
    expected_revision: Option<u64>,
    operation_id: Option<String>,
) -> QueuedMessageActionReview {
    QueuedMessageActionReview {
        enabled: result.is_ok(),
        disabled_reason: result.err().as_ref().map(failure_message),
        expected_revision,
        operation_id,
    }
}

fn unavailable(reason: &str) -> QueuedMessageActionReview {
    review(
        Err(RuntimeError::invalid_message(reason.into())),
        None,
        None,
    )
}

impl CoreRuntime {
    fn check_queued_steer(
        &self,
        turn: &QueuedTurn,
        head: &ConversationHead,
        admission: &SubmissionAdmission,
    ) -> Result<(), RuntimeError> {
        let availability = self.queued_steer_availability(turn, admission.steer_availability);
        match queue_steer_unavailable_reason(availability, self.session.compacting, &head.run_state)
        {
            None => Ok(()),
            Some(reason) => Err(RuntimeError::invalid(reason)),
        }
    }

    pub(super) fn check_local_queue_action(
        &self,
        head: &ConversationHead,
        admission: &SubmissionAdmission,
        id: &str,
        intent: QueueActionIntent,
        expected_revision: Option<u64>,
        operation_id: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let queue = &self.session.send_queue;
        if matches!(
            intent,
            QueueActionIntent::RetryUnknown | QueueActionIntent::DiscardUnknown
        ) {
            if intent == QueueActionIntent::RetryUnknown {
                self.check_head_handoff(head)?;
                Self::check_input_access(head.input_access)?;
                admission.accept_queue.map_err(RuntimeError::invalid)?;
            }
            let matches = queue.turns.front().is_some_and(|head_turn| {
                head_turn.id == id
                    && head_turn.delivery.blocking_class() == Some(FailureClass::OutcomeUnknown)
                    && head_turn.delivery.operation_id() == operation_id
            });
            if matches
                && queue.turns[0].delivery.native_id().is_some()
                && (self.session.has_pending_execution()
                    || (intent == QueueActionIntent::RetryUnknown
                        && (head.run_state == RunState::Failed
                            || self.detached_turns.connection_lost(&head.conversation.id))))
            {
                return Err(RuntimeError::invalid(
                    "请先重新连接并核对原生消息的发送结果",
                ));
            }
            return if matches {
                Ok(())
            } else {
                Err(RuntimeError::classified_invalid(
                    "队首发送记录已改变，请刷新后再核对".into(),
                    FailureClass::Stale,
                ))
            };
        }
        let index = queue.reviewed_position(id, expected_revision)?;
        match intent {
            QueueActionIntent::Edit | QueueActionIntent::Withdraw | QueueActionIntent::Remove => {
                queue.checked_editable_index(index)
            }
            QueueActionIntent::Move(target) => {
                queue.checked_editable_index(index)?;
                if queue.turns[index].delivery.locked()
                    || (queue.delivery_locked() && (index == 0 || target == 0))
                {
                    return Err(RuntimeError::invalid(
                        "队列有消息正在确认或需要核对，暂不能改变此项顺序",
                    ));
                }
                if queue.preparation.as_ref().is_some_and(|gate| {
                    gate.dispatching && (gate.queued_message_id == id || target == 0)
                }) {
                    return Err(RuntimeError::invalid("队首正在派发，暂不能改变顺序"));
                }
                Ok(())
            }
            QueueActionIntent::Steer => {
                self.check_head_handoff(head)?;
                queue.checked_editable_index(index)?;
                if let Some(class) = queue.delivery_block() {
                    return Err(RuntimeError::classified_invalid(
                        "请等待当前发送确认，或先处理结果未知的消息".into(),
                        class,
                    ));
                }
                if queue.preparation.is_some() {
                    return Err(RuntimeError::invalid("接续准备期间不能插入消息"));
                }
                self.check_queued_steer(&queue.turns[index], head, admission)
            }
            QueueActionIntent::RetryUnknown | QueueActionIntent::DiscardUnknown => unreachable!(),
        }
    }

    fn check_native_queue_action(
        &self,
        head: &ConversationHead,
        admission: &SubmissionAdmission,
        item: &QueuedMessage,
        intent: QueueActionIntent,
    ) -> Result<(), RuntimeError> {
        if item.id.starts_with("codex-queued:") {
            return Err(RuntimeError::invalid(EXTERNAL_QUEUE_EDIT_UNAVAILABLE));
        }
        if !item.id.starts_with("cohub-queued:") || !self.is_cohub_context() {
            return Err(RuntimeError::invalid("此 Cohub 排队消息已发出或删除"));
        }
        match intent {
            QueueActionIntent::Remove => {
                if matches!(self.session.active_state, ActiveState::Pending(_)) {
                    Err(RuntimeError::busy())
                } else {
                    Ok(())
                }
            }
            QueueActionIntent::Steer => {
                self.check_head_handoff(head)?;
                if item.pending_steer {
                    return Err(RuntimeError::invalid(
                        "已安排插入本轮，正在等待当前工具调用结束",
                    ));
                }
                let upstream = item
                    .steer_availability
                    .unwrap_or(QueueSteerAvailability::Available);
                let availability =
                    if admission.steer_availability != QueueSteerAvailability::Available {
                        admission.steer_availability
                    } else {
                        upstream
                    };
                if let Some(reason) = queue_steer_unavailable_reason(
                    availability,
                    self.session.compacting,
                    &head.run_state,
                ) {
                    return Err(RuntimeError::invalid(reason));
                }
                if matches!(self.session.active_state, ActiveState::Pending(_)) {
                    Err(RuntimeError::busy())
                } else {
                    Ok(())
                }
            }
            QueueActionIntent::Edit
            | QueueActionIntent::Withdraw
            | QueueActionIntent::Move(_)
            | QueueActionIntent::RetryUnknown
            | QueueActionIntent::DiscardUnknown => {
                Err(RuntimeError::invalid(COHUB_QUEUE_EDIT_UNAVAILABLE))
            }
        }
    }

    pub(super) fn local_queue_actions(
        &self,
        turn: &QueuedTurn,
        local_index: usize,
        native_count: usize,
        local_count: usize,
        head: &ConversationHead,
        admission: &SubmissionAdmission,
    ) -> QueuedMessageActions {
        let revision = Some(turn.edit_revision);
        let operation_id = turn.delivery.operation_id().map(str::to_owned);
        let action = |intent, expected, operation_id: Option<String>| {
            review(
                self.check_local_queue_action(
                    head,
                    admission,
                    &turn.id,
                    intent,
                    expected,
                    operation_id.as_deref(),
                ),
                expected,
                operation_id,
            )
        };
        let mut moves = Vec::new();
        for target in 0..local_count {
            if target == local_index {
                continue;
            }
            let result = self.check_local_queue_action(
                head,
                admission,
                &turn.id,
                QueueActionIntent::Move(target as u32),
                revision,
                None,
            );
            moves.push(QueuedMessageMoveReview {
                row_index: (native_count + target) as u32,
                operation_index: target as u32,
                expected_revision: turn.edit_revision,
                enabled: result.is_ok(),
                disabled_reason: result.err().as_ref().map(failure_message),
            });
        }
        QueuedMessageActions {
            edit: action(QueueActionIntent::Edit, revision, None),
            withdraw: action(QueueActionIntent::Withdraw, revision, None),
            remove: action(QueueActionIntent::Remove, revision, None),
            steer: action(QueueActionIntent::Steer, revision, None),
            retry_unknown: action(QueueActionIntent::RetryUnknown, None, operation_id.clone()),
            discard_unknown: action(QueueActionIntent::DiscardUnknown, None, operation_id),
            moves,
        }
    }

    pub(super) fn native_queue_actions(
        &self,
        item: &QueuedMessage,
        head: &ConversationHead,
        admission: &SubmissionAdmission,
    ) -> QueuedMessageActions {
        let action = |intent| {
            review(
                self.check_native_queue_action(head, admission, item, intent),
                None,
                item.operation_id.clone(),
            )
        };
        let unsupported = unavailable(if item.id.starts_with("codex-queued:") {
            EXTERNAL_QUEUE_EDIT_UNAVAILABLE
        } else {
            COHUB_QUEUE_EDIT_UNAVAILABLE
        });
        QueuedMessageActions {
            edit: unsupported.clone(),
            withdraw: unsupported.clone(),
            remove: action(QueueActionIntent::Remove),
            steer: action(QueueActionIntent::Steer),
            retry_unknown: unsupported.clone(),
            discard_unknown: unsupported,
            moves: Vec::new(),
        }
    }

    pub(super) fn validate_local_queue_operation(
        &mut self,
        operation: &SendQueueOperation,
    ) -> Result<(), RuntimeError> {
        let native_head = self
            .session
            .send_queue
            .turns
            .front()
            .filter(|turn| turn.delivery.native_id().is_some())
            .map(|turn| turn.id.clone());
        self.take_native_later_facts();
        let snapshot = self
            .native_snapshot()
            .ok_or_else(|| RuntimeError::invalid("请选择会话"))?;
        let head = ConversationHead::from_native_state(&snapshot);
        let admission = Self::submission_admission(&self.session, &head);
        let (id, intent, expected_revision, operation_id) = match operation {
            SendQueueOperation::Edit { id, .. } => {
                (id.as_str(), QueueActionIntent::Edit, None, None)
            }
            SendQueueOperation::Replace {
                id,
                expected_revision,
                ..
            } => (
                id.as_str(),
                QueueActionIntent::Edit,
                Some(*expected_revision),
                None,
            ),
            SendQueueOperation::Withdraw {
                id,
                expected_revision,
            } => (
                id.as_str(),
                QueueActionIntent::Withdraw,
                Some(*expected_revision),
                None,
            ),
            SendQueueOperation::Remove {
                id,
                expected_revision,
            } => (
                id.as_str(),
                QueueActionIntent::Remove,
                *expected_revision,
                None,
            ),
            SendQueueOperation::Move {
                id,
                index,
                expected_revision,
            } => (
                id.as_str(),
                QueueActionIntent::Move(*index),
                *expected_revision,
                None,
            ),
            SendQueueOperation::Steer {
                id,
                expected_revision,
            } => (
                id.as_str(),
                QueueActionIntent::Steer,
                *expected_revision,
                None,
            ),
            SendQueueOperation::RetryUnknown { id, operation_id } => (
                id.as_str(),
                QueueActionIntent::RetryUnknown,
                None,
                Some(operation_id.as_str()),
            ),
            SendQueueOperation::DiscardUnknown { id, operation_id } => (
                id.as_str(),
                QueueActionIntent::DiscardUnknown,
                None,
                Some(operation_id.as_str()),
            ),
            SendQueueOperation::Add { .. } | SendQueueOperation::Resume => return Ok(()),
        };
        if native_head.as_deref() == Some(id)
            && !self
                .session
                .send_queue
                .turns
                .iter()
                .any(|turn| turn.id == id)
        {
            return Err(RuntimeError::invalid("Claude Code 已经开始执行此排队消息"));
        }
        self.check_local_queue_action(
            &head,
            &admission,
            id,
            intent,
            expected_revision,
            operation_id,
        )?;
        self.withdraw_native_later(id, intent)
    }

    pub(in crate::local) fn validate_cohub_queue_action(
        &mut self,
        id: &str,
        steer: bool,
    ) -> Result<(), RuntimeError> {
        let head = self
            .submission_context()
            .filter(|_| self.is_cohub_context())
            .ok_or_else(|| RuntimeError::invalid("此 Cohub 排队消息已发出或删除"))?;
        let item = head
            .queue
            .iter()
            .find(|item| item.id == id)
            .ok_or_else(|| RuntimeError::invalid("此 Cohub 排队消息已发出或删除"))?;
        let admission = Self::submission_admission(&self.session, &head);
        self.check_native_queue_action(
            &head,
            &admission,
            item,
            if steer {
                QueueActionIntent::Steer
            } else {
                QueueActionIntent::Remove
            },
        )
    }
}
