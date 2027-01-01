use super::*;

impl NativeSession {
    pub(in crate::native) fn codex_clear_failed_writes(&mut self) {
        self.codex.commands.failed_writes.clear();
    }

    pub fn take_codex_receipt(&mut self) -> Option<Retained<CodexOperationReceipt>> {
        self.codex_receipt_at(0)
    }

    pub(in crate::native) fn codex_take_receipt(
        &mut self,
        ticket: &CodexOperationTicket,
    ) -> Option<Retained<CodexOperationReceipt>> {
        let index = self
            .codex
            .commands
            .receipts
            .iter()
            .position(|receipt| receipt.ticket == *ticket)?;
        self.codex_receipt_at(index)
    }

    fn codex_receipt_at(&mut self, index: usize) -> Option<Retained<CodexOperationReceipt>> {
        let receipt = self.codex.commands.receipts.remove(index)?;
        let retention = self
            .codex
            .commands
            .retention
            .remove(&receipt.ticket.sequence)
            .unwrap_or_default();
        Some(Retained::from_parts(receipt, retention))
    }

    pub(in crate::native) fn codex_poll_commands(&mut self) -> Result<()> {
        self.codex_harvest_commands()?;
        self.rpc.check_failure()?;
        let groups: Vec<_> = self
            .codex
            .commands
            .pending
            .iter()
            .filter_map(|(sequence, op)| {
                matches!(op.kind, CommandOperationKind::Interrupts(_)).then_some(*sequence)
            })
            .collect();
        for sequence in groups {
            for _ in 0..REPLY_RESERVE {
                self.codex_harvest_commands()?;
                self.rpc.check_failure()?;
                let dispatch_deadline =
                    self.codex_dispatch_deadline(std::time::Instant::now() + rpc::CONTROL_TIMEOUT);
                let Some(op) = self.codex.commands.pending.get_mut(&sequence) else {
                    break;
                };
                let CommandOperationKind::Interrupts(group) = &mut op.kind else {
                    unreachable!("captured interrupt group")
                };
                let Some(target) = group.waiting.front() else {
                    break;
                };
                if !self
                    .codex
                    .activity
                    .threads
                    .get(&target.thread)
                    .is_some_and(|entry| entry.can_interrupt(&target.turn))
                {
                    let target = group.waiting.pop_front().expect("front target");
                    group
                        .settled
                        .push(target.receipt(None, CodexInterruptDelivery::NotDispatched));
                    continue;
                }
                let request = match self.rpc.enqueue_request_with_class(
                    "turn/interrupt",
                    &json!({"threadId":target.thread,"turnId":target.turn}),
                    crate::transport::WriteClass::ProtocolReplyCancel,
                    op.deadline.min(dispatch_deadline),
                ) {
                    Ok(id) => id,
                    Err(error) if error.code() == "queue_full" => break,
                    Err(error) => return Err(error),
                };
                let target = group.waiting.pop_front().expect("front target");
                group.pending.insert(request, target);
            }
        }
        self.codex_harvest_commands()
    }

