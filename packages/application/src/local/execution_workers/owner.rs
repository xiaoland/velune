use super::*;

impl CoreRuntime {
    pub(in crate::local) fn execution_control_ticket(
        &self,
        kind: ExecutionCommandKind,
    ) -> Result<Option<ExecutionTicket>, RuntimeError> {
        let Some(command) = self.execution_command.as_ref().filter(|command| {
            command.dispatching
                && command.kind == kind
                && (!kind.is_submission() || command.session == Some(self.session.key))
        }) else {
            return Ok(None);
        };
        if command.started.is_some() {
            return Err(RuntimeError::busy());
        }
        Ok(Some(command.continuation.unwrap_or(ExecutionTicket {
            command: command.id,
            session: self.session.key,
        })))
    }

    pub(in crate::local) fn native_submission_ticket(
        &self,
        kind: ExecutionCommandKind,
    ) -> Result<Option<ExecutionTicket>, RuntimeError> {
        use ExecutionCommandKind::*;
        let Some(command) = &self.execution_command else {
            return Ok(None);
        };
        if command.session != Some(self.session.key) {
            return Ok(None);
        }
        match (kind, command.kind) {
            (Send | QueueAdd, Reply) | (Steer, Send | Reply) => {
                self.execution_control_ticket(command.kind)
            }
            _ => self.execution_control_ticket(kind),
        }
    }

    pub(in crate::local) fn started_execution_ticket(&self) -> Option<ExecutionTicket> {
        self.execution_command.as_ref()?.started
    }

    pub(in crate::local) fn mark_execution_started(&mut self, ticket: ExecutionTicket) {
        self.execution_command
            .as_mut()
            .expect("command scope retained")
            .started = Some(ticket);
    }

    pub(in crate::local) fn settle_retiring_submissions(&mut self) {
        match &mut self.session.active_state {
            ActiveState::Native(native) => native.withdraw_unwritten_input(),
            ActiveState::Acp(acp) => acp.withdraw_unwritten_input(),
            _ => {}
        }
        self.harvest_native_controls(true);
        self.advance_native_submissions(true);
        self.advance_claude_submission(true);
        self.advance_rpc_submission(true);
        self.advance_cohub_submissions(true);
        self.advance_acp_config_write(true);
        self.advance_pi_submission(true);
        self.advance_scheduled_submission();
        self.advance_queued_submission();
    }

    pub(in crate::local) fn start_native_cleanup_worker(&mut self) -> Result<(), RuntimeError> {
        self.settle_retiring_submissions();
        if matches!(self.session.active_state, ActiveState::Pi(_))
            && (self.session.pi_edit.is_some() || self.session.pi_control.is_some())
        {
            return Err(RuntimeError::busy());
        }
        let ticket = ExecutionTicket {
            command: 0,
            session: self.session.key,
        };
        let preserve_detached = self.session.saved_detached_turn.is_some();
        let state = std::mem::take(&mut self.session.active_state);
        match self.execution_workers.submit(
            state,
            None::<ExecutionTarget>,
            ticket,
            None,
            "native_cleanup",
            move |state| {
                if let ActiveState::Pi(pi) = state {
                    pi.poll();
                }
                let snapshot = match state.live().map(LiveConversation::owned_snapshot).transpose() {
                    Ok(snapshot) => snapshot.flatten(),
                    Err(error) => {
                        tracing::warn!(target: "velune_application", event = "execution_cleanup_snapshot_credit_refused", detail = %error);
                        None
                    }
                };
                let mode = if preserve_detached && state.live().and_then(LiveConversation::detached_handle).is_some() {
                    reaping::CloseMode::Detach
                } else {
                    reaping::CloseMode::Stop
                };
                let reaped = reaping::close_execution(std::mem::take(state), None, mode, Vec::new());
                *state = snapshot
                    .map(|snapshot| ActiveState::History(Box::new(snapshot.into())))
                    .unwrap_or_default();
                OperationOutcome {
                    cleanup: true,
                    reaped: Some(reaped),
                    ..Ok(()).into()
                }
            },
        ) {
            Ok(pending) => {
                self.session.active_state = ActiveState::Pending(Box::new(pending));
                Ok(())
            }
            Err((state, error)) => {
                self.session.active_state = state;
                Err(error)
            }
        }
    }

