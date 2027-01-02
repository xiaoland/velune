use super::*;
use crate::local::model_selection::TurnPurpose;

impl CoreRuntime {
    fn queued_send_plan(
        &self,
        request: &TurnRequest,
        purpose: TurnPurpose,
    ) -> Result<velune_agent_runtime::send_plan::SendPlan, RuntimeError> {
        let options = self.resolve_turn_request_for(
            &request.runtime_id,
            &request.conversation_id,
            request.selection.as_ref(),
            &request.turn,
            purpose,
        )?;
        Ok(self.turn_send_plan(&options)?.plan)
    }

    pub(super) fn queue_waiting(
        &self,
        input_access: InputAccess,
        purpose: TurnPurpose,
    ) -> Option<QueueWait> {
        use velune_agent_runtime::send_plan::{SendHold, SendPlan};
        let queue = &self.session.send_queue;
        let head = queue.turns.front()?;
        if queue.turns.iter().any(|turn| {
            matches!(
                turn.delivery,
                QueueDelivery::Awaiting { .. }
                    | QueueDelivery::Native {
                        state: ClaudeLaterState::Pending,
                        ..
                    }
            )
        }) {
            return Some(QueueWait::DeliveryConfirmation);
        }
        if queue.preparation.is_some() {
            return Some(QueueWait::ContextPreparation);
        }
        if self.control_transition_pending(&head.request.runtime_id, &head.request.conversation_id)
            || self.session.has_pending_execution()
            || self.current_handoff_blocks_dispatch()
            || matches!(
                input_access,
                InputAccess::CheckingControl
                    | InputAccess::ControlUnavailable
                    | InputAccess::ExternalController
                    | InputAccess::ExternalQueue
                    | InputAccess::ExternalExecution
            )
        {
            return Some(QueueWait::Control);
        }
        if self.turn_running() || self.session.compacting {
            return None;
        }
        match self.queued_send_plan(&head.request, purpose) {
            Ok(SendPlan::Relaunch { .. }) if self.session.work_pending() => {
                Some(QueueWait::SubAgents)
            }
            Ok(SendPlan::Hold {
                reason: SendHold::Foreground,
            }) if self.session.work_pending() => Some(QueueWait::SubAgents),
            Ok(SendPlan::Hold { .. }) => Some(QueueWait::Control),
            _ => None,
        }
    }

    pub(in crate::local) fn send_next_queued(&mut self) {
        let queue = &self.session.send_queue;
        if self.restart_shutdown.is_some()
            || queue.restart_gate.is_some()
            || queue.turns.is_empty()
            || queue.paused.is_some()
            || queue.delivery_locked()
            || queue.dispatching
            || self.session.compacting
            || self.login_running()
        {
            return;
        }
        let input_access = self
            .submission_context()
            .map(|snapshot| snapshot.input_access);
        if input_access
            .is_none_or(|access| self.queue_waiting(access, TurnPurpose::Start).is_some())
        {
            return;
        }
        let turn = self
            .session
            .send_queue
            .turns
            .front()
            .expect("validated queue");
        if turn.delivery.native_id().is_some() {
            return;
        }
        let later = if self.turn_running() {
            if input_access != Some(InputAccess::Editable) {
                return;
            }
            let Some(options) = self.native_later_options(turn) else {
                return;
            };
            Some(options)
        } else {
            None
        };
        let id = turn.id.clone();
        let mcp = turn.mcp;
        let revision = turn.edit_revision;
        let mut request = turn.request.clone();
        let staged = match &turn.attachments {
            Some(QueuedAttachmentStage::Pending) => return,
            Some(QueuedAttachmentStage::Prepared(staged)) => Some(staged.clone()),
            None => match self.capture_selected_attachment_work(
                &request.runtime_id,
                &request.conversation_id,
                &request.turn.attachments,
            ) {
                Ok(Some(work)) => {
                    self.session
                        .send_queue
                        .turns
                        .front_mut()
                        .expect("validated queue")
                        .attachments = Some(QueuedAttachmentStage::Pending);
                    self.queued_attachment_work.push((id, revision, work));
                    self.signal_owner(OwnerEvent::Sessions);
                    return;
                }
                Ok(None) => None,
                Err(error) => {
                    self.settle_queued_delivery(&id, None, Err(&error));
                    return;
                }
            },
        };
        self.session
            .send_queue
            .turns
            .front_mut()
            .expect("validated queue")
            .attachments = None;
        let staged = match staged.transpose() {
            Ok(staged) => staged,
            Err(error) => {
                self.settle_queued_delivery(&id, None, Err(&RuntimeError::from(error)));
                return;
            }
        };
        if let Some(options) = later {
            self.submit_native_later(&id, &request, &options, staged.as_ref());
            return;
        }
        let mut dispatched = false;
        let (result, ticket, operation_id) = self.dispatch_send(|core| {
            core.record_recovered_dispatch(&id)?;
            dispatched = true;
            if mcp {
                core.start_mcp_queued(&id)?;
                core.send_mcp_turn(request.clone(), None)
            } else {
                core.send_and_restore(&mut request, staged.as_ref())
            }
        });
        if !dispatched
            && operation_id.is_some()
            && let Err(error) = result
        {
            tracing::warn!(target: "velune_application", event = "restart_queue_dispatch_blocked", detail = %error);
            self.session.send_queue.paused = Some(QueuePause::SendFailed);
            return;
        }
        if let Some(head) = self
            .session
            .send_queue
            .turns
            .iter_mut()
            .find(|turn| turn.id == id)
        {
            head.request.turn.effort = request.turn.effort;
            if matches!(
                &result,
                Err(RuntimeError::OutstandingWork(_) | RuntimeError::Busy(_))
            ) || matches!(&result, Err(RuntimeError::Contract(failure)) if failure.code == "control_held_elsewhere")
            {
                head.attachments = staged.map(|files| QueuedAttachmentStage::Prepared(Ok(files)));
            }
        }
        if let Some(ticket) = ticket {
            self.wait_for_queued_submission(&id, ticket, operation_id);
        } else {
            self.settle_queued_delivery(&id, operation_id, result.as_ref().map(|_| ()));
        }
    }

