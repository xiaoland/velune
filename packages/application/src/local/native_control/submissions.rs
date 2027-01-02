use super::*;

impl CoreRuntime {
    pub(in crate::local) fn can_submit_native(
        &self,
        kind: ExecutionCommandKind,
        runtime_id: &str,
        selection: &Option<crate::ModelSelection>,
    ) -> bool {
        if !self.submission_scope(kind)
            || !self.session.owns_native_control()
            || self.session.native_controls.submission_pending()
            || self.session.native_controls.cleanup_required
            || self.session.configuration_changed
            || self.session.compacting
            || self.session.pending_native_fork.is_some()
            || matches!(selection, Some(crate::ModelSelection::Managed { .. }))
        {
            return false;
        }
        let Some(configuration) = self.session.execution() else {
            return false;
        };
        if configuration.native_project
            || configuration.runtime.id != runtime_id
            || !self
                .resolve_runtime_address(runtime_id)
                .configured_instance()
                .is_ok_and(|runtime| {
                    self.runtime_execution_enabled(runtime) && runtime == &configuration.runtime
                })
        {
            return false;
        }
        if self.session.unsubmitted_draft.is_some() {
            return kind == ExecutionCommandKind::Send
                && self.session.model_selection.as_ref() == Some(selection)
                && self.created_draft_grant().is_some();
        }
        let Ok(Some(target)) = self.control_target() else {
            return false;
        };
        matches!(&self.session.active_state, ActiveState::Native(native)
            if native.owns_control(&target))
    }

    pub(in crate::local) fn refresh_native_accepted_settings(&mut self) {
        let Some(pending) = self.session.native_controls.accepted_settings.take() else {
            return;
        };
        if pending.session != self.session.key
            || !pending.source.is_current(self)
            || self.session.native_controls.cleanup_required
        {
            return;
        }
        if matches!(self.session.active_state, ActiveState::Pending(_)) {
            self.session.native_controls.accepted_settings = Some(pending);
            return;
        }
        let Ok(Some(target)) = self.control_target() else {
            return;
        };
        if !matches!(&self.session.active_state, ActiveState::Native(native)
            if !native.restart_needed() && !native.requires_failure_cleanup() && native.owns_control(&target))
        {
            return;
        }
        let Some(snapshot) = self.session.projected() else {
            return;
        };
        match pending
            .boundary
            .submitted_user(snapshot, accepted_turn_id(&pending.delivery))
        {
            SubmittedUser::Echo(id) => {
                let id = self.projected_conversation_message_id(&snapshot.conversation.id, &id);
                self.session
                    .transcript_projection
                    .recall_request(&id, pending.settings);
            }
            SubmittedUser::AwaitingEcho if self.session.turn_running() => {
                self.session.native_controls.accepted_settings = Some(pending);
            }
            SubmittedUser::AwaitingEcho | SubmittedUser::BoundaryUnavailable => {}
        }
    }

    pub(in crate::local) fn retire_native_settings_for_submission(&mut self) {
        self.refresh_native_accepted_settings();
        self.session.native_controls.accepted_settings = None;
    }

    pub(in crate::local) fn defer_async_question_mark(
        &mut self,
        conversation_id: &str,
        id: &str,
    ) -> bool {
        let Some(ticket) = self.started_execution_ticket() else {
            return false;
        };
        for operation in &mut self.session.native_controls.operations {
            if operation.application == ticket
                && let Effect::Submission(submission) = &mut operation.effect
            {
                submission.question = Some((conversation_id.to_owned(), id.to_owned()));
                return true;
            }
        }
        false
    }

    pub(in crate::local) fn async_question_answer_pending(&self, id: &str) -> bool {
        self.session.native_controls.answer_pending(id)
    }

    pub(in crate::local) fn enqueue_native_turn(
        &mut self,
        kind: ExecutionCommandKind,
        mut input: pi::TurnInput,
        options: &super::super::model_selection::TurnOptions,
        plan: SendPlan,
        mode: Option<CodexCollaborationMode>,
    ) -> Result<(), RuntimeError> {
        input.effort = options.effort().map(str::to_owned);
        input.permission_mode = options.permission_mode().map(str::to_owned);
        self.enqueue_native_submission(kind, input, options.selection().cloned(), Some(plan), mode)
    }