    pub(in crate::local) fn dispatches_native_creation(&self) -> bool {
        self.execution_command.as_ref().is_some_and(|command| {
            command.dispatching && command.kind == ExecutionCommandKind::Create
        })
    }

    pub(in crate::local) fn bind_native_edit_input(&mut self) {
        let confirms_input = match &self.session.active_state {
            ActiveState::Native(native) => {
                native.supports_command_port() || native.supports_claude_composed_acceptance()
            }
            ActiveState::Acp(_) | ActiveState::Cohub(_) => true,
            _ => false,
        };
        if confirms_input
            && let Some(command) = &mut self.execution_command
            && command.kind == ExecutionCommandKind::Edit
        {
            command.kind = ExecutionCommandKind::Send;
            command.session = Some(self.session.key);
        }
    }

    pub(in crate::local) fn submission_scope(&self, kind: ExecutionCommandKind) -> bool {
        self.execution_command.as_ref().is_some_and(|command| {
            command.dispatching
                && command.kind == kind
                && command.started.is_none()
                && command.session == Some(self.session.key)
        })
    }

    pub(crate) fn begin_execution_command(
        &mut self,
        kind: ExecutionCommandKind,
    ) -> Result<(), RuntimeError> {
        if self.execution_command.is_some() {
            return Err(RuntimeError::busy());
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |id| id.checked_add(1),
            )
            .map_err(|_| RuntimeError::invalid("运行时操作序列已耗尽；操作尚未开始"))?;
        self.execution_command = Some(ExecutionCommand {
            id,
            dispatching: false,
            kind,
            operation_id: (kind == ExecutionCommandKind::Send)
                .then(submission_id)
                .transpose()?,
            session: None,
            started: None,
            continuation: None,
        });
        Ok(())
    }

    pub(crate) fn serve_live_control<T>(
        &mut self,
        focus: Focus,
        run: impl FnOnce(&mut Self) -> Result<T, RuntimeError>,
    ) -> Result<T, RuntimeError> {
        self.prepare(focus, Login::Blocks)?;
        if let Some(command) = &mut self.execution_command {
            command.dispatching = true;
            command.session = Some(self.session.key);
        }
        let result = run(self);
        if let Some(command) = &mut self.execution_command {
            command.dispatching = false;
        }
        self.trim_sessions();
        result
    }

    pub(in crate::local) fn dispatch_internal_execution<T>(
        &mut self,
        kind: ExecutionCommandKind,
        run: impl FnOnce(&mut Self) -> Result<T, RuntimeError>,
    ) -> (Result<T, RuntimeError>, Option<ExecutionTicket>) {
        if let Err(error) = self.begin_execution_command(kind) {
            return (Err(error), None);
        }
        let command = self
            .execution_command
            .as_mut()
            .expect("execution scope installed");
        command.dispatching = true;
        command.session = Some(self.session.key);
        let result = run(self);
        (result, self.finish_execution_command())
    }

    pub(in crate::local) fn started_send_ticket(&self) -> Option<ExecutionTicket> {
        self.execution_command
            .as_ref()
            .filter(|command| {
                command.kind == ExecutionCommandKind::Send
                    && command.dispatching
                    && command.session == Some(self.session.key)
            })
            .and_then(|command| command.started)
    }

    pub(in crate::local) fn send_operation_id(&self) -> Option<&str> {
        self.execution_command
            .as_ref()
            .filter(|command| command.dispatching && command.session == Some(self.session.key))
            .and_then(|command| command.operation_id.as_deref())
    }

    pub(in crate::local) fn dispatch_send<T>(
        &mut self,
        run: impl FnOnce(&mut Self) -> Result<T, RuntimeError>,
    ) -> (
        Result<T, RuntimeError>,
        Option<ExecutionTicket>,
        Option<String>,
    ) {
        let outer = self.execution_command.take();
        let outer_cancellation = self.submission_cancellation.take();
        let mut operation_id = None;
        let (result, ticket) =
            self.dispatch_internal_execution(ExecutionCommandKind::Send, |core| {
                operation_id = core.send_operation_id().map(str::to_owned);
                run(core)
            });
        self.execution_command = outer;
        self.submission_cancellation = outer_cancellation;
        (result, ticket, operation_id)
    }

