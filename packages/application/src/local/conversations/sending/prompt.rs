use super::*;

impl CoreRuntime {
    pub(super) fn send_prompt(
        &mut self,
        prompt: Prompt,
        restart: Option<&restart_resume::Admission>,
    ) -> Result<SnapshotResult, RuntimeError> {
        if let Some(id) = self.session.conversation_id().map(str::to_owned) {
            self.require_detached_turn_connection(&id, false)?;
        }
        if self.session.pi_edit.is_some() || self.session.pi_cleanup_required {
            return Err(RuntimeError::busy());
        }
        if self.login_running() {
            return Err(RuntimeError::invalid("请先完成登录，再发送消息"));
        }
        self.dispatch_prompt(prompt, restart)
    }

    fn prepare_prompt_plan(&mut self, options: &TurnOptions) -> Result<SendPlan, RuntimeError> {
        let TurnSendPlan {
            mut plan,
            prepare_execution,
            ..
        } = self.turn_send_plan(options)?;
        if matches!(plan, SendPlan::Relaunch { .. }) {
            self.ensure_work_ended()?;
        }
        if let SendPlan::Hold { reason } = plan {
            return Err(match reason {
                SendHold::Connection => RuntimeError::invalid("运行时连接已关闭，请重新连接"),
                _ => RuntimeError::busy(),
            });
        }
        if prepare_execution {
            let snapshot = self
                .owned_native_snapshot()?
                .expect("validated conversation");
            self.prepare_with_selection(snapshot, options.selection(), false)?;
            plan = self.turn_send_plan(options)?.plan;
        }
        Ok(plan)
    }

    fn begin_prompt_observation(
        &mut self,
        options: &TurnOptions,
        resuming: bool,
        plan: &SendPlan,
    ) -> Result<(), RuntimeError> {
        if !resuming
            && !matches!(self.session.active_state, ActiveState::Cohub(_))
            && let Some(native) = self.session.projected()
        {
            self.record_active_file_origin(&native.conversation.id)?;
        }
        let sharing_gateway = matches!(plan, SendPlan::Write { .. }) && self.session.work_pending();
        if options.ignore_daily_for().is_some() && sharing_gateway {
            return Err(RuntimeError::invalid(
                "后台任务仍在使用此网关，请在结束后单独发送",
            ));
        }
        self.refresh_transcript();
        self.retire_native_settings_for_submission();
        if !resuming && let Some(id) = self.session.conversation_id().map(str::to_owned) {
            self.unread_holds.release(&id);
        }
        self.begin_turn_observation();
        self.set_turn_analytics_settings(
            options.effort().map(str::to_owned),
            options.permission_mode().map(str::to_owned),
        );
        if !sharing_gateway && let Some(gateway) = self.session.gateway() {
            gateway
                .begin_turn(options.ignore_daily_for())
                .map_err(|error| RuntimeError::context("CLI 新轮准备", error))?;
        }
        Ok(())
    }

