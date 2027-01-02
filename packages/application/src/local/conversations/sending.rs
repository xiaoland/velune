use super::*;

#[cfg(test)]
mod tests;
use crate::local::attachments::StagedAttachments;
use crate::local::model_selection::TurnOptions;
use velune_agent_runtime::probe::ProbeCancellation;
use velune_agent_runtime::{
    cohub::CohubPromptKind,
    send_plan::{PreviousSelection, RelaunchCause, SendHold, SendPlan, SendSettings},
};

mod prompt;

pub(in crate::local) struct TurnSendPlan {
    pub(in crate::local) plan: SendPlan,
    prepare_execution: bool,
    pub(in crate::local) native_later: bool,
}

enum SendTarget {
    Selected,
    Current,
    EditedFork(Box<TurnOptions>),
    Mcp(Option<velune_agent_runtime::native::CodexCollaborationMode>),
}

fn may_continue_in_runtime(current_only: bool, same_runtime: bool, explicit_model: bool) -> bool {
    !current_only && (!same_runtime || explicit_model)
}

fn user_message_ids(
    snapshot: &crate::conversation::ConversationSnapshot,
) -> impl Iterator<Item = &str> {
    snapshot
        .messages
        .iter()
        .rev()
        .filter(|message| message.role == crate::conversation::MessageRole::User)
        .map(|message| message.id.as_str())
}

impl CoreRuntime {
    pub(in crate::local) fn check_submission_cancelled(
        &self,
        conversation_id: &str,
    ) -> Result<(), RuntimeError> {
        Self::verify_submission_cancellation(
            self.submission_cancellation
                .as_ref()
                .filter(|(id, _)| id == conversation_id)
                .map(|(_, cancelled)| cancelled),
        )
    }

    pub(crate) fn verify_submission_cancellation(
        cancelled: Option<&ProbeCancellation>,
    ) -> Result<(), RuntimeError> {
        if cancelled.is_some_and(|flag| flag.is_cancelled()) {
            let failure = crate::Failure::invalid("发送已取消，消息尚未交给运行时")
                .with_code("submission_cancelled");
            return Err(RuntimeError::from(failure));
        }
        Ok(())
    }

    pub(crate) fn send_turn(
        &mut self,
        request: TurnRequest,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.send_turn_with_files(request, None)
    }

    pub(crate) fn send_turn_with_files(
        &mut self,
        request: TurnRequest,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.send_owned_turn(request, SendTarget::Selected, files)
    }

    pub(in crate::local) fn send_edited_fork_turn(
        &mut self,
        request: TurnRequest,
        options: TurnOptions,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.send_owned_turn(request, SendTarget::EditedFork(Box::new(options)), files)
    }

    fn send_owned_turn(
        &mut self,
        mut request: TurnRequest,
        target: SendTarget,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let question = request.question_id.clone();
        let conversation_id = request.conversation_id.clone();
        if let Some(id) = question.as_deref() {
            if self.async_question_answer_pending(id) {
                return Err(RuntimeError::busy());
            }
            if self.question_delivery_unknown(&conversation_id, id) {
                return Err(RuntimeError::invalid("消息送达结果未知"));
            }
        }
        // Reuse the receiver's durable identity through unknown outcomes or a
        // restart. A known rejection permits a new attempt on the next submit.
        if question.is_some()
            && let Some(id) = request.submission_id.as_deref()
        {
            request.submission_id = Some(self.next_question_submission_id(id)?);
        }
        if matches!(target, SendTarget::Selected)
            && let Some(result) = self.submit_to_external_queue(&request)?
        {
            return self.finish_message_question(Ok(result), &conversation_id, question.as_deref());
        }
        // An answer uses the delivery choices of an ordinary message. Prefer
        // inserting into the current turn when that operation is available.
        let insert = question.is_some()
            && self
                .submission_context()
                .is_some_and(|head| Self::submission_admission(&self.session, &head).can_steer);
        if insert {
            self.check_submission_cancelled(&request.conversation_id)?;
            let queue_id = self.queue_after_work(request, files);
            self.steer_queued_turn(&queue_id, files)?;
            let receipt = if self
                .question_queue_delivery(
                    &conversation_id,
                    question.as_deref().expect("question insertion"),
                )
                .is_some()
            {
                crate::SubmissionReceipt::Queued { queue_id }
            } else {
                crate::SubmissionReceipt::Sending
            };
            return self.accepted_submission_result(receipt);
        }
        let result = self.send_to_target(&mut request, target, None, files);
        self.update_send_control(&result);
        match result {
            Err(RuntimeError::OutstandingWork(_)) => {
                self.check_submission_cancelled(&request.conversation_id)?;
                let queue_id = self.queue_after_work(request, files);
                self.accepted_submission_result(crate::SubmissionReceipt::Queued { queue_id })
            }
            result => {
                let result = result.map(|mut result| {
                    result.submission_receipt = Some(crate::SubmissionReceipt::Sending);
                    result
                });
                self.finish_message_question(result, &conversation_id, question.as_deref())
            }
        }
    }