    pub(in crate::native) fn codex_harvest_commands(&mut self) -> Result<()> {
        use crate::transport::WriteOutcome;
        let mut facts = Vec::new();
        let mut failure = None;
        for (sequence, op) in &self.codex.commands.pending {
            if let CommandOperationKind::Reply { write, .. } = &op.kind {
                let Some(outcome) = write.try_outcome() else {
                    continue;
                };
                let (fact, delivery) = match outcome {
                    WriteOutcome::Written(c) if c.met_deadline() => {
                        (crate::WriteFact::Written(c), CodexDelivery::Written)
                    }
                    WriteOutcome::Written(c) => {
                        failure = Some(Error::with_code(
                            "Codex physically Written after deadline",
                            "timeout",
                        ));
                        (
                            crate::WriteFact::Written(c),
                            CodexDelivery::Indeterminate {
                                detail: "Reply physically Written late; cleanup required".into(),
                            },
                        )
                    }
                    WriteOutcome::NotWritten(error) => {
                        failure = Some(Error::with_code(
                            "Codex reply known not written",
                            "transport",
                        ));
                        (
                            crate::WriteFact::NotWritten,
                            CodexDelivery::Indeterminate {
                                detail: format!("Known not written: {error}"),
                            },
                        )
                    }
                    WriteOutcome::Indeterminate(error) => {
                        failure = Some(Error::with_code(
                            "Codex physical write indeterminate",
                            "transport",
                        ));
                        (
                            crate::WriteFact::Indeterminate,
                            CodexDelivery::Indeterminate {
                                detail: error.to_string(),
                            },
                        )
                    }
                    WriteOutcome::ObservationTimeout { .. } => {
                        failure = Some(Error::with_code(
                            "Codex reply not yet observed; receipt retained",
                            "timeout",
                        ));
                        continue;
                    }
                };
                facts.push((*sequence, fact, delivery));
            }
        }
        for (sequence, fact, delivery) in facts {
            let id = match &self.codex.commands.pending[&sequence].kind {
                CommandOperationKind::Reply { interaction_id, .. } => interaction_id.clone(),
                _ => unreachable!(),
            };
            let timely = matches!(delivery, CodexDelivery::Written);
            self.codex.commands.finish(sequence, delivery);
            self.codex
                .commands
                .receipts
                .back_mut()
                .unwrap()
                .physical_write = Some(fact);
            if timely {
                self.interactions.remove(&id);
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.pending_interactions.retain(|i| i.id != id);
                    snapshot.revision += 1;
                }
            }
        }
        let mut late = Vec::new();
        for (sequence, (_, write)) in &self.codex.commands.failed_writes {
            let fact = match write.try_outcome() {
                Some(WriteOutcome::Written(c)) => Some(crate::WriteFact::Written(c)),
                Some(WriteOutcome::NotWritten(_)) => Some(crate::WriteFact::NotWritten),
                Some(WriteOutcome::Indeterminate(_)) => Some(crate::WriteFact::Indeterminate),
                _ => None,
            };
            if let Some(fact) = fact {
                late.push((*sequence, fact));
            }
        }
        for (sequence, fact) in late {
            let (ticket, _) = self.codex.commands.failed_writes.remove(&sequence).unwrap();
            let (ticket, retention) = ticket.into_parts();
            self.codex.commands.retain(sequence, retention);
            if let Some(receipt) = self
                .codex
                .commands
                .receipts
                .iter_mut()
                .find(|r| r.ticket == ticket)
            {
                receipt.physical_write = Some(fact);
            } else {
                self.codex
                    .commands
                    .receipts
                    .push_back(CodexOperationReceipt {
                        ticket,
                        delivery: CodexDelivery::Indeterminate {
                            detail: "Physical reply settled after failure; not replayed".into(),
                        },
                        physical_write: Some(fact),
                    });
            }
        }
        if self
            .codex
            .commands
            .pending
            .values()
            .any(|op| std::time::Instant::now() >= op.deadline)
        {
            failure.get_or_insert_with(|| {
                Error::with_code("Codex operation response deadline; not replayed", "timeout")
            });
        }
        if let Some(error) = failure {
            return Err(error);
        }
        self.codex_finish_interrupt_groups();
        Ok(())
    }

    fn codex_finish_interrupt_groups(&mut self) {
        let finished: Vec<_> = self.codex.commands.pending.iter().filter_map(|(sequence, op)|
            matches!(&op.kind, CommandOperationKind::Interrupts(group) if group.pending.is_empty() && group.waiting.is_empty()).then_some(*sequence)).collect();
        for sequence in finished {
            let op = self
                .codex
                .commands
                .pending
                .remove(&sequence)
                .expect("finished group");
            self.codex.commands.late_retention.remove(&sequence);
            let CommandOperationKind::Interrupts(group) = op.kind else {
                unreachable!()
            };
            self.codex
                .commands
                .receipts
                .push_back(CodexOperationReceipt {
                    ticket: op.ticket,
                    delivery: group.delivery(""),
                    physical_write: None,
                });
        }
    }

    pub(in crate::native::codex) fn codex_command_record(
        &mut self,
        record: &Value,
    ) -> Result<bool> {
        if record.get("method").is_none() {
            if let Some(id) = record["id"].as_u64() {
                for (sequence, op) in self.codex.commands.pending.iter_mut() {
                    if let CommandOperationKind::Interrupts(group) = &mut op.kind
                        && group.pending.contains_key(&id)
                    {
                        let delivery = if let Some(error) = record.get("error") {
                            CodexInterruptDelivery::Rejected {
                                error: error.clone(),
                            }
                        } else if record.get("result").is_some() {
                            CodexInterruptDelivery::Accepted
                        } else {
                            return Err(Error::with_code(
                                "Codex interrupt response missing result",
                                "transport",
                            ));
                        };
                        let target = group
                            .pending
                            .remove(&id)
                            .expect("correlated child interrupt");
                        if matches!(delivery, CodexInterruptDelivery::Accepted)
                            && let Some(entry) = self.codex.activity.threads.get_mut(&target.thread)
                            && entry.turn() == Some(&target.turn)
                        {
                            entry.state = BackgroundState::Stopping;
                        }
                        group.settled.push(target.receipt(Some(id), delivery));
                        let piece = self.data.branch();
                        let old = self
                            .codex
                            .commands
                            .retention
                            .remove(sequence)
                            .unwrap_or_default();
                        self.codex
                            .commands
                            .retention
                            .insert(*sequence, old.merge(piece));
                        self.codex_finish_interrupt_groups();
                        return Ok(true);
                    }
                }
            }
            let sequence = self
                .codex
                .commands
                .pending
                .iter()
                .find_map(|(sequence, op)| {
                    (!matches!(
                        op.kind,
                        CommandOperationKind::Reply { .. } | CommandOperationKind::Interrupts(_)
                    ) && op.ticket.generation == self.codex.commands.generation
                        && op.ticket.request_id == record["id"])
                        .then_some(*sequence)
                });
            let Some(sequence) = sequence else {
                return Ok(false);
            };
            self.codex.commands.retain(sequence, self.data.branch());
            if let Some(error) = record.get("error") {
                let contradictory = matches!(
                    &self.codex.commands.pending[&sequence].kind,
                    CommandOperationKind::Send {
                        started: Some(_),
                        ..
                    }
                ) || (matches!(
                    self.codex.commands.pending[&sequence].kind,
                    CommandOperationKind::Send { .. }
                ) && self.codex.commands.early.iter().next().is_some());
                if contradictory {
                    return Err(Error::with_code(
                        "Codex rejected a turn after emitting its facts",
                        "transport",
                    ));
                }
                let sending = matches!(
                    self.codex.commands.pending[&sequence].kind,
                    CommandOperationKind::Send { .. }
                );
                self.codex.commands.finish(
                    sequence,
                    CodexDelivery::Rejected {
                        error: error.clone(),
                    },
                );
                if sending {
                    self.codex.commands.early = Default::default();
                }
                return Ok(true);
            }
            let result = record
                .get("result")
                .ok_or_else(|| Error::with_code("Codex response missing result", "transport"))?;
            let mut op = self
                .codex
                .commands
                .pending
                .remove(&sequence)
                .expect("correlated command");
            let outcome = (|| -> Result<(Option<String>, Option<String>)> {
                if std::time::Instant::now() >= op.deadline {
                    return Err(Error::with_code(
                        "Codex terminal crossed absolute deadline before install",
                        "timeout",
                    ));
                }
                match &mut op.kind {
                    CommandOperationKind::Send {
                        started,
                        ended,
                        resuming,
                        ..
                    } => {
                        let turn = result["turn"]["id"].as_str().ok_or_else(|| {
                            Error::with_code("Codex send missing turn identity", "transport")
                        })?;
                        if started.as_deref().is_some_and(|id| id != turn) {
                            return Err(Error::with_code(
                                "Codex ack and early turn identity disagree",
                                "transport",
                            ));
                        }
                        if started.is_none() && !*ended {
                            self.codex_begin_command_turn(turn, *resuming);
                        }
                        Ok((self.native_id.clone(), Some(turn.into())))
                    }
                    CommandOperationKind::Compact => {
                        Ok((self.native_id.clone(), self.turn_id.clone()))
                    }
                    CommandOperationKind::Cancel { turn } => {
                        if self.turn_id.as_deref() == Some(turn) && self.turn_running() {
                            self.codex_mark_stopping();
                        }
                        Ok((self.native_id.clone(), Some(turn.clone())))
                    }
                    CommandOperationKind::Steer { turn } => {
                        Ok((self.native_id.clone(), Some(turn.clone())))
                    }
                    CommandOperationKind::Reply { .. } | CommandOperationKind::Interrupts(_) => {
                        unreachable!("not a single request operation")
                    }
                }
            })();
            self.codex.commands.pending.insert(sequence, op);
            let (thread_id, turn_id) = outcome?;
            let title = match &self.codex.commands.pending[&sequence].kind {
                CommandOperationKind::Send { title, .. } => Some(title.clone()),
                _ => None,
            };
            self.codex
                .commands
                .finish(sequence, CodexDelivery::Accepted { thread_id, turn_id });
            for early in self.codex.commands.early.drain_batch(256) {
                self.codex_receive_record(early)?;
            }
            if let Some(text) = title {
                self.codex_start_title(&crate::TurnInput {
                    text,
                    effort: None,
                    permission_mode: None,
                    images: vec![],
                });
            }
            return Ok(true);
        }
        if record["params"]["threadId"].as_str() != self.native_id.as_deref() {
            return Ok(false);
        }
        let Some(sequence) = self.codex.commands.pending.iter().find_map(|(seq, op)| {
            matches!(op.kind, CommandOperationKind::Send { .. }).then_some(*seq)
        }) else {
            return Ok(false);
        };
        let method = record["method"].as_str().unwrap_or_default();
        if record.get("id").is_some() {
            return Ok(false);
        }
        let turn = record["params"]["turnId"]
            .as_str()
            .or_else(|| record["params"]["turn"]["id"].as_str());
        let CommandOperationKind::Send {
            started,
            ended,
            resuming,
            ..
        } = &mut self
            .codex
            .commands
            .pending
            .get_mut(&sequence)
            .expect("pending send")
            .kind
        else {
            unreachable!()
        };
        if method == "turn/started" && started.is_none() {
            let turn = turn.ok_or_else(|| {
                Error::with_code("Codex turn/started missing identity", "transport")
            })?;
            let piece = self.data.branch();
            let old = self
                .codex
                .commands
                .retention
                .remove(&sequence)
                .unwrap_or_default();
            self.codex
                .commands
                .retention
                .insert(sequence, old.merge(piece));
            *started = Some(turn.into());
            let resuming = *resuming;
            self.codex_begin_command_turn(turn, resuming);
            for early in self.codex.commands.early.drain_batch(256) {
                self.codex_receive_record(early)?;
            }
        } else if let Some(turn) = turn {
            if let Some(started) = started {
                if *ended || (started != turn && method != "turn/started") {
                    return Ok(true);
                }
                if method == "turn/completed" {
                    *ended = true;
                }
            } else {
                self.codex
                    .commands
                    .early
                    .push(Retained::from_parts(record.clone(), self.data.branch()))
                    .map_err(|error| {
                        Error::with_code(
                            format!("Codex early event capacity: {error}"),
                            "transport",
                        )
                    })?;
                return Ok(true);
            }
        }
        Ok(false)
    }
}
