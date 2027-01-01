use super::*;

impl Client {
    pub(crate) fn enqueue_pi_with_dependency(
        &mut self,
        operation: PiOperation,
        run_deadline: Option<Instant>,
        dependency: Option<PiTicket>,
    ) -> Result<PiTicket> {
        self.enable_port()?;
        let reserved = operation.reserved();
        let cancellation = matches!(operation, PiOperation::ClearQueue | PiOperation::Abort);
        let turn_result = operation.turn_result();
        let deadline_is_local = operation.deadline_is_local();
        let port = self.port.as_mut().unwrap();
        port.settle();
        if let Some(error) = &port.failed {
            return Err(Error::Transport(error.clone()));
        }
        if let Some(predecessor) = dependency
            && (predecessor.generation != port.generation
                || predecessor.session_generation != port.session_generation
                || !port
                    .operations
                    .get(&predecessor.sequence)
                    .is_some_and(|operation| !operation.failed && !operation.outcome_seen))
        {
            return Err(Error::Transport(
                "Pi predecessor is not pending on this generation".into(),
            ));
        }
        let used = port.operations.len() + port.evidence.len();
        if used
            >= if cancellation {
                OPERATIONS
            } else if reserved {
                OPERATIONS - 2
            } else {
                OPERATIONS - RESERVED
            }
        {
            return Err(Error::Transport(
                "Pi operation/evidence capacity full".into(),
            ));
        }
        if matches!(operation, PiOperation::Compact) && port.transition.is_some() {
            return Err(Error::ScopeTransitionBusy);
        }
        let sequence = port.next;
        let next = sequence
            .checked_add(1)
            .ok_or_else(|| Error::Transport("Pi sequence exhausted".into()))?;
        let ticket = PiTicket {
            generation: port.generation,
            session_generation: port.session_generation,
            sequence,
        };
        let method = operation.command_type()?;
        let id = if let PiOperation::DialogReply(response) = &operation {
            std::borrow::Cow::Borrowed(response["id"].as_str().unwrap())
        } else {
            std::borrow::Cow::Owned(ticket.command_id())
        };
        let budget = if cancellation {
            PAYLOAD_BYTES + REPLY_BYTES
        } else if reserved {
            PAYLOAD_BYTES + REPLY_BYTES - 64 * 1024
        } else {
            PAYLOAD_BYTES
        };
        let available = budget
            .checked_sub(port.bytes)
            .ok_or_else(|| Error::Transport("Pi encoded payload capacity full".into()))?;
        let allocation_limit = available.min(if reserved {
            1024 * 1024
        } else {
            crate::transport::writer_policy_limit()
        });
        let bytes = encoding::encode(&operation, &id, allocation_limit)?;
        let size = bytes.capacity();
        let changes_scope = operation.changes_scope();
        let expected_model = match &operation {
            PiOperation::SetModel {
                provider: Some(provider),
                model_id,
            } => Some((provider.clone(), model_id.clone())),
            _ => None,
        };
        let id = if matches!(operation, PiOperation::DialogReply(_)) {
            drop(id);
            let PiOperation::DialogReply(mut response) = operation else {
                unreachable!()
            };
            let Value::String(id) = response.as_object_mut().unwrap().remove("id").unwrap() else {
                unreachable!()
            };
            id
        } else {
            id.into_owned()
        };
        let now = Instant::now();
        let write_deadline = run_deadline.map_or(now + RESPONSE_TIMEOUT, |deadline| {
            deadline.min(now + RESPONSE_TIMEOUT)
        });
        let response_deadline = if turn_result {
            run_deadline
        } else {
            Some(write_deadline)
        };
        port.next = next;
        if changes_scope && port.transition.is_none() {
            port.transition = Some(ticket);
        }
        port.bytes += size;
        port.operations.insert(
            sequence,
            Operation {
                ticket,
                id,
                command: method.to_owned(),
                bytes: Some(bytes),
                size,
                write: None,
                written: false,
                one_way: method == "extension_ui_response",
                reserved,
                turn_result,
                deadline_is_local,
                write_deadline,
                response_deadline,
                failed: false,
                dependency,
                expected_model,
                changes_scope,
                outcome_seen: false,
                physical_write: None,
            },
        );
        self.readiness.notify();
        Ok(ticket)
    }

    pub(crate) fn pi_has_unconfirmed_settings(&self) -> bool {
        self.port.as_ref().is_some_and(|port| {
            port.operations.values().any(|operation| {
                operation.is_send_setting() && operation.failed && !operation.outcome_seen
            })
        })
    }

    pub fn pi_session_generation(&self) -> Option<u64> {
        self.port.as_ref().map(|port| port.session_generation)
    }

    pub(crate) fn pi_owns_ticket(&self, ticket: PiTicket) -> bool {
        self.port.as_ref().is_some_and(|port| {
            ticket.generation == port.generation
                && ticket.session_generation == port.session_generation
        })
    }

    pub fn advance_pi_session_generation(&mut self) -> Result<u64> {
        let port = self.port.as_mut().ok_or(Error::NotStarted)?;
        let Some(next) = port.session_generation.checked_add(1) else {
            port.fail("Pi session generation exhausted".into());
            return Err(Error::Transport("Pi session generation exhausted".into()));
        };
        let queued = port
            .operations
            .iter()
            .filter_map(|(sequence, operation)| operation.bytes.is_some().then_some(*sequence))
            .collect::<Vec<_>>();
        for sequence in queued {
            port.evidence(sequence, PiReceiptPhase::NotSent);
            port.remove(sequence);
        }
        port.session_generation = next;
        port.transition = None;
        Ok(next)
    }

    pub fn release_pi_transition(&mut self, ticket: PiTicket) {
        if let Some(port) = &mut self.port
            && port.transition == Some(ticket)
        {
            port.transition = port
                .operations
                .values()
                .filter(|operation| operation.changes_scope && operation.ticket != ticket)
                .map(|operation| operation.ticket)
                .next();
        }
    }

    pub fn abandon_queued_pi(&mut self, ticket: PiTicket) -> bool {
        let Some(port) = &mut self.port else {
            return false;
        };
        if ticket.generation != port.generation
            || ticket.session_generation != port.session_generation
        {
            return false;
        }
        if !port
            .operations
            .get(&ticket.sequence)
            .is_some_and(|op| op.bytes.is_some() && !op.failed)
        {
            return false;
        }
        port.fail_operation(ticket.sequence, "Pi 尚未发送".into());
        if port.transition == Some(ticket) {
            port.transition = port
                .operations
                .values()
                .find(|operation| operation.changes_scope)
                .map(|operation| operation.ticket);
        }
        true
    }

    pub fn pi_cleanup_required(&self) -> bool {
        self.terminal_error.is_some()
            || self.port.as_ref().is_some_and(|port| port.failed.is_some())
    }
}