    fn next_question_submission_id(&self, base: &str) -> Result<String, RuntimeError> {
        let Some(target) = self.control_target()? else {
            return Ok(base.to_owned());
        };
        if !matches!(
            target.probe,
            velune_agent_runtime::control::Probe::CodexQueue
        ) {
            return Ok(base.to_owned());
        }
        let mut id = base.to_owned();
        for attempt in 1.. {
            match velune_agent_runtime::native::previous_external_submission(&target, &id) {
                Err(error) if error.code() == "external_queue_rejected" => {
                    id = format!("{base}:{attempt}");
                }
                _ => return Ok(id),
            }
        }
        unreachable!("unbounded attempt sequence")
    }

    fn finish_message_question(
        &mut self,
        result: Result<SnapshotResult, RuntimeError>,
        conversation_id: &str,
        question: Option<&str>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let Some(id) = question else { return result };
        if self.defer_async_question_mark(conversation_id, id) {
            return result;
        }
        if result.is_ok()
            || result
                .as_ref()
                .is_err_and(|error| error.delivery_accepted())
        {
            self.mark_async_question_resolved(conversation_id, id)
                .map_err(RuntimeError::after_delivery)?;
            if let Ok(mut result) = result {
                result.snapshot = self
                    .snapshot_result()
                    .map_err(RuntimeError::after_delivery)?
                    .snapshot;
                return Ok(result);
            }
        }
        result
    }

    pub(in crate::local) fn send_mcp_turn(
        &mut self,
        mut request: TurnRequest,
        codex_mode: Option<velune_agent_runtime::native::CodexCollaborationMode>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let result = self.send_to_target(&mut request, SendTarget::Mcp(codex_mode), None, None);
        self.update_send_control(&result);
        result
    }

    pub(crate) fn send_current_turn(
        &mut self,
        source_runtime_id: String,
        conversation_id: String,
        turn: ComposedTurn,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let source_runtime_id = self
            .conversation_source_address(&source_runtime_id, &conversation_id)?
            .source_runtime_id;
        if self.session.side.is_some()
            || self.session.unsubmitted_draft.is_some()
            || (self.session.projected().is_some()
                && !self.addresses_source(&source_runtime_id, &conversation_id))
        {
            return Err(RuntimeError::invalid("会话来源与共享身份不匹配"));
        }
        if let Some(runtime_id) = self
            .session
            .projected()
            .map(|view| view.context_runtime_id.clone())
            && let Some(result) = self.submit_to_external_queue(&TurnRequest {
                question_id: None,
                submission_id: None,
                cohub_source: Default::default(),
                source_runtime_id: source_runtime_id.clone(),
                conversation_id: conversation_id.clone(),
                runtime_id,
                selection: None,
                turn: turn.clone(),
            })?
        {
            return Ok(result);
        }
        if self.session.active_state.live().is_none()
            && (self.observe_current_external_turn()
                || self
                    .session
                    .projected()
                    .is_some_and(|view| view.run_state == RunState::Elsewhere))
        {
            return Err(RuntimeError::invalid("另一个运行时进程正在执行此会话"));
        }
        let runtime_id = self
            .session
            .projected()
            .ok_or_else(|| RuntimeError::invalid("会话执行尚未准备"))?
            .context_runtime_id
            .clone();
        let result = self.send_to_target(
            &mut TurnRequest {
                question_id: None,
                submission_id: None,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
                source_runtime_id,
                conversation_id,
                runtime_id,
                selection: None,
                turn,
            },
            SendTarget::Current,
            None,
            files,
        );
        self.update_send_control(&result);
        result
    }

