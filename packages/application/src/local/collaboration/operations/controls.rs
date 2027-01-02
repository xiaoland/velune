use super::*;

impl CoreRuntime {
    pub(super) fn mcp_answer(
        &mut self,
        caller: &McpCaller,
        device: &str,
        mut answer: api::Answer,
    ) -> Result {
        let Object::Interaction {
            conversation,
            turn,
            interaction,
        } = target_on(device, &answer.interaction_ref)?
        else {
            return Err(invalid("答复需要 interaction_ref"));
        };
        caller.authorize(&conversation, Action::Send)?;
        let record = self.checked_turn(&conversation, &turn)?;
        if record.principal != caller.principal {
            return Err(unauthorized());
        }
        answer.interaction_ref = reference(
            device,
            Object::Interaction {
                conversation: conversation.clone(),
                turn: turn.clone(),
                interaction: interaction.clone(),
            },
        );
        let key = answer
            .idempotency_key
            .take()
            .map(|key| ledger::key("key", &key))
            .transpose()?;
        let fingerprint = digest(&Request::Answer(answer.clone()))?;
        let digest = digest(&answer.answers)?;
        let previous = self.ledger().answer(&turn, &interaction)?;
        if previous.as_ref().is_some_and(|(prior, _)| prior != &digest) {
            return Err(Error::new(Code::AlreadyAnswered, "此交互已有不同答案"));
        }
        if let Some(key) = key {
            let prior = self.collaboration.ledger.as_mut().expect("opened").admit(
                &caller.principal,
                &[key],
                &fingerprint,
                None,
            )?;
            if let Admission::Prior(result) = prior
                && result
                    .as_ref()
                    .is_err_and(|error| error.code != Code::OutcomeUnknown)
            {
                return result;
            }
        }
        let receipt = |state: &str| {
            json!({
                "state": state, "interaction_ref": answer.interaction_ref, "turn_ref": turn_ref(device, &conversation, &turn),
            })
        };
        if let Some((_, state)) = previous {
            return if state == "outcome_unknown" {
                Err(ledger::unknown())
            } else {
                Ok(receipt(&state))
            };
        }
        let session = self.active_mcp_session(&conversation, &turn, &record)?;
        let item = pending(session, &interaction).ok_or_else(|| closed("interaction_expired"))?;
        let questions = delegated_questions(session, item).ok_or_else(unauthorized)?;
        let answers = validate_answers(questions, &answer.answers)?;
        let runtime = session
            .projected()
            .expect("active")
            .context_runtime_id
            .clone();
        if !self.focus_existing(&conversation) {
            return Err(closed("session_closed"));
        }
        self.ledger().claim_answer(&turn, &interaction, &digest)?;
        let (result, ticket) = self.dispatch_internal_execution(
            execution_workers::ExecutionCommandKind::Reply,
            |core| {
                core.reply_runtime_interaction(
                    &runtime,
                    &interaction,
                    RuntimeInteractionReply::Answers { answers },
                )
            },
        );
        if let Some(ticket) = ticket {
            let response = receipt("answering");
            self.collaboration
                .controls
                .insert(ticket, Control::Answer { turn, interaction });
            return Ok(response);
        }
        let error = result.err().map(failure);
        let state = match &error {
            None => Some("answered"),
            Some(error) if error.code == Code::OutcomeUnknown => Some("outcome_unknown"),
            Some(_) => None,
        };
        self.ledger()
            .settle_answer(&turn, &interaction, state)
            .map_err(|_| ledger::unknown())?;
        error.map_or_else(|| Ok(receipt("answered")), Err)
    }

    pub(super) fn mcp_stop(&mut self, caller: &McpCaller, device: &str, stop: api::Stop) -> Result {
        let (conversation, turn) = match target_on(device, &stop.reference)? {
            Object::BackgroundTask(id) => return self.mcp_stop_background(caller, device, &id),
            Object::Turn { conversation, turn } => (conversation, turn),
            _ => return Err(unsupported()),
        };
        caller.authorize(&conversation, Action::Stop)?;
        let record = self.checked_turn(&conversation, &turn)?;
        let reply = |state: &str| json!({"turn_ref": turn_ref(device, &conversation, &turn), "state": state});
        if record.state == "failed"
            && !caller.is_remote()
            && self.ledger().end_resume(&turn, None)?
        {
            self.resume_changed();
            return Ok(
                json!({"turn_ref":stop.reference,"state":"failed","auto_resume":{"status":"cancelled"}}),
            );
        }
        if record.state == "queued" && !caller.is_remote() {
            if !self.focus_existing(&conversation)
                || self.session.send_queue.mcp_position(&turn).is_none()
            {
                return Err(closed("queue_item_removed"));
            }
            self.send_queue(
                &conversation,
                crate::SendQueueOperation::Remove {
                    id: turn.clone(),
                    expected_revision: None,
                },
            )
            .map_err(failure)?;
            return Ok(reply("cancelled"));
        }
        if record.state != "accepted" {
            return Ok(reply(&record.state));
        }
        let session = self.active_mcp_session(&conversation, &turn, &record)?;
        if !matches!(&session.active_state, ActiveState::Native(native)
            if native.supports_exact_turn_interrupt())
        {
            return Err(Error::new(
                Code::Unsupported,
                "此轮次没有可用的精确停止能力",
            ));
        }
        if !self.focus_existing(&conversation) {
            return Err(closed("session_closed"));
        }
        let (result, ticket) = self
            .dispatch_internal_execution(execution_workers::ExecutionCommandKind::Cancel, |core| {
                core.start_mcp_turn_interrupt()
            });
        let started = result.map_err(failure)?;
        if !started {
            return Err(Error::new(
                Code::Unsupported,
                "此轮次没有可用的精确停止能力",
            ));
        }
        let ticket = ticket.ok_or_else(ledger::unknown)?;
        self.collaboration
            .controls
            .insert(ticket, Control::Stop { turn: turn.clone() });
        self.ledger()
            .turn_state(&turn, "stop_requested", &[])
            .map_err(|_| ledger::unknown())?;
        Ok(reply("stop_requested"))
    }

