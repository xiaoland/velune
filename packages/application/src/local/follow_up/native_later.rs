use super::actions::QueueActionIntent;
use super::*;
use crate::local::model_selection::{TurnOptions, TurnPurpose};

impl CoreRuntime {
    pub(super) fn native_later_options(&self, turn: &QueuedTurn) -> Option<TurnOptions> {
        if turn.native_later_disabled
            || turn.mcp
            || self.session.mcp_turn.is_some()
            || self.session.gateway().is_some()
            || self.session.send_queue.preparation.is_some()
            || turn.request.turn.ignore_daily_limit
        {
            return None;
        }
        let head = ConversationHead::from_native_state(self.session.projected()?);
        if !Self::submission_admission(&self.session, &head).offer_queue {
            return None;
        }
        let request = &turn.request;
        let options = self
            .resolve_turn_request_for(
                &request.runtime_id,
                &request.conversation_id,
                request.selection.as_ref(),
                &request.turn,
                TurnPurpose::Start,
            )
            .ok()?;
        self.turn_send_plan(&options)
            .ok()?
            .native_later
            .then_some(options)
    }

    pub(super) fn submit_native_later(
        &mut self,
        id: &str,
        request: &TurnRequest,
        options: &TurnOptions,
        staged: Option<&StagedAttachments>,
    ) {
        let result = (|| -> Result<(), RuntimeError> {
            let message = self.deliver_turn_message(
                options.runtime(),
                &request.conversation_id,
                &request.turn,
                staged,
            )?;
            let input = pi::TurnInput {
                text: message.text,
                images: message.images,
                effort: options.effort().map(str::to_owned),
                permission_mode: options.permission_mode().map(str::to_owned),
            };
            let operation_id = NativeSession::new_claude_later_id()
                .map_err(|error| RuntimeError::context("排队输入身份", error))?;
            let mut head = self
                .session
                .send_queue
                .turns
                .front()
                .expect("queue head")
                .clone();
            head.delivery = QueueDelivery::Native {
                operation_id: operation_id.clone(),
                state: ClaudeLaterState::Pending,
            };
            if let Err(error) = self.persist_native_queue_head(head.clone()) {
                let head = &mut self.session.send_queue.turns[0];
                head.native_later_disabled = true;
                head.attachments = staged
                    .cloned()
                    .map(|files| QueuedAttachmentStage::Prepared(Ok(files)));
                return Err(error);
            }
            head.recovered = true;
            head.attachments = staged
                .cloned()
                .map(|files| QueuedAttachmentStage::Prepared(Ok(files)));
            self.session.send_queue.turns[0] = head;
            let ActiveState::Native(native) = &mut self.session.active_state else {
                unreachable!()
            };
            if let Err(error) = native.queue_claude_later_with_id(&input, &operation_id) {
                self.apply_native_later_fact(&operation_id, ClaudeLaterState::NotWritten)?;
                return Err(RuntimeError::context("排队输入未写出", error));
            }
            Ok(())
        })();
        if let Err(error) = result {
            tracing::warn!(target: "velune_application", event = "native_queue_submission_failed", %id, detail = %error);
        }
    }

    pub(in crate::local) fn take_native_later_facts(&mut self) {
        let Some(id) = self
            .session
            .send_queue
            .turns
            .front()
            .and_then(|turn| turn.delivery.native_id())
            .map(str::to_owned)
        else {
            return;
        };
        let ActiveState::Native(native) = &mut self.session.active_state else {
            return;
        };
        let mut facts = native.take_claude_later_facts();
        // Recovered ownership can be installed after the detached replay has already run.
        if !facts.iter().any(|fact| fact.message_id == id) {
            let state = native.claude_later_state(&id).or_else(|| {
                native
                    .snapshot()
                    .filter(|s| s.messages.iter().any(|m| m.id == id))
                    .map(|_| ClaudeLaterState::Started)
            });
            if let Some(state) = state {
                facts.push(velune_agent_runtime::native::ClaudeLaterFact {
                    message_id: id,
                    state,
                });
            }
        }
        for fact in facts {
            if let Err(error) = self.apply_native_later_fact(&fact.message_id, fact.state) {
                tracing::warn!(target: "velune_application", event = "native_queue_settle_failed", detail = %error);
                let _ = self.apply_native_later_fact(&fact.message_id, ClaudeLaterState::Unknown);
            }
        }
    }