    pub(in crate::local) fn continue_history_submission<T>(
        &mut self,
        ticket: ExecutionTicket,
        kind: ExecutionCommandKind,
        run: impl FnOnce(&mut Self) -> Result<T, RuntimeError>,
    ) -> (Result<T, RuntimeError>, bool) {
        let outer = self.execution_command.take();
        let result = match self.begin_execution_command(kind) {
            Ok(()) => {
                let scope = self.execution_command.as_mut().expect("submission scope");
                scope.dispatching = true;
                scope.session = Some(self.session.key);
                scope.continuation = Some(ticket);
                run(self)
            }
            Err(error) => Err(error),
        };
        let waiting = self.finish_execution_command().is_some();
        self.execution_command = outer;
        (result, waiting)
    }

    pub(in crate::local) fn harvest_edited_fork_results(&mut self) {
        self.edited_fork_replies
            .retain(|ticket, (runtime_id, conversation_id)| {
                match self.execution_results.get_mut(ticket) {
                    Some(Ok(success)) => {
                        let submitted = match std::mem::take(success) {
                            ExecutionSuccess::Submitted(id) => id,
                            ExecutionSuccess::Cohub {
                                conversation_id: id,
                                submitted,
                                ..
                            } => {
                                *conversation_id = id;
                                submitted
                            }
                            _ => None,
                        };
                        *success = ExecutionSuccess::EditedFork {
                            runtime_id: std::mem::take(runtime_id),
                            conversation_id: std::mem::take(conversation_id),
                            submitted,
                        };
                        false
                    }
                    Some(Err(_)) => false,
                    None => true,
                }
            });
    }

    pub(crate) fn finish_execution_command(&mut self) -> Option<ExecutionTicket> {
        self.execution_command
            .take()
            .and_then(|command| command.started)
    }

    pub(crate) fn drain_execution_results(
        &mut self,
    ) -> BTreeMap<ExecutionTicket, Result<ExecutionSuccess, RuntimeError>> {
        self.harvest_edited_fork_results();
        let results = std::mem::take(&mut self.execution_results);
        for (ticket, result) in &results {
            self.record_wake_completion(*ticket, result);
        }
        results
    }

    pub(crate) fn has_pending_execution(&self) -> bool {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .any(session::Session::has_pending_execution)
    }