    pub(in crate::local) fn history_send_selection(
        &self,
        runtime_id: &str,
    ) -> Result<Option<Option<ModelSelection>>, RuntimeError> {
        let head = self.conversation_head();
        let settings = head.as_ref().and_then(|head| {
            head.settings
                .composer_settings(runtime_id)
                .into_iter()
                .rev()
                .find(|settings| settings.model.is_some() || settings.model_selection.is_some())
        });
        if let Some(settings) = settings {
            if let Some(selection @ ModelSelection::Managed { .. }) =
                settings.model_selection.clone()
            {
                return Ok(Some(Some(selection)));
            }
            if let Some(selection @ ModelSelection::Native { .. }) =
                settings.model_selection.clone()
            {
                let runtime = self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance()?;
                // Cohub requires the model ID in its explicit conversation address.
                return Ok(Some(
                    (runtime.type_id == RuntimeKind::Cohub).then_some(selection),
                ));
            }
            if settings.model_provider.as_deref() == Some("velune") {
                if let Some(model_record_key) = &self.session.model_record_key {
                    return Ok(Some(Some(ModelSelection::Managed {
                        model_record_key: model_record_key.clone(),
                    })));
                }
                let runtime = self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance()?;
                return Ok(self
                    .confirmed_gateway_history_model(runtime, &settings)
                    .map(Some));
            }
            return Ok(Some(None));
        }
        if let Some(model_record_key) = &self.session.model_record_key {
            return Ok(Some(Some(ModelSelection::Managed {
                model_record_key: model_record_key.clone(),
            })));
        }
        Ok(Some(None))
    }

    pub(in crate::local) fn following_model_selection(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        selection: Option<&ModelSelection>,
    ) -> Result<Option<ModelSelection>, RuntimeError> {
        if selection.is_some()
            || self
                .session
                .unsubmitted_draft
                .as_ref()
                .is_some_and(|draft| {
                    draft.public_id == conversation_id || draft.native_id == conversation_id
                })
            || velune_application_api::LocalConversation::of(conversation_id).is_some()
            || self.conversation_head().is_none_or(|head| {
                head.conversation.id != conversation_id || head.context_runtime_id != runtime_id
            })
        {
            return Ok(selection.cloned());
        }
        if let Some(selection) = &self.session.model_selection
            && self.session.execution_runtime_id() == Some(runtime_id)
        {
            return Ok(selection.clone());
        }
        self.history_send_selection(runtime_id)?.ok_or_else(|| {
            RuntimeError::from(
                crate::Failure::new(
                    crate::FailureClass::Stale,
                    "无法确认此会话的模型来源，请在执行配置中选一个模型再发送",
                )
                .with_code("session_model_unconfirmed"),
            )
        })
    }

    fn update_send_control(&mut self, result: &Result<SnapshotResult, RuntimeError>) {
        if matches!(result, Err(RuntimeError::Contract(failure)) if failure.code == "control_held_elsewhere")
        {
            self.control_held_elsewhere();
        } else if result.is_err()
            && let Ok(Some(target)) = self.control_target()
        {
            self.control_observations.invalidate(&target);
        }
    }

    pub(in crate::local) fn send_and_restore(
        &mut self,
        request: &mut TurnRequest,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.send_to_target(request, SendTarget::Selected, None, files)
    }