    pub(in crate::local) fn finish_mcp_controls(&mut self) {
        self.harvest_edited_fork_results();
        let mut waiting = Vec::new();
        let mut completed_reads = Vec::new();
        for read in std::mem::take(&mut self.collaboration.submission_reads) {
            if let Some(loaded) = read.worker.take() {
                completed_reads.push((read, loaded));
            } else {
                waiting.push(read);
            }
        }
        self.collaboration.submission_reads = waiting;
        for (
            McpSubmissionRead {
                caller,
                reply,
                device,
                submit,
                keys,
                interrupted,
                ..
            },
            loaded,
        ) in completed_reads
        {
            let home = self.session.key;
            let loaded = loaded.map_err(|_| {
                if let Some(loaded) = interrupted {
                    let _ = self.finish_observed_catalog(loaded);
                }
                Error::new(Code::Unavailable, "派工准备已中断")
            });
            let result = match loaded.and_then(|input| match input {
                SubmissionData::History(history) => {
                    self.focus_conversation(history.id());
                    self.finish_submission_history(*history).map_err(failure)?;
                    Ok(None)
                }
                SubmissionData::Models(loaded) => {
                    let (models, _retention) = self
                        .finish_runtime_catalog(*loaded)
                        .map_err(failure)?
                        .into_parts();
                    let Object::Runtime(id) = target_on(&device, submit.target.reference())? else {
                        unreachable!("authorized runtime")
                    };
                    let named = submit
                        .options
                        .as_ref()
                        .and_then(|o| o.model.as_deref())
                        .expect("explicit model");
                    self.match_mcp_model(&id, named, &models).map(Some)
                }
            }) {
                Ok(model) => self.dispatch_mcp_turn(&caller, &device, submit, keys, model),
                Err(error) => SubmissionDispatch::Settled(self.settle_mcp_receipt(
                    &caller.principal,
                    &keys,
                    Err(error),
                )),
            };
            self.focus_key(home);
            self.finish_mcp_dispatch(caller, reply, Ok(result));
        }
        let completed: Vec<_> = self
            .collaboration
            .controls
            .keys()
            .copied()
            .filter(|ticket| self.execution_results.contains_key(ticket))
            .collect();
        for ticket in completed {
            // A continuation may have reconnected successfully but failed to
            // deliver the input. Apply that receipt to every MCP operation.
            let result = self
                .execution_results
                .remove(&ticket)
                .expect("completed")
                .and_then(|success| match success.submission_failure() {
                    Some(error) => Err(error),
                    None => Ok(success),
                });
            let control = self
                .collaboration
                .controls
                .remove(&ticket)
                .expect("tracked");
            match control {
                Control::Resume(submission) => {
                    let home = self.session.key;
                    self.focus_existing(&submission.conversation);
                    let _ = self.settle_mcp_submission(&submission, result.map(|_| ()));
                    self.focus_key(home);
                }
                Control::Steer {
                    turn_ref,
                    principal,
                    keys,
                    reply,
                } => {
                    let outcome = follow_up::steer_receipt(&turn_ref, result.map(|_| ()));
                    let _ = reply.send(self.settle_mcp_receipt(&principal, &keys, outcome));
                }
                Control::Submit {
                    submission,
                    principal,
                    keys,
                    reply,
                } => {
                    let home = self.session.key;
                    self.focus_existing(&submission.conversation);
                    let mut result = self.settle_mcp_submission(&submission, result.map(|_| ()));
                    self.focus_key(home);
                    if submission.created {
                        result = result.map_err(|error| {
                            ledger::partial(
                                submission.accepted["conversation_ref"]
                                    .as_str()
                                    .expect("conversation reference")
                                    .to_owned(),
                                error,
                            )
                        });
                    }
                    let _ = reply.send(self.settle_mcp_receipt(&principal, &keys, result));
                }
                Control::Edit {
                    receipt,
                    target,
                    reply,
                } => {
                    let outcome = result.map_err(failure).and_then(|success| match success {
                        execution_workers::ExecutionSuccess::EditedFork {
                            conversation_id, ..
                        } => Ok(conversation_id),
                        _ => target.ok_or_else(missing),
                    });
                    let _ = reply.send(self.finish_mcp_edit_receipt(receipt, outcome));
                }
                Control::Answer { turn, interaction } => {
                    let state = match result {
                        Ok(_) => Some("answered"),
                        Err(error) if error.delivery_accepted() => Some("answered"),
                        Err(error) => (failure(error).code == Code::OutcomeUnknown)
                            .then_some("outcome_unknown"),
                    };
                    let _ = self.ledger().settle_answer(&turn, &interaction, state);
                }
                Control::Stop { turn } if result.is_err() => {
                    if self
                        .ledger()
                        .turn(&turn)
                        .is_ok_and(|record| record.state == "stop_requested")
                    {
                        let state = if result
                            .err()
                            .map(failure)
                            .is_some_and(|error| error.code == Code::OutcomeUnknown)
                        {
                            "outcome_unknown"
                        } else {
                            "accepted"
                        };
                        let _ = self.ledger().turn_state(&turn, state, &[]);
                    }
                }
                Control::Stop { .. } => {}
            }
        }
    }
}