    fn dispatch_prompt(
        &mut self,
        prompt: Prompt,
        restart: Option<&restart_resume::Admission>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let Prompt {
            options,
            message,
            cohub_source,
            codex_mode,
            submission_id,
        } = prompt;
        let runtime = options.runtime();
        self.ensure_active(runtime.id.as_str())?;
        if self.turn_running() {
            return Err(RuntimeError::invalid("runtime is busy"));
        }
        let resuming = message.is_none();
        let message = message.unwrap_or_default();
        if !resuming {
            message.require_content()?;
        }
        let super::super::attachments::PreparedMessage {
            text,
            images,
            cohub_files,
        } = message;
        let plan = self.prepare_prompt_plan(&options)?;
        self.begin_prompt_observation(&options, resuming, &plan)?;
        let selection = options.selection().cloned();
        let effort = options.effort().map(str::to_owned);
        let permission_mode = options.permission_mode().map(str::to_owned);
        let cohub_agent = options.cohub_agent();
        let input = pi::TurnInput {
            text,
            effort,
            permission_mode,
            images,
        };
        let resume_ticket =
            self.execution_control_ticket(execution_workers::ExecutionCommandKind::Resume)?;
        let command = if resuming || resume_ticket.is_some() {
            execution_workers::ExecutionCommandKind::Resume
        } else {
            execution_workers::ExecutionCommandKind::Send
        };
        if restart.is_none()
            && matches!(&self.session.active_state, ActiveState::Native(native) if native.supports_command_port())
            && self.native_submission_ticket(command)?.is_some()
        {
            self.session.unsubmitted_draft = None;
            self.enqueue_native_turn(command, input, &options, plan, codex_mode)?;
            return self.snapshot_result();
        }

        if !resuming {
            let agent = cohub_agent.map(|agent| agent.id());
            let recorded = agent.as_deref().unwrap_or(&runtime.id);
            self.request_turn_settings_with_selection(recorded, &input, selection.clone());
        }
        self.check_submission_cancelled(self.session.conversation_id().unwrap_or_default())?;
        let restart_deadline = restart
            .map(restart_resume::Admission::deadline)
            .transpose()?;
        self.session.unsubmitted_draft = None;
        let application_ticket = resume_ticket
            .or(self.native_submission_ticket(execution_workers::ExecutionCommandKind::Send)?);
        let operation_id = self.send_operation_id().map(str::to_owned);
        let archive = self.capture_archive_basis();
        let cohub_agent = cohub_agent.map(|agent| (agent.id(), agent.harness.clone()));
        if matches!(self.session.active_state, ActiveState::Cohub(_)) {
            let ticket = self.cohub_submission_ticket(command)?;
            let ActiveState::Cohub(session) = &mut self.session.active_state else {
                unreachable!()
            };
            session.set_turn_agent(cohub_agent);
            session.set_prompt_scope(
                options.cohub_space(),
                options.cohub_agent().map(|agent| agent.runtime_id.as_str()),
            );
            let prompt = session
                .begin_prompt(
                    CohubPromptKind::Direct,
                    cohub_source,
                    &input,
                    &cohub_files,
                    submission_id.as_deref().or(operation_id.as_deref()),
                )
                .map_err(|error| RuntimeError::runtime_operation("Cohub 发送", error.into()))?;
            self.track_cohub_submission(prompt, ticket, Some(selection), archive);
            return self.snapshot_result();
        }
        let runtime_kind = self.active_instance()?.type_id;
        let mut plan = Some(plan);
        let pi_ticket = if let (Some(application), ActiveState::Pi(pi)) =
            (application_ticket, &mut self.session.active_state)
        {
            let native = pi
                .begin_planned_submission(&input, plan.take().expect("Pi send plan"))
                .map_err(|error| RuntimeError::context("Pi 输入未派发", error))?;
            Some((application, native))
        } else {
            None
        };
        if let Some((application, native)) = pi_ticket {
            self.session.pi_submission = Some(editing::PiSubmission {
                application,
                native,
                is_steer: false,
                archive: archive.clone(),
            });
            self.mark_execution_started(application);
        }
        let claude = if pi_ticket.is_none() && (!resuming || restart.is_some()) {
            self.try_start_claude_composed(
                &input,
                &mut plan,
                selection.clone(),
                restart_deadline.filter(|_| resuming),
                application_ticket,
                archive.clone(),
            )
        } else {
            None
        };
        let delivery = if let Some(result) = claude {
            result.map(|()| PromptDelivery::Sent(None))
        } else if pi_ticket.is_some() {
            Ok(PromptDelivery::Sent(None))
        } else {
            let start = match (resuming, restart.zip(restart_deadline)) {
                (false, _) => PromptStart::Send(codex_mode),
                (true, None) => PromptStart::Resume,
                (true, Some((admission, deadline))) => PromptStart::Restart {
                    digest: &admission.history_digest,
                    deadline,
                },
            };
            let prompt = LivePrompt {
                input: &input,
                plan: plan.expect("live prompt still owns its send plan"),
                start,
                kind: runtime_kind,
                ticket: application_ticket,
            };
            telemetry::observe(self.telemetry.as_ref(), "harness.dispatch", || {
                prompt.submit(&mut self.session.active_state)
            })
        };
        let (sent, submitted) = match delivery {
            Ok(PromptDelivery::Sent(id)) => (Ok(()), id),
            Ok(PromptDelivery::Pending(application, receipt)) => {
                self.session.rpc_submission = Some(crate::local::rpc_submission::RpcSubmission {
                    application,
                    receipt,
                    is_steer: false,
                    selection: selection.clone(),
                    archive: archive.clone(),
                });
                self.mark_execution_started(application);
                (Ok(()), None)
            }
            Err(error) => (Err(error), None),
        };
        if restart.is_some() && sent.is_ok() {
            self.restart_submission_started();
        }
        let native_error = sent
            .as_ref()
            .err()
            .and_then(|error| error.downcast_ref::<velune_agent_runtime::native::Error>())
            .map(velune_agent_runtime::native::Error::code);
        let rejected_fork_start = native_error == Some("claude_fork_input_not_sent");
        // The blocking Codex path waits for the native turn/start response. Other
        // adapters can return when the prompt is only queued for their RPC worker.
        let synchronous_codex = runtime_kind == RuntimeKind::Codex166;
        if sent.is_ok()
            && self.session.claude_submission.is_none()
            && self.session.rpc_submission.is_none()
            && !matches!(self.session.active_state, ActiveState::Pending(_))
        {
            self.session.model_selection = Some(selection);
        }
        let recovery = self.sync_detached_record();
        let sent = sent.map_err(|error| {
            if native_error == Some("outstanding_work") {
                RuntimeError::outstanding_work()
            } else if native_error == Some("send_held") {
                RuntimeError::busy()
            } else if native_error == Some("claude_settings_not_applied") {
                RuntimeError::invalid_message(error.to_string())
            } else {
                RuntimeError::runtime_operation("message send", error)
            }
        });
        let pending_fork = self.session.refresh_pending_native_fork();
        if rejected_fork_start {
            if let Err(error) = self.finish_managed_turn() {
                tracing::warn!(target: "velune_application", event = "fork_start_cleanup_failed", detail = %error);
            }
            if self.session.pending_native_fork.is_some()
                && let ActiveState::History(snapshot) = &mut self.session.active_state
            {
                snapshot.actions.can_send = true;
            }
        } else if sent.is_err()
            && self.session.gateway().is_some()
            && !self.session.executing()
            && let Err(error) = self.finish_managed_turn()
        {
            tracing::warn!(target: "velune_application", event = "send_cleanup_failed", detail = %error);
        }
        let accepted = synchronous_codex
            && (sent.is_ok() || sent.as_ref().is_err_and(RuntimeError::delivery_accepted));
        let archive = if accepted {
            self.apply_accepted_unarchive(archive)
        } else {
            Ok(())
        };
        let result = (|| {
            sent?;
            recovery.map_err(|error| RuntimeError::after_delivery(error))?;
            pending_fork.map_err(|error| RuntimeError::after_delivery(error))?;
            self.finish_prompt_delivery(submitted)
        })();
        Self::with_unarchive_result(result, archive)
    }