    pub(crate) fn send_prepared_handoff(
        &mut self,
        mut request: TurnRequest,
        context: &super::continuation_io::PreparedContext,
        work_id: &str,
        queued_message_id: Option<&str>,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let queued = self.take_prepared_queue_turn(work_id, &mut request, queued_message_id)?;
        let previous = self.prepared_handoff_work_id.replace(work_id.to_owned());
        let result = self.send_to_target(&mut request, SendTarget::Selected, Some(context), files);
        self.prepared_handoff_work_id = previous;
        self.finish_prepared_queue_turn(
            queued,
            request.turn.effort.as_ref(),
            result.as_ref().map(|_| ()),
        );
        let accepted = self.started_send_ticket().is_none()
            && (result.is_ok()
                || result
                    .as_ref()
                    .is_err_and(|error| error.delivery_accepted()));
        let withdrawn = self
            .submission_cancellation
            .as_ref()
            .is_some_and(|(id, flag)| id == &request.conversation_id && flag.is_cancelled());
        if accepted && withdrawn {
            self.session.send_queue.pause_after_stop();
            if self.turn_running() {
                let _ = self.cancel(&request.runtime_id);
            }
        }
        self.update_send_control(&result);
        match result {
            Err(RuntimeError::OutstandingWork(_)) => Err(RuntimeError::invalid(
                "来源仍有子 Agent 工作，未创建目标会话；请等待后重新准备摘要",
            )),
            result => result,
        }
    }

    fn send_to_target(
        &mut self,
        request: &mut TurnRequest,
        target: SendTarget,
        prepared_context: Option<&super::continuation_io::PreparedContext>,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let addressed = request.runtime_id.clone();
        let (runtime, agent) = self
            .resolve_runtime_address(&addressed)
            .require_available()?
            .into_execution();
        let runtime = runtime.instance().clone();
        if runtime.type_id == RuntimeKind::Devin {
            self.supersede_mcp_resume(&request.conversation_id)?;
        }
        self.supersede_restart_resume(&request.conversation_id);
        let previous = self.session.send_queue.begin_dispatch();
        request.runtime_id = runtime.id.clone();
        self.session.claude_pending_origin = Some(super::super::claude_submission::ClaudeOrigin {
            turn: request.turn.clone(),
            files: files.cloned(),
        });
        let result =
            self.send_requested_turn(request, &runtime, agent, target, prepared_context, files);
        self.session.claude_pending_origin = None;
        request.runtime_id = addressed;
        self.session.send_queue.end_dispatch(previous);
        result
    }