    pub(crate) fn finish_queued_attachments(
        &mut self,
        id: &str,
        revision: u64,
        files: Result<super::super::attachments::StagedAttachments, crate::Failure>,
    ) {
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            if let Some(turn) = session.send_queue.turns.iter_mut().find(|turn| {
                turn.id == id
                    && turn.edit_revision == revision
                    && matches!(turn.attachments, Some(QueuedAttachmentStage::Pending))
            }) {
                turn.attachments = Some(QueuedAttachmentStage::Prepared(files));
                self.signal_owner(OwnerEvent::Sessions);
                break;
            }
        }
    }

    pub(in crate::local) fn steer_queued_turn(
        &mut self,
        id: &str,
        files: Option<&super::super::attachments::StagedAttachments>,
    ) -> Result<(), RuntimeError> {
        let index = self.session.send_queue.position(id)?;
        let request = self.session.send_queue.turns[index].request.clone();
        let question = request.question_id.is_some();
        let mut turn = request.turn.clone();
        if question {
            // The current turn already has its execution settings applied.
            turn.permission_mode = None;
        }
        self.session.send_queue.turns[index].steering = true;
        let mut dispatched = false;
        let (result, ticket, operation_id) = self.dispatch_send(|core| {
            core.record_recovered_dispatch(id)?;
            dispatched = true;
            let operation_id = core.send_operation_id().map(str::to_owned);
            core.steer_with_operation_id(
                &turn,
                (!question).then_some(request.runtime_id.as_str()),
                operation_id.as_deref(),
                files,
            )
        });
        if let Some(ticket) = ticket {
            self.wait_for_queued_submission(id, ticket, operation_id);
        } else {
            let ended = question
                && !self.session.turn_running()
                && result
                    .as_ref()
                    .is_err_and(|error| !error.delivery_unknown() && !error.delivery_accepted());
            if dispatched
                && (question
                    || self.session.send_queue.turns[index].recovered
                    || result.is_ok()
                    || result
                        .as_ref()
                        .is_err_and(|error| error.delivery_unknown() || error.delivery_accepted()))
            {
                self.settle_queued_delivery(id, operation_id, result.as_ref().map(|_| ()));
            } else {
                self.session.send_queue.turns[index].steering = false;
            }
            let retained = question
                && (ended
                    || result.as_ref().is_err_and(|error| {
                        matches!(
                            error,
                            RuntimeError::OutstandingWork(_) | RuntimeError::Busy(_)
                        )
                    }));
            if !retained {
                result?;
            }
        }
        Ok(())
    }

    pub(super) fn wait_for_queued_submission(
        &mut self,
        id: &str,
        ticket: ExecutionTicket,
        operation_id: Option<String>,
    ) {
        if let Some(turn) = self
            .session
            .send_queue
            .turns
            .iter_mut()
            .find(|turn| turn.id == id)
        {
            turn.delivery = QueueDelivery::Awaiting {
                operation_id: operation_id.expect("a native send ticket has an operation ID"),
                ticket,
                preparation: None,
            };
        }
        self.advance_queued_submission();
    }

    pub(in crate::local) fn advance_queued_submission(&mut self) {
        let Some((id, ticket, operation_id)) =
            self.session
                .send_queue
                .turns
                .iter()
                .find_map(|turn| match &turn.delivery {
                    QueueDelivery::Awaiting {
                        ticket,
                        operation_id,
                        preparation: None,
                    } => Some((&turn.id, *ticket, operation_id)),
                    _ => None,
                })
        else {
            return;
        };
        if let Some(result) = self.execution_results.remove(&ticket) {
            let id = id.clone();
            let operation_id = operation_id.clone();
            let failure = result
                .as_ref()
                .ok()
                .and_then(super::super::execution_workers::ExecutionSuccess::submission_failure);
            let delivery = result
                .as_ref()
                .map(|_| ())
                .and_then(|()| failure.as_ref().map_or(Ok(()), Err));
            self.settle_queued_delivery(&id, Some(operation_id), delivery);
        }
    }

    pub(super) fn settle_queued_delivery(
        &mut self,
        id: &str,
        operation_id: Option<String>,
        result: Result<(), &RuntimeError>,
    ) {
        let Ok(index) = self.session.send_queue.position(id) else {
            return;
        };
        // A rejected insertion into a turn that has already ended can safely
        // remain queued. An indeterminate delivery must never be sent again.
        let ended_while_steering = self.session.send_queue.turns[index].steering
            && self.session.send_queue.turns[index]
                .request
                .question_id
                .is_some()
            && !self.session.turn_running()
            && result.is_err_and(|error| !error.delivery_unknown() && !error.delivery_accepted());
        self.session.send_queue.turns[index].steering = false;
        let deferred = RuntimeError::outstanding_work();
        let result = if ended_while_steering {
            Err(&deferred)
        } else {
            result
        };
        let accepted = result.is_ok() || result.is_err_and(RuntimeError::delivery_accepted);
        let question = self.session.send_queue.turns[index]
            .request
            .question_id
            .clone();
        let rejected_question = question.is_some() && result.is_err_and(|error| {
            !error.delivery_accepted() && !error.delivery_unknown()
                && !matches!(error, RuntimeError::OutstandingWork(_) | RuntimeError::Busy(_))
                && !matches!(error, RuntimeError::Contract(failure) if failure.code == "control_held_elsewhere")
        });
        let conversation_id = self.session.send_queue.turns[index]
            .request
            .conversation_id
            .clone();
        if accepted
            && let Some(question) = question.as_deref()
            && let Err(error) = self.mark_async_question_resolved(&conversation_id, question)
        {
            tracing::warn!(event = "async_question_marks_store_failed", %error);
        }
        if self.session.send_queue.turns[index].mcp {
            self.settle_mcp_queued(
                id,
                accepted,
                result.is_err_and(RuntimeError::delivery_unknown),
            );
        }
        if let Some(attempt) = &operation_id
            && !result.is_err_and(RuntimeError::delivery_unknown)
            && let Err(error) = self.persist_recovered_queue_edit(id, |turns, index| {
                if turns[index].delivery.operation_id() != Some(attempt.as_str()) {
                    return Err(RuntimeError::invalid("账本中的派发尝试已改变"));
                }
                if accepted || rejected_question {
                    turns.remove(index);
                } else {
                    turns[index].delivery = QueueDelivery::Ready;
                }
                Ok(())
            })
        {
            tracing::warn!(target: "velune_application", event = "restart_queue_settle_failed", detail = %error);
            self.mark_queued_delivery_unknown(index, attempt.clone());
            return;
        }
        let queue = &mut self.session.send_queue;
        let turn = &mut queue.turns[index];
        match result {
            Ok(()) => {
                queue.turns.remove(index);
            }
            Err(error) if error.delivery_accepted() => {
                queue.turns.remove(index);
                tracing::warn!(target: "velune_application", event = "queued_turn_delivery_accepted_refresh_failed", detail = %error);
            }
            Err(RuntimeError::OutstandingWork(_) | RuntimeError::Busy(_)) => {
                turn.delivery = QueueDelivery::Ready;
            }
            Err(RuntimeError::Contract(failure)) if failure.code == "control_held_elsewhere" => {
                turn.delivery = QueueDelivery::Ready;
                self.control_held_elsewhere();
            }
            Err(error) if error.delivery_unknown() => {
                self.mark_queued_delivery_unknown(
                    index,
                    operation_id.expect("unknown delivery has a dispatch attempt"),
                );
            }
            Err(error) => {
                tracing::warn!(target: "velune_application", event = "queued_turn_not_sent", detail = %error);
                if rejected_question {
                    queue.turns.remove(index);
                    queue.paused = Some(QueuePause::SendFailed);
                    return;
                }
                turn.delivery = operation_id
                    .or_else(|| question.as_ref().map(|_| crate::new_record_key()))
                    .map_or(QueueDelivery::Ready, |operation_id| {
                        QueueDelivery::NotAccepted { operation_id }
                    });
                queue.paused = Some(QueuePause::SendFailed);
            }
        }
    }

    fn mark_queued_delivery_unknown(&mut self, index: usize, operation_id: String) {
        let queue = &mut self.session.send_queue;
        let mut turn = queue.turns.remove(index).expect("queued attempt");
        turn.delivery = QueueDelivery::Unknown { operation_id };
        queue.turns.push_front(turn);
        queue.paused.get_or_insert(QueuePause::DeliveryUnknown);
    }
}
