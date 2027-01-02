use super::*;

#[derive(Clone)]
pub(in crate::local) struct ContextPreparationGate {
    pub(in crate::local) work_id: String,
    pub(in crate::local) queued_message_id: String,
    pub(in crate::local) target_runtime_id: String,
    pub(in crate::local) state: PreparationState,
    pub(in crate::local) dispatching: bool,
    pub(in crate::local) request_bound: bool,
    pub(in crate::local) failure: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreparationState {
    Running,
    Cancelling,
    Ready,
    Failed,
    Cancelled,
}

impl CoreRuntime {
    pub(crate) fn queued_handoff_execution(
        &self,
        conversation_id: &str,
        target_runtime_id: &str,
    ) -> Option<String> {
        let session = std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.conversation_id() == Some(conversation_id))?;
        handoff_execution(session, target_runtime_id)
    }
    pub(crate) fn pause_queued_conversation(&mut self, conversation_id: &str) {
        if let Some(session) = std::iter::once(&mut self.session)
            .chain(&mut self.parked)
            .find(|session| session.conversation_id() == Some(conversation_id))
        {
            session.send_queue.pause_after_stop();
        }
    }
    pub(crate) fn cancel_accepted_queued_handoff(
        &mut self,
        conversation_id: &str,
        target_runtime_id: &str,
        execution_id: Option<&str>,
    ) -> Result<(), RuntimeError> {
        if let Some(expected) = execution_id
            && self
                .queued_handoff_execution(conversation_id, target_runtime_id)
                .as_deref()
                == Some(expected)
            && self.turn_running()
        {
            self.cancel(target_runtime_id)?;
        }
        Ok(())
    }
    pub(crate) fn handoff_queue_is_empty(&self, conversation_id: &str) -> bool {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.conversation_id() == Some(conversation_id))
            .is_none_or(|session| session.send_queue.is_empty())
    }
    pub(crate) fn queued_handoff_turn(
        &self,
        conversation_id: &str,
        queued_id: &str,
    ) -> Result<TurnRequest, RuntimeError> {
        let session = std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.conversation_id() == Some(conversation_id))
            .ok_or_else(|| RuntimeError::invalid("排队会话已不可用"))?;
        let first = session
            .send_queue
            .turns
            .front()
            .filter(|turn| turn.id == queued_id)
            .ok_or_else(|| RuntimeError::invalid("此消息已不在队首，请刷新后重试"))?;
        Ok(first.request.clone())
    }

    pub(crate) fn begin_queued_handoff(
        &mut self,
        request: TurnRequest,
        work_id: &str,
        retry: Option<&str>,
    ) -> Result<(String, SnapshotResult), RuntimeError> {
        self.require_input_access()?;
        let source = self
            .current_snapshot()
            .ok_or_else(|| RuntimeError::invalid("请选择会话"))?;
        if source.conversation.id != request.conversation_id
            || source.conversation.runtime_id != request.source_runtime_id
        {
            return Err(RuntimeError::invalid("排队来源会话已改变"));
        }
        let native = self
            .native_snapshot()
            .ok_or_else(|| RuntimeError::invalid("来源上下文不可用"))?;
        Self::submission_admission(&self.session, &ConversationHead::from_native_state(&native))
            .accept_queue
            .map_err(|error| RuntimeError::invalid(error))?;
        if request.turn.text.trim().is_empty() && request.turn.attachments.is_empty() {
            return Err(RuntimeError::invalid("请输入消息正文"));
        }
        if retry.is_none() {
            self.resolve_turn_request(
                &request.runtime_id,
                &request.conversation_id,
                request.selection.as_ref(),
                &request.turn,
            )?;
        }
        let queue = &mut self.session.send_queue;
        let id = if let Some(id) = retry {
            if queue
                .turns
                .front()
                .is_none_or(|turn| turn.id != id || !same_turn(&turn.request, &request))
            {
                return Err(RuntimeError::invalid(
                    "排队消息或执行配置已改变，请重新打开确认",
                ));
            }
            id.to_owned()
        } else {
            if !queue.turns.is_empty() {
                return Err(RuntimeError::invalid(
                    "已有排队消息，请处理现有队列后再开始运行时切换",
                ));
            }
            let id = queued_id();
            queue
                .turns
                .push_back(QueuedTurn::new(id.clone(), request.clone()));
            id
        };
        queue.preparation = Some(ContextPreparationGate {
            work_id: work_id.into(),
            queued_message_id: id.clone(),
            target_runtime_id: request.runtime_id,
            state: PreparationState::Running,
            dispatching: false,
            request_bound: false,
            failure: None,
        });
        queue.paused = None;
        let result = self.accepted_submission_result(crate::SubmissionReceipt::Queued {
            queue_id: id.clone(),
        })?;
        Ok((id, result))
    }

    pub(crate) fn queued_preparation_state(&self, work_id: &str) -> Option<PreparationState> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .find_map(|session| {
                let queue = &session.send_queue;
                let pending = queue.turns.front().and_then(|head| match &head.delivery {
                    QueueDelivery::Awaiting { preparation, .. } => preparation.as_ref(),
                    _ => None,
                });
                queue
                    .preparation
                    .as_ref()
                    .or(pending)
                    .filter(|gate| gate.work_id == work_id)
                    .map(|gate| gate.state)
            })
    }

    pub(crate) fn record_queued_preparation_failure(&mut self, work_id: &str, detail: &str) {
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            if let Some(gate) =
                session.send_queue.preparation.as_mut().filter(|gate| {
                    gate.work_id == work_id && gate.state == PreparationState::Failed
                })
            {
                gate.failure = Some(detail.to_owned());
            }
        }
    }

    pub(crate) fn sync_queued_preparation(&mut self, work_id: &str, state: PreparationState) {
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            let queue = &mut session.send_queue;
            let Some(gate) = queue
                .preparation
                .as_mut()
                .filter(|gate| gate.work_id == work_id)
            else {
                continue;
            };
            if gate.state == PreparationState::Cancelled && state != PreparationState::Cancelled {
                continue;
            }
            gate.state = state;
            if matches!(
                state,
                PreparationState::Failed | PreparationState::Cancelled
            ) {
                gate.dispatching = false;
                queue
                    .paused
                    .get_or_insert(if state == PreparationState::Cancelled {
                        QueuePause::TurnStopped
                    } else {
                        QueuePause::SendFailed
                    });
            }
        }
    }

    pub(crate) fn queued_prepared_candidate(&mut self, work_id: &str) -> Option<TurnRequest> {
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            let queue = &mut session.send_queue;
            let Some(gate) = queue
                .preparation
                .as_mut()
                .filter(|gate| gate.work_id == work_id)
            else {
                continue;
            };
            if gate.state != PreparationState::Ready || gate.dispatching || queue.paused.is_some() {
                return None;
            }
            let turn = queue
                .turns
                .front()
                .filter(|turn| turn.id == gate.queued_message_id)?;
            gate.dispatching = true;
            gate.request_bound = true;
            return Some(turn.request.clone());
        }
        None
    }

    pub(crate) fn pause_queued_preparation(&mut self, work_id: &str) {
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            let queue = &mut session.send_queue;
            if let Some(gate) = queue
                .preparation
                .as_mut()
                .filter(|gate| gate.work_id == work_id)
            {
                gate.dispatching = false;
                queue.paused = Some(QueuePause::SendFailed);
            }
        }
    }

    pub(crate) fn unbind_queued_preparation(&mut self, work_id: &str) {
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            if let Some(gate) = session
                .send_queue
                .preparation
                .as_mut()
                .filter(|gate| gate.work_id == work_id)
            {
                gate.request_bound = false;
            }
        }
    }
    pub(crate) fn require_queued_handoff_retry(
        &self,
        conversation_id: &str,
        queued_id: &str,
    ) -> Result<(), RuntimeError> {
        let session = std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.conversation_id() == Some(conversation_id))
            .ok_or_else(|| RuntimeError::invalid("排队会话已不可用"))?;
        let gate = session
            .send_queue
            .preparation
            .as_ref()
            .filter(|gate| gate.queued_message_id == queued_id)
            .ok_or_else(|| RuntimeError::invalid("此消息不再需要摘要，请从现有队列继续"))?;
        if gate.dispatching
            || !matches!(
                gate.state,
                PreparationState::Failed | PreparationState::Cancelled
            )
        {
            return Err(RuntimeError::invalid(
                "接续准备仍在进行或可直接继续发送，请勿重复生成摘要",
            ));
        }
        Ok(())
    }
    pub(in crate::local) fn cancel_queued_preparation(&mut self) -> bool {
        let queue = &mut self.session.send_queue;
        let Some(gate) = &mut queue.preparation else {
            return false;
        };
        gate.state = PreparationState::Cancelled;
        queue.paused = Some(QueuePause::TurnStopped);
        true
    }

    pub(in crate::local) fn take_prepared_queue_turn(
        &mut self,
        work_id: &str,
        request: &mut TurnRequest,
        expected_queue_id: Option<&str>,
    ) -> Result<Option<ContextPreparationGate>, RuntimeError> {
        let queue = &mut self.session.send_queue;
        let Some(gate) = &queue.preparation else {
            if expected_queue_id.is_some() {
                return Err(RuntimeError::invalid(
                    "拥有本次接续的排队消息已移除，未发送消息",
                ));
            }
            return Ok(None);
        };
        let Some(turn) = queue.turns.front().filter(|turn| {
            gate.work_id == work_id
                && expected_queue_id.is_none_or(|id| gate.queued_message_id == id)
                && gate.state == PreparationState::Ready
                && queue.paused.is_none()
                && turn.id == gate.queued_message_id
                && same_turn(&turn.request, request)
        }) else {
            return Err(RuntimeError::invalid(
                "排队接续已取消、暂停或输入已改变；未发送消息",
            ));
        };
        request.cohub_source = turn.request.cohub_source;
        let id = gate.queued_message_id.clone();
        self.record_recovered_dispatch(&id)?;
        Ok(self.session.send_queue.preparation.take())
    }

    pub(in crate::local) fn finish_prepared_queue_turn(
        &mut self,
        gate: Option<ContextPreparationGate>,
        effort: Option<&String>,
        result: Result<(), &RuntimeError>,
    ) {
        let Some(gate) = gate else { return };
        if let Some(head) = self
            .session
            .send_queue
            .turns
            .front_mut()
            .filter(|head| head.id == gate.queued_message_id)
        {
            head.request.turn.effort = effort.cloned();
        }
        let operation_id = self.send_operation_id().map(str::to_owned);
        if let Some(ticket) = self.started_send_ticket() {
            if let Some(head) = self
                .session
                .send_queue
                .turns
                .front_mut()
                .filter(|head| head.id == gate.queued_message_id)
            {
                head.delivery = QueueDelivery::Awaiting {
                    ticket,
                    operation_id: operation_id.expect("prepared send has an operation ID"),
                    preparation: Some(gate),
                };
            }
        } else {
            self.settle_queued_delivery(&gate.queued_message_id, operation_id, result);
            self.restore_prepared_queue_gate(gate);
        }
    }

    pub(crate) fn settle_prepared_queue_submission(
        &mut self,
        ticket: ExecutionTicket,
        result: Result<(), &RuntimeError>,
    ) -> Option<String> {
        let original = self.session.key;
        self.focus_key(ticket.session);
        if self.session.key != ticket.session {
            self.focus_key(original);
            return None;
        }
        let prepared =
            self.session
                .send_queue
                .turns
                .front()
                .and_then(|head| match &head.delivery {
                    QueueDelivery::Awaiting {
                        ticket: pending,
                        operation_id,
                        preparation: Some(gate),
                    } if *pending == ticket => Some((operation_id.clone(), gate.clone())),
                    _ => None,
                });
        let execution = prepared.and_then(|(operation_id, gate)| {
            let accepted = result.is_ok() || result.is_err_and(RuntimeError::delivery_accepted);
            let execution = accepted
                .then(|| handoff_execution(&self.session, &gate.target_runtime_id))
                .flatten();
            self.settle_queued_delivery(&gate.queued_message_id, Some(operation_id), result);
            self.restore_prepared_queue_gate(gate);
            execution
        });
        self.focus_key(original);
        execution
    }

    pub(super) fn restore_prepared_queue_gate(&mut self, mut gate: ContextPreparationGate) {
        let queue = &mut self.session.send_queue;
        if !queue
            .turns
            .front()
            .is_some_and(|turn| turn.id == gate.queued_message_id)
        {
            return;
        }
        let committed = self
            .conversation_links
            .iter()
            .filter_map(|link| link.segments.last())
            .any(|segment| {
                segment.runtime_instance_id == gate.target_runtime_id
                    && segment
                        .imported
                        .as_ref()
                        .and_then(|import| import.summary_work_id.as_deref())
                        == Some(&gate.work_id)
            });
        if !committed {
            gate.dispatching = false;
            gate.request_bound = false;
            queue.preparation = Some(gate);
        }
    }
}

fn handoff_execution(session: &session::Session, target_runtime_id: &str) -> Option<String> {
    let snapshot = session.projected()?;
    if snapshot.conversation.runtime_id != target_runtime_id {
        return None;
    }
    snapshot
        .executions
        .current
        .as_ref()
        .map(|current| current.execution_id.clone())
}