    fn finish_prompt_delivery(
        &mut self,
        submitted: Option<String>,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.session.cancel_requested = false;
        self.follow_started_turn();
        if self.turn_running() {
            self.started_turn_observation();
        }
        self.sync_projection()
            .map_err(|error| RuntimeError::after_delivery(error))?;
        if self.session.gateway().is_some() && !self.session.executing() {
            self.finish_managed_turn()
                .map_err(|error| RuntimeError::after_delivery(error))?;
        }
        let mut result = self
            .snapshot_result()
            .map_err(|error| RuntimeError::after_delivery(error))?;
        if let (Some(id), Some(native), Some(snapshot)) = (
            submitted,
            self.session.projected(),
            result.snapshot.as_ref(),
        ) {
            let id = self.projected_conversation_message_id(&native.conversation.id, &id);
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
    }

    pub(in crate::local) fn bind_gateway_model(&mut self) -> Result<(), RuntimeError> {
        self.session
            .pi()?
            .set_model(Some("velune"), "auto")
            .map_err(|error| RuntimeError::context("gateway model binding", error))
    }

    pub(in crate::local) fn request_turn_settings(
        &mut self,
        runtime_id: &str,
        input: &pi::TurnInput,
    ) {
        let selection = self.session.model_selection.clone().flatten();
        self.request_turn_settings_with_selection(runtime_id, input, selection);
    }
}

enum PromptStart<'a> {
    Send(Option<velune_agent_runtime::native::CodexCollaborationMode>),
    Resume,
    Restart {
        digest: &'a str,
        deadline: std::time::Instant,
    },
}

struct LivePrompt<'a> {
    input: &'a pi::TurnInput,
    plan: SendPlan,
    start: PromptStart<'a>,
    kind: RuntimeKind,
    ticket: Option<execution_workers::ExecutionTicket>,
}

enum PromptDelivery {
    Sent(Option<String>),
    Pending(
        execution_workers::ExecutionTicket,
        velune_agent_runtime::acp::PromptReceipt,
    ),
}

impl LivePrompt<'_> {
    fn submit(
        self,
        state: &mut ActiveState,
    ) -> Result<PromptDelivery, velune_agent_runtime::LiveError> {
        let Self {
            input,
            plan,
            start,
            kind,
            ticket,
        } = self;
        let track_message = matches!(start, PromptStart::Send(None));
        let before = state
            .live()
            .and_then(|live| live.snapshot())
            .and_then(|snapshot| user_message_ids(snapshot).next().map(str::to_owned));
        match (&mut *state, start) {
            (ActiveState::Native(session), PromptStart::Restart { digest, deadline }) => {
                session.resume_codex_after_restart(input, plan, digest, deadline)?;
            }
            (ActiveState::Native(session), PromptStart::Resume) => {
                session.resume_planned(input, plan)?;
            }
            (ActiveState::Native(session), _)
                if kind == RuntimeKind::DeepSeek
                    && let Some(ticket) = ticket =>
            {
                return Ok(PromptDelivery::Pending(
                    ticket,
                    session.send_deepseek_with_confirmation(input, plan)?,
                ));
            }
            (ActiveState::Acp(session), _) if let Some(ticket) = ticket => {
                return Ok(PromptDelivery::Pending(
                    ticket,
                    session.send_with_confirmation(input, plan)?,
                ));
            }
            (ActiveState::Acp(session), _) => session.send_planned(input, plan)?,
            (ActiveState::Native(session), PromptStart::Send(mode)) => {
                session.send_planned(input, plan, mode)?;
            }
            (state, _) => state
                .live_mut()
                .ok_or("会话执行尚未准备")?
                .send_planned(input, plan)?,
        }
        let submitted = if track_message {
            state
                .live()
                .and_then(|live| live.snapshot())
                .and_then(|snapshot| {
                    let mut ids = user_message_ids(snapshot);
                    let latest = ids.next()?;
                    (Some(latest) != before.as_deref() && ids.next() == before.as_deref())
                        .then(|| latest.to_owned())
                })
        } else {
            None
        };
        Ok(PromptDelivery::Sent(submitted))
    }
}