    pub(in crate::local) fn enqueue_native_steer(
        &mut self,
        input: pi::TurnInput,
        selection: Option<crate::ModelSelection>,
    ) -> Result<(), RuntimeError> {
        self.enqueue_native_submission(ExecutionCommandKind::Steer, input, selection, None, None)
    }

    fn enqueue_native_submission(
        &mut self,
        kind: ExecutionCommandKind,
        input: pi::TurnInput,
        selection: Option<crate::ModelSelection>,
        plan: Option<SendPlan>,
        mode: Option<CodexCollaborationMode>,
    ) -> Result<(), RuntimeError> {
        let application = self
            .native_submission_ticket(kind)?
            .ok_or(RuntimeError::busy())?;
        let source = self.active_execution_source()?;
        let created_draft = if self.session.unsubmitted_draft.is_some() {
            if kind != ExecutionCommandKind::Send {
                return Err(RuntimeError::busy());
            }
            Some(
                self.created_draft_grant()
                    .ok_or(RuntimeError::busy())?
                    .token,
            )
        } else {
            None
        };
        let conversation_id = self
            .session
            .conversation_id()
            .unwrap_or_default()
            .to_owned();
        self.check_submission_cancelled(&conversation_id)?;
        let cancellation = self
            .submission_cancellation
            .as_ref()
            .filter(|(id, _)| id == &conversation_id)
            .map(|(_, flag)| flag.clone());
        let message_boundary = SubmissionMessageBoundary::capture(
            self.session
                .projected()
                .ok_or_else(|| RuntimeError::invalid("会话执行尚未准备"))?,
        );
        let settings =
            (kind != ExecutionCommandKind::Steer).then(|| crate::conversation::TurnSettings {
                runtime_id: Some(
                    self.active_instance()
                        .expect("confirmed runtime")
                        .id
                        .clone(),
                ),
                model: selection
                    .as_ref()
                    .and_then(|model| self.turn_model_name(source.runtime_id(), model)),
                effort: input.effort.clone(),
                permission_mode: input.permission_mode.clone(),
                model_provider: None,
                model_selection: selection,
            });
        let archive = if kind == ExecutionCommandKind::Steer {
            None
        } else {
            self.capture_archive_basis()
        };
        let command = match kind {
            ExecutionCommandKind::Send => CodexCommand::Send(input),
            ExecutionCommandKind::Resume => CodexCommand::Resume {
                effort: input.effort,
                permission_mode: input.permission_mode,
            },
            ExecutionCommandKind::Steer => CodexCommand::Steer(input),
            _ => unreachable!("submission scope"),
        };
        let deadline = Instant::now() + Duration::from_secs(15);
        let ActiveState::Native(native) = &mut self.session.active_state else {
            return Err(RuntimeError::busy());
        };
        let native = telemetry::observe(self.telemetry.as_ref(), "harness.dispatch", || {
            if let Some(plan) = plan {
                native.enqueue_codex_submission_in_mode(command, plan, mode, deadline)
            } else {
                native.enqueue_codex_command(command, deadline)
            }
        })
        .map_err(|error| RuntimeError::invalid_message(format!("Codex 输入未派发：{error}")))?;
        self.retire_native_settings_for_submission();
        if kind != ExecutionCommandKind::Steer {
            self.begin_turn_observation();
            if let Some(settings) = &settings {
                self.set_turn_analytics_settings(
                    settings.effort.clone(),
                    settings.permission_mode.clone(),
                );
            }
        }
        self.session.native_controls.enabled = true;
        self.session.native_controls.operations.push(Operation {
            application,
            native: Arc::new(native),
            source,
            deadline,
            effect: Effect::Submission(Box::new(NativeSubmission {
                kind,
                question: None,
                created_draft,
                message_boundary,
                settings,
                cancellation,
                delivery: None,
                stop_ticket: None,
                stop_delivery: None,
                stop_admission_error: None,
                effects_installed: false,
                archive,
                unarchive_result: Ok(()),
                submitted_native_message_id: None,
                submitted_identity_unavailable: false,
            })),
        });
        self.mark_execution_started(application);
        Ok(())
    }