    pub(super) fn withdraw_native_later(
        &mut self,
        id: &str,
        intent: QueueActionIntent,
    ) -> Result<(), RuntimeError> {
        let Some(head) = self.session.send_queue.turns.front() else {
            return Ok(());
        };
        let Some(operation) = head.delivery.native_id().map(str::to_owned) else {
            return Ok(());
        };
        if head.id != id
            && !matches!(
                intent,
                QueueActionIntent::Move(0) | QueueActionIntent::Steer
            )
        {
            return Ok(());
        }
        let unknown_review = matches!(
            intent,
            QueueActionIntent::RetryUnknown | QueueActionIntent::DiscardUnknown
        );
        let live_pending = matches!(&self.session.active_state, ActiveState::Native(native)
            if native.claude_later_state(&operation).is_some());
        if unknown_review && !live_pending {
            return Ok(());
        }
        self.require_input_access()?;
        self.take_native_later_facts();
        let queue_id = self
            .session
            .send_queue
            .turns
            .front()
            .filter(|head| head.delivery.native_id() == Some(operation.as_str()))
            .map(|head| head.id.clone())
            .ok_or_else(|| RuntimeError::invalid("Claude Code 已经开始执行此排队消息"))?;
        let ActiveState::Native(native) = &mut self.session.active_state else {
            return Err(RuntimeError::invalid("尚无法确认 Claude Code 已撤回消息"));
        };
        let paused = self.session.send_queue.paused.clone();
        let result = native.cancel_claude_later(&operation);
        self.take_native_later_facts();
        match self.session.send_queue.turns.front() {
            Some(head) if head.id == queue_id && head.delivery.native_id().is_none() => {
                self.session.send_queue.paused =
                    paused.filter(|pause| *pause != QueuePause::DeliveryUnknown);
                Ok(())
            }
            Some(head) if head.id == queue_id => {
                result.map_err(|error| RuntimeError::context("Claude Code 撤回结果不明", error))?;
                Err(RuntimeError::invalid(
                    "Claude Code 尚未确认撤回，请先核对发送结果",
                ))
            }
            _ => Err(RuntimeError::invalid("Claude Code 已经开始执行此排队消息")),
        }
    }

    pub(super) fn apply_native_later_fact(
        &mut self,
        id: &str,
        state: ClaudeLaterState,
    ) -> Result<(), RuntimeError> {
        let Some(head) = self.session.send_queue.turns.front() else {
            return Ok(());
        };
        if head.delivery.native_id() != Some(id) {
            return Ok(());
        }
        let queue_id = head.id.clone();
        let question = head.request.question_id.clone();
        let conversation_id = head.request.conversation_id.clone();
        match state {
            ClaudeLaterState::Pending | ClaudeLaterState::Unknown | ClaudeLaterState::Queued => {
                self.session.send_queue.turns[0].delivery = QueueDelivery::Native {
                    operation_id: id.to_owned(),
                    state,
                };
            }
            _ => {
                let consumed = matches!(
                    state,
                    ClaudeLaterState::Started | ClaudeLaterState::Completed
                );
                if consumed
                    && let Some(question) = question.as_deref()
                    && let Err(error) =
                        self.mark_async_question_resolved(&conversation_id, question)
                {
                    tracing::warn!(event = "async_question_marks_store_failed", %error);
                }
                self.persist_recovered_queue_edit(&queue_id, |turns, index| {
                    if consumed {
                        turns.remove(index);
                    } else {
                        turns[index].delivery = QueueDelivery::Ready;
                    }
                    Ok(())
                })?;
                let queue = &mut self.session.send_queue;
                if consumed {
                    queue.turns.pop_front();
                } else {
                    queue.turns[0].delivery = QueueDelivery::Ready;
                }
            }
        }
        if state == ClaudeLaterState::Cancelled
            && matches!(
                self.session.send_queue.paused,
                None | Some(QueuePause::DeliveryUnknown)
            )
        {
            self.session.send_queue.paused = Some(QueuePause::TurnStopped);
        } else if state != ClaudeLaterState::Unknown
            && self.session.send_queue.paused == Some(QueuePause::DeliveryUnknown)
        {
            self.session.send_queue.paused = None;
        }
        Ok(())
    }
}