    pub(in crate::local) fn shutdown_execution_workers(&mut self) {
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            session.pi_edit.take();
            session.pi_control.take();
            session.pi_io_cleanup.take();
        }
        loop {
            let retained = std::iter::once(&self.session)
                .chain(&self.parked)
                .find(|session| {
                    (session.native_controls.cleanup_required
                        && matches!(session.active_state, ActiveState::Native(_)))
                        || (session.pi_cleanup_required
                            && matches!(session.active_state, ActiveState::Pi(_)))
                })
                .map(|session| session.key);
            let Some(key) = retained else { break };
            for session in std::iter::once(&self.session).chain(&self.parked) {
                if let ActiveState::Pending(pending) = &session.active_state {
                    pending.abandon();
                }
            }
            self.focus_key(key);
            let admitted = if self.session.pi_cleanup_required {
                self.start_native_cleanup_worker()
            } else {
                self.schedule_native_cleanup()
            };
            if admitted.is_err() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            if let ActiveState::Pending(pending) = &session.active_state {
                pending.abandon();
            }
            if let Some(reaper) = &self.execution_workers.reaper
                && (session.active_state.live().is_some() || session.execution().is_some())
            {
                // Transfer owned resources even when the owner disappears
                // without an explicit exit, then join the reaper below.
                let state = std::mem::take(&mut session.active_state);
                let execution = session.take_execution();
                reaper.enqueue(Box::new(move || {
                    drop(state);
                    drop(execution);
                }));
            }
        }
        self.execution_workers.shutdown();
    }

    pub(crate) fn execution_reply_address(
        &self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<ExecutionReplyAddress, RuntimeError> {
        let session = std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.presents(conversation_id))
            .ok_or_else(|| RuntimeError::invalid("原操作的会话已关闭"))?;
        let runtime_id = self
            .conversation_read_address(runtime_id, conversation_id)?
            .context_runtime_id;
        let source = if let Some(execution) = session
            .execution()
            .filter(|configuration| configuration.runtime.id == runtime_id)
        {
            self.session_execution_source(execution)?
        } else {
            self.runtime_source_key(
                self.resolve_runtime_address(&runtime_id)
                    .configured_instance()?,
            )?
        };
        Ok(ExecutionReplyAddress {
            session: session.key,
            source: ReplySource::Observed(source),
        })
    }

    pub(crate) fn live_operation_holds_session(&self, conversation_id: &str) -> bool {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| {
                session.presents(conversation_id)
                    && matches!(session.active_state, ActiveState::Pending(_))
            })
    }

    pub(crate) fn execution_creation_address(
        &self,
        ticket: ExecutionTicket,
    ) -> Result<ExecutionReplyAddress, RuntimeError> {
        let session = std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.key == ticket.session)
            .ok_or_else(|| RuntimeError::invalid("原创建会话已关闭"))?;
        let execution = session
            .execution()
            .ok_or_else(|| RuntimeError::invalid("原创建配置已改变"))?;
        let source = match &session.active_state {
            ActiveState::Pending(pending) => ReplySource::Starting(Box::new(
                pending
                    .initialization_source()
                    .cloned()
                    .ok_or_else(|| RuntimeError::invalid("原创建配置已改变"))?,
            )),
            _ => ReplySource::Observed(self.session_execution_source(execution)?),
        };
        Ok(ExecutionReplyAddress {
            session: session.key,
            source,
        })
    }

    pub(crate) fn completed_creation_snapshot(
        &mut self,
        address: ExecutionReplyAddress,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        if !address.source.is_current(self)
            || !std::iter::once(&self.session)
                .chain(&self.parked)
                .any(|session| {
                    session.key == address.session
                        && session.projected().is_some_and(|snapshot| {
                            snapshot.context_runtime_id == address.source.runtime_id()
                        })
                })
        {
            return Err(RuntimeError::invalid("已创建会话的来源或身份已改变"));
        }
        let previous = self.session.key;
        self.focus_key(address.session);
        let result = self.snapshot_result();
        self.focus_key(previous);
        result
    }

    pub(crate) fn completed_execution_snapshot(
        &mut self,
        address: ExecutionReplyAddress,
        runtime_id: &str,
        conversation_id: &str,
        submitted_native_message_id: Option<String>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        if !std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| session.key == address.session && session.presents(conversation_id))
            || !address.source.is_current(self)
        {
            return Err(RuntimeError::invalid("原操作的会话或来源已改变"));
        }
        let previous = self.session.key;
        self.focus_key(address.session);
        let result =
            (|| {
                let address = self.conversation_read_address(runtime_id, conversation_id)?;
                if !self.session.projected().is_some_and(|snapshot| {
                    snapshot.context_runtime_id == address.context_runtime_id
                }) {
                    return Err(RuntimeError::invalid("原操作的会话来源已改变"));
                }
                let submitted = submitted_native_message_id.and_then(|id| {
                    self.session.projected().map(|native| {
                        self.projected_conversation_message_id(&native.conversation.id, &id)
                    })
                });
                let mut result = self.snapshot_result()?;
                if let (Some(id), Some(snapshot)) = (submitted, &result.snapshot) {
                    let id = snapshot
                        .message_identity_confirmations
                        .iter()
                        .find(|confirmation| confirmation.previous_id == id)
                        .map_or(id.as_str(), |confirmation| &confirmation.current_id);
                    result.submitted_message_id = snapshot
                        .messages
                        .iter()
                        .find(|message| message.id == id)
                        .map(|message| message.id.clone());
                }
                Ok(result)
            })();
        self.focus_key(previous);
        result
    }

    pub(in crate::local) fn apply_execution_outcome(
        &mut self,
        ticket: ExecutionTicket,
        outcome: OperationOutcome,
    ) -> Result<Option<ExecutionSuccess>, RuntimeError> {
        if outcome.cleanup {
            self.settle_retiring_submissions();
            self.finish_managed_backend_turn();
            if let Err(error) = &outcome.result {
                self.note_restart_cleanup_failure(error);
                self.session.send_queue.pause_after_stop();
                if self.session.scheduled_run.take().is_some() {
                    self.signal_owner(OwnerEvent::Scheduled);
                }
            }
            self.session.native_controls = Default::default();
            self.session.pi_cleanup_required = false;
            if let Some(execution) = self.session.take_execution() {
                self.reap_resources(vec![Box::new(move || drop(execution))]);
            }
        }
        if outcome.cancellation_accepted {
            self.session.cancel_requested = true;
            if let Some(gateway) = self.session.gateway() {
                gateway.cancel();
            }
        }
        match outcome.result? {
            OperationCompletion::Created {
                prepared_resources,
                resolved_runtime,
            } => self.finish_native_creation(prepared_resources, resolved_runtime)?,
            OperationCompletion::Edit(edit) => return self.finish_checked_edit(ticket, *edit),
            OperationCompletion::Claude(submission) => {
                self.session.claude_submission = Some(*submission);
                return Ok(None);
            }
            OperationCompletion::Handoff(handoff) => {
                let (result, waiting) =
                    self.continue_history_submission(ticket, ExecutionCommandKind::Send, |core| {
                        core.finish_handoff_history(*handoff)
                    });
                return result.map(|success| (!waiting).then_some(success));
            }
            OperationCompletion::Delete(deletion) => self.finish_history_deletion(deletion)?,
            OperationCompletion::Done => {}
            OperationCompletion::PiEdit(_) => {
                return Err(RuntimeError::operation_indeterminate(
                    "Pi 编辑回执未交给对应的编辑操作",
                ));
            }
        }
        if !self.session.cohub_submissions.is_empty()
            && let ActiveState::Cohub(_) = &self.session.active_state
            && let Some(id) = self.session.conversation_id()
        {
            return Ok(Some(ExecutionSuccess::Cohub {
                conversation_id: id.to_owned(),
                submitted: None,
                receipt: None,
            }));
        }
        Ok(Some(Default::default()))
    }

    pub(in crate::local) fn start_live_operation(
        &mut self,
        kind: LiveOperation,
        operation: impl FnOnce(&mut ActiveState) -> Result<(), RuntimeError> + Send + 'static,
    ) -> Result<(), RuntimeError> {
        self.start_live_operation_with_outcome(kind, move |state| operation(state).into())
    }

    pub(in crate::local) fn start_live_operation_with_outcome(
        &mut self,
        kind: LiveOperation,
        operation: impl FnOnce(&mut ActiveState) -> OperationOutcome + Send + 'static,
    ) -> Result<(), RuntimeError> {
        if matches!(self.session.active_state, ActiveState::Pending(_))
            || self.session.native_controls.pending()
        {
            return Err(RuntimeError::busy());
        }
        let command = self
            .execution_command
            .as_ref()
            .filter(|command| command.dispatching && command.kind == kind.command());
        let owner_stop = !self.owner_wakers.is_empty()
            && matches!(
                kind.command(),
                ExecutionCommandKind::Cancel | ExecutionCommandKind::StopBackground
            );
        if command.is_some_and(|command| command.started.is_some()) {
            return Err(RuntimeError::busy());
        }
        let ticket = command
            .and_then(|command| command.continuation)
            .unwrap_or(ExecutionTicket {
                command: command.map_or(0, |command| command.id),
                session: self.session.key,
            });
        if command.is_none() && !owner_stop {
            let outcome = operation(&mut self.session.active_state);
            return self.apply_execution_outcome(ticket, outcome).map(|_| ());
        }
        let delivers_reply = command.is_some();
        let (target, _) = if kind.can_start_from_history() && self.session.execution().is_none() {
            self.runtime_location(self.active_instance()?)?
        } else {
            self.active_execution_location()?
        };
        let owned_control = self.control_target().ok().flatten().filter(|target| {
            matches!(&self.session.active_state, ActiveState::Native(native) if native.owns_control(target))
        });
        let state = std::mem::take(&mut self.session.active_state);
        match self.execution_workers.submit(
            state,
            target,
            ticket,
            owned_control,
            kind.diagnostic_name(),
            operation,
        ) {
            Ok(pending) => {
                if delivers_reply {
                    self.execution_command
                        .as_mut()
                        .expect("command scope retained")
                        .started = Some(ticket);
                }
                self.session.active_state = ActiveState::Pending(Box::new(pending));
                Ok(())
            }
            Err((state, error)) => {
                self.session.active_state = state;
                Err(error)
            }
        }
    }
}