    pub(in crate::local) fn advance_native_submissions(&mut self, retiring: bool) {
        let mut index = 0;
        while index < self.session.native_controls.operations.len() {
            if !matches!(
                self.session.native_controls.operations[index].effect,
                Effect::Submission(_)
            ) {
                index += 1;
                continue;
            }
            let mut operation = self.session.native_controls.operations.remove(index);
            if let Some(result) = self.advance_native_submission(&mut operation, retiring) {
                self.execution_results.insert(operation.application, result);
            } else {
                self.session
                    .native_controls
                    .operations
                    .insert(index, operation);
                index += 1;
            }
        }
    }

    fn advance_native_submission(
        &mut self,
        operation: &mut Operation,
        retiring: bool,
    ) -> Option<Result<ExecutionSuccess, RuntimeError>> {
        let Effect::Submission(submission) = &mut operation.effect else {
            unreachable!()
        };
        let current_source = operation.source.is_current(self);
        let cancelled = submission
            .cancellation
            .as_ref()
            .is_some_and(|flag| flag.is_cancelled());
        if cancelled {
            self.session.send_queue.pause_after_stop();
            if !retiring
                && current_source
                && submission.stop_ticket.is_none()
                && self.session.turn_running()
            {
                let ActiveState::Native(native) = &mut self.session.active_state else {
                    unreachable!()
                };
                match native.enqueue_codex_command(CodexCommand::Cancel, operation.deadline) {
                    Ok(ticket) => submission.stop_ticket = Some(ticket),
                    Err(error) => submission.stop_admission_error = Some(error.to_string()),
                }
            }
        }
        let Some(receipt) = submission.delivery.as_ref() else {
            if retiring {
                if let Some(token) = submission.created_draft {
                    self.settle_created_draft(token, &operation.source);
                }
                return Some(Err(super::super::execution_workers::retired_submission()));
            }
            return None;
        };
        let delivery = receipt.as_ref().as_ref();
        let accepted = matches!(delivery, CodexDelivery::Accepted { .. });
        if (accepted
            || matches!(
                delivery,
                CodexDelivery::Indeterminate { .. }
                    | CodexDelivery::Written
                    | CodexDelivery::Interrupts { .. }
            ))
            && let Some(token) = submission.created_draft
        {
            self.settle_created_draft(token, &operation.source);
        }
        if accepted && current_source && !submission.effects_installed {
            submission.effects_installed = true;
            if submission.kind != ExecutionCommandKind::Steer {
                if submission.created_draft.is_none() {
                    self.session.unsubmitted_draft = None;
                }
                if let Some(settings) = &submission.settings {
                    self.session.model_selection = Some(settings.model_selection.clone());
                }
                self.session.cancel_requested = false;
                self.follow_started_turn();
                if self.session.turn_running() {
                    self.started_turn_observation();
                }
                submission.unarchive_result =
                    self.apply_accepted_unarchive(submission.archive.take());
            }
            if submission.kind == ExecutionCommandKind::Send {
                let accepted_turn = accepted_turn_id(delivery);
                match self.session.projected().map(|snapshot| {
                    submission
                        .message_boundary
                        .submitted_user(snapshot, accepted_turn)
                }) {
                    Some(SubmittedUser::Echo(id)) => {
                        submission.submitted_native_message_id = Some(id)
                    }
                    Some(SubmittedUser::AwaitingEcho) => {}
                    _ => submission.submitted_identity_unavailable = true,
                }
                if let Some(settings) = submission
                    .settings
                    .take()
                    .filter(|_| !submission.submitted_identity_unavailable)
                {
                    if let (Some(id), Some(snapshot)) = (
                        &submission.submitted_native_message_id,
                        self.session.projected(),
                    ) {
                        let id =
                            self.projected_conversation_message_id(&snapshot.conversation.id, id);
                        self.session
                            .transcript_projection
                            .recall_request(&id, settings);
                    } else if accepted_turn.is_some() {
                        self.session.native_controls.accepted_settings = Some(AcceptedSettings {
                            session: self.session.key,
                            source: operation.source.clone(),
                            native: operation.native.clone(),
                            delivery: receipt.clone(),
                            boundary: submission.message_boundary.clone(),
                            settings,
                        });
                    }
                }
            }
        }
        if !retiring && submission.stop_ticket.is_some() && submission.stop_delivery.is_none() {
            return None;
        }
        if !retiring
            && accepted
            && cancelled
            && current_source
            && submission.stop_ticket.is_none()
            && self.session.turn_running()
            && Instant::now() < operation.deadline
        {
            return None;
        }
        let receipt = submission.delivery.take().expect("delivery checked");
        // A rejected insertion has not delivered the answer. Keep its local
        // queue entry so a terminal turn event arriving after this receipt is
        // safe as well.
        let rejected_question_steer = current_source
            && !cancelled
            && matches!(receipt.as_ref().as_ref(), CodexDelivery::Rejected { .. })
            && self.question_steer_waiting(operation.application);
        let result = match receipt.as_ref().as_ref() {
            CodexDelivery::Rejected { .. } if rejected_question_steer => {
                Err(RuntimeError::outstanding_work())
            }
            CodexDelivery::Accepted { .. } => {
                if !current_source {
                    let stop = submission
                        .stop_delivery
                        .take()
                        .map(|delivery| match control_delivery(&delivery) {
                            Ok(()) => "；停止请求已受理（不代表 turn 已结束）".to_owned(),
                            Err(error) => format!("；停止回执：{error}"),
                        })
                        .unwrap_or_default();
                    Err(RuntimeError::after_delivery(format!(
                        "运行时来源已改变；未刷新或新增派发{stop}"
                    )))
                } else if let Some(stop) = submission.stop_delivery.take() {
                    let result = control_delivery(&stop)
                        .map_err(|error| RuntimeError::after_delivery(error));
                    if result.is_ok() {
                        self.session.cancel_requested = self.session.turn_running();
                    }
                    result.map(|()| {
                        ExecutionSuccess::Submitted(submission.submitted_native_message_id.take())
                    })
                } else if submission.stop_ticket.is_some() {
                    Err(RuntimeError::after_delivery(
                        "输入已受理，原连接关闭前未取得停止回执",
                    ))
                } else if cancelled && self.session.turn_running() {
                    Err(RuntimeError::after_delivery(format!(
                        "输入已受理，但停止未派发：{}",
                        submission
                            .stop_admission_error
                            .as_deref()
                            .unwrap_or("未取得可停止的 turn 身份")
                    )))
                } else {
                    Ok(ExecutionSuccess::Submitted(
                        submission.submitted_native_message_id.take(),
                    ))
                }
            }
            CodexDelivery::Rejected { error } => Err(RuntimeError::invalid_message(format!(
                "Codex 明确拒绝输入；输入未受理：{error}"
            ))),
            CodexDelivery::Indeterminate { detail } => {
                Err(RuntimeError::operation_indeterminate(detail.clone()))
            }
            CodexDelivery::Written | CodexDelivery::Interrupts { .. } => Err(
                RuntimeError::operation_indeterminate("输入未取得原生 Accepted 回执；未自动重发"),
            ),
        };
        let result = if accepted && current_source && submission.submitted_identity_unavailable {
            let detail = result
                .err()
                .map(|error| format!("；{error}"))
                .unwrap_or_default();
            Err(RuntimeError::after_delivery(format!(
                "原消息边界或 turn 身份不可确认；未猜测 submitted ID 或绑定请求设置{detail}"
            )))
        } else {
            result
        };
        if let Err(error) = &result {
            if !error.delivery_unknown() && !rejected_question_steer {
                self.session.send_queue.pause_after_stop();
            }
            if submission.kind != ExecutionCommandKind::Steer && !accepted {
                self.complete_failed_turn_observation(
                    if matches!(error, RuntimeError::Invalid(..)) {
                        velune_telemetry::Outcome::Failure
                    } else {
                        velune_telemetry::Outcome::Unknown
                    },
                    error,
                );
            }
        }
        let result = if accepted && let Some((conversation_id, id)) = submission.question.take() {
            let mark = self
                .mark_async_question_resolved(&conversation_id, &id)
                .map_err(|error| {
                    RuntimeError::after_delivery(format!("无法保存问题卡片状态（{error}）"))
                });
            result.and_then(|success| mark.map(|()| success))
        } else {
            result
        };
        Some(Self::with_unarchive_result(
            result,
            std::mem::replace(&mut submission.unarchive_result, Ok(())),
        ))
    }
}

impl NativeControls {
    pub(in crate::local) fn answer_pending(&self, id: &str) -> bool {
        self.operations.iter().any(|operation| {
            matches!(&operation.effect, Effect::Submission(submission)
                if submission.question.as_ref().is_some_and(|(_, question)| question == id))
        })
    }
}