    pub(in crate::local) fn addresses_source(
        &self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> bool {
        if let Some(draft) = &self.session.unsubmitted_draft
            && draft.public_id == conversation_id
            && draft.original_runtime_id == runtime_id
        {
            return true;
        }
        self.session
            .logical_projection
            .as_ref()
            .map(|projection| &projection.origin)
            .or_else(|| {
                self.session
                    .projected()
                    .map(|snapshot| &snapshot.conversation)
            })
            .is_some_and(|source| source.id == conversation_id && source.runtime_id == runtime_id)
    }

    fn send_requested_turn(
        &mut self,
        request: &mut TurnRequest,
        runtime: &RuntimeInstance,
        agent: Option<velune_application_api::CohubAgent>,
        target: SendTarget,
        prepared_context: Option<&super::continuation_io::PreparedContext>,
        files: Option<&StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.check_submission_cancelled(&request.conversation_id)?;
        self.require_detached_turn_connection(&request.conversation_id, false)?;
        let source_runtime_id = request.source_runtime_id.as_str();
        let runtime_id = request.runtime_id.as_str();
        let conversation_id = request.conversation_id.as_str();
        let current_only = matches!(&target, SendTarget::Current);
        let explicit_model_switch = match &target {
            SendTarget::EditedFork(options) => options.explicitly_selected_model(),
            _ => request.selection.is_some() && !current_only,
        };
        let codex_mode = match &target {
            SendTarget::Mcp(mode) => *mode,
            _ => None,
        };
        let source_address =
            self.conversation_source_address(source_runtime_id, conversation_id)?;
        if !self.addresses_source(&source_address.source_runtime_id, conversation_id) {
            return Err(RuntimeError::invalid(
                "会话来源与共享身份不匹配，或执行尚未准备",
            ));
        }
        let wait = {
            let context = self
                .submission_context()
                .ok_or_else(|| RuntimeError::invalid("conversation is not active"))?;
            self.check_head_handoff(&context)?;
            Self::check_input_access(context.input_access)?;
            let admission = Self::submission_admission(&self.session, &context);
            let wait = matches!(target, SendTarget::Selected)
                && prepared_context.is_none()
                && admission.offer_queue;
            if !wait {
                admission.send.map_err(RuntimeError::invalid)?;
            }
            wait
        };
        let options = match target {
            SendTarget::EditedFork(options) => *options,
            _ => self.resolve_sending_options(
                runtime,
                agent,
                conversation_id,
                request.selection.as_ref(),
                &request.turn,
            )?,
        };
        let selection = options.selection().cloned();
        if wait {
            if request.turn.text.trim().is_empty() && request.turn.attachments.is_empty() {
                return Err(RuntimeError::invalid("请输入消息正文"));
            }
            return Err(RuntimeError::outstanding_work());
        }
        let message = self.deliver_turn_message(runtime, conversation_id, &request.turn, files)?;
        message.require_content()?;
        if prepared_context.is_none()
            && codex_mode.is_none()
            && request.turn.attachments.is_empty()
            && self.can_submit_native(
                execution_workers::ExecutionCommandKind::Send,
                runtime_id,
                &selection,
            )
        {
            let plan = self.turn_send_plan(&options)?.plan;
            if matches!(plan, SendPlan::Write { .. }) {
                let input = pi::TurnInput {
                    text: message.text,
                    effort: options.effort().map(str::to_owned),
                    permission_mode: options.permission_mode().map(str::to_owned),
                    images: Vec::new(),
                };
                self.enqueue_native_turn(
                    execution_workers::ExecutionCommandKind::Send,
                    input,
                    &options,
                    plan,
                    None,
                )?;
                return self.snapshot_result();
            }
        }
        let prompt = Prompt {
            message: Some(message),
            options,
            cohub_source: request.cohub_source,
            codex_mode,
            submission_id: request.submission_id.clone(),
        };
        let source = self
            .session
            .projected()
            .expect("validated conversation")
            .conversation
            .clone();
        let same_runtime = source.runtime_id == runtime_id;
        let unsubmitted = self
            .session
            .unsubmitted_draft
            .as_ref()
            .is_some_and(|draft| {
                draft.native_id == source.id && draft.runtime_id == source.runtime_id
            });
        if unsubmitted {
            let supports_unpersisted_draft = velune_agent_runtime::version::variant(
                self.resolve_runtime_address(&source.runtime_id)
                    .configured_instance()?
                    .type_id,
            )
            .persists_on_first_turn;
            let needs_new_target = supports_unpersisted_draft
                && (!same_runtime
                    || matches!(self.session.active_state, ActiveState::History(_))
                    || self.session.model_selection.as_ref() != Some(&selection));
            if needs_new_target {
                self.replace_unsubmitted_target(runtime_id, selection.as_ref())?;
            }
            self.commit_unsubmitted_alias()?;
            if needs_new_target {
                return self.send_action(prompt);
            }
        }
        let changes_provider = !unsubmitted
            && same_runtime
            && selection.is_some()
            && runtime.type_id == RuntimeKind::Codex166
            && {
                let native_id = source
                    .id
                    .strip_prefix(&format!("{runtime_id}:"))
                    .ok_or_else(|| RuntimeError::invalid("Codex 会话身份无效"))?;
                !velune_agent_runtime::native::resume_provider_matches(
                    &self.history_config(runtime)?,
                    native_id,
                    selection.as_ref(),
                    source.cwd.as_deref(),
                )
                .map_err(|error| RuntimeError::context("检查 Codex 提供商切换", error))?
            };
        if !same_runtime || changes_provider {
            if !may_continue_in_runtime(current_only, same_runtime, explicit_model_switch) {
                return Err(RuntimeError::invalid(
                    "执行配置与当前会话不一致，请重新选择「沿用当前」再发送",
                ));
            }
            self.ensure_work_ended()?;
            return self.continue_in_runtime(prompt, prepared_context);
        }
        self.send_action(prompt)
    }

    pub(in crate::local) fn turn_send_plan(
        &self,
        options: &TurnOptions,
    ) -> Result<TurnSendPlan, RuntimeError> {
        let runtime = options.runtime();
        let selection = options.selection();
        let auto_compactions = runtime.model_auto_compactions()?;
        let settings = SendSettings {
            preparation_changed: self.session.execution_runtime_id() != Some(runtime.id.as_str())
                || self.session.configuration_changed
                || self.model_changes_resources(runtime, selection),
            selection,
            previous_selection: match &self.session.model_selection {
                None => PreviousSelection::Unknown,
                Some(selection) => PreviousSelection::observed(selection.as_ref()),
            },
            auto_compactions: &auto_compactions,
            effort: options.effort(),
            permission_mode: options.permission_mode(),
        };
        let live = self.session.active_state.live();
        let plan = live.map_or(SendPlan::Launch, |live| live.send_plan(&settings));
        let prepare_execution = match plan {
            SendPlan::Launch => live.is_none_or(LiveConversation::connection_closed),
            SendPlan::Relaunch {
                cause: RelaunchCause::PreparationChanged,
            } => true,
            _ => false,
        };
        let native_later = matches!(&self.session.active_state,
            ActiveState::Native(native) if native.can_queue_claude_later(&settings));
        Ok(TurnSendPlan {
            plan,
            prepare_execution,
            native_later,
        })
    }

    pub(in crate::local) fn send_action(
        &mut self,
        prompt: Prompt,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.send_action_inner(prompt, None)
    }

    pub(in crate::local) fn send_action_inner(
        &mut self,
        prompt: Prompt,
        restart: Option<&restart_resume::Admission>,
    ) -> Result<SnapshotResult, RuntimeError> {
        let previous = self
            .session
            .turn_observation
            .as_ref()
            .map(|op| op.operation_id.clone());
        let dispatching = self.session.send_queue.begin_dispatch();
        let result = self.send_prompt(prompt, restart);
        self.session.send_queue.end_dispatch(dispatching);
        if result
            .as_ref()
            .is_err_and(|error| !error.delivery_accepted())
        {
            self.session.transcript_projection.withdraw_request();
            if self
                .session
                .turn_observation
                .as_ref()
                .map(|op| &op.operation_id)
                != previous.as_ref()
            {
                self.complete_turn_observation(velune_telemetry::Outcome::Failure);
            }
        } else if !self.turn_running() && self.started_execution_ticket().is_none() {
            let failed = self
                .session
                .projected()
                .is_some_and(|view| view.run_state == RunState::Failed);
            self.complete_turn_observation(if failed {
                velune_telemetry::Outcome::Failure
            } else {
                velune_telemetry::Outcome::Success
            });
        }
        result
    }

    pub(in crate::local) fn release_failed_cohub_send(&mut self) {
        if matches!(&self.session.active_state,
            ActiveState::Cohub(session) if session.connection_failed())
            && let Err(error) = self.invalidate_execution()
        {
            tracing::warn!(target: "velune_application", event = "cohub_connection_cleanup_failed", detail = %error);
        }
    }

    fn request_turn_settings_with_selection(
        &mut self,
        runtime_id: &str,
        input: &pi::TurnInput,
        selection: Option<ModelSelection>,
    ) {
        let model = selection
            .as_ref()
            .and_then(|selection| self.turn_model_name(runtime_id, selection));
        let settings = crate::conversation::TurnSettings {
            runtime_id: Some(runtime_id.to_owned()),
            model,
            effort: input.effort.clone(),
            permission_mode: input.permission_mode.clone(),
            model_provider: None,
            model_selection: selection,
        };
        self.session.transcript_projection.request(settings);
    }
}
