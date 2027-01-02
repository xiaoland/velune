use super::*;
use crate::local::model_selection::TurnPurpose;
use velune_agent_runtime::send_plan::SendPlan;

impl CoreRuntime {
    pub(crate) fn resume_turn(
        &mut self,
        runtime_id: &str,
        selection: Option<ModelSelection>,
        effort: Option<String>,
        permission_mode: Option<String>,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.resume_turn_inner(runtime_id, selection, effort, permission_mode, None)
    }

    pub(in crate::local) fn resume_turn_inner(
        &mut self,
        runtime_id: &str,
        selection: Option<ModelSelection>,
        effort: Option<String>,
        permission_mode: Option<String>,
        restart: Option<&restart_resume::Admission>,
    ) -> Result<SnapshotResult, RuntimeError> {
        if let Some(id) = self.session.conversation_id().map(str::to_owned) {
            self.require_detached_turn_connection(&id, false)?;
        }
        self.ensure_active(runtime_id)?;
        let snapshot = if restart.is_some() {
            self.conversation_head()
        } else {
            self.submission_context()
        }
        .ok_or_else(|| RuntimeError::invalid("conversation is not active"))?;
        self.check_head_handoff(&snapshot)?;
        Self::check_input_access(snapshot.input_access)?;
        let can_resume = if restart.is_some() {
            snapshot.native_can_resume
        } else {
            self.resumable(&self.session, &snapshot)
        };
        if !can_resume {
            return Err(RuntimeError::invalid("当前会话不能继续"));
        }
        let runtime = self
            .resolve_runtime_address(&snapshot.context_runtime_id)
            .require_available()?
            .into_execution()
            .0
            .instance()
            .clone();
        let options = self.resolve_resume_options(
            &runtime,
            &snapshot.conversation.id,
            selection.as_ref(),
            effort,
            permission_mode,
            if restart.is_some() {
                TurnPurpose::Restart
            } else {
                TurnPurpose::Start
            },
        )?;
        let selection = options.selection().cloned();
        if restart.is_none()
            && self.can_submit_native(
                execution_workers::ExecutionCommandKind::Resume,
                runtime_id,
                &selection,
            )
        {
            let plan = self.turn_send_plan(&options)?.plan;
            if matches!(plan, SendPlan::Write { .. }) {
                let input = pi::TurnInput {
                    text: String::new(),
                    effort: options.effort().map(str::to_owned),
                    permission_mode: options.permission_mode().map(str::to_owned),
                    images: Vec::new(),
                };
                self.enqueue_native_turn(
                    execution_workers::ExecutionCommandKind::Resume,
                    input,
                    &options,
                    plan,
                    None,
                )?;
                return self.snapshot_result();
            }
        }
        let message = match velune_agent_runtime::version::variant(runtime.type_id).resume {
            velune_agent_runtime::version::ResumeStrategy::Native => None,
            velune_agent_runtime::version::ResumeStrategy::Message(text) => {
                Some(super::attachments::PreparedMessage::text(text))
            }
            velune_agent_runtime::version::ResumeStrategy::Unsupported => {
                return Err(RuntimeError::invalid("此运行时不支持继续"));
            }
        };
        self.send_action_inner(
            Prompt {
                message,
                options,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
                codex_mode: None,
                submission_id: None,
            },
            restart,
        )
    }

    pub(crate) fn steer_turn(
        &mut self,
        turn: &ComposedTurn,
        target_runtime_id: Option<&str>,
        files: Option<&crate::local::attachments::StagedAttachments>,
    ) -> Result<SnapshotResult, RuntimeError> {
        self.steer_with_operation_id(turn, target_runtime_id, None, files)?;
        self.snapshot_result()
            .map_err(|error| RuntimeError::after_delivery(error))
    }

    pub(super) fn steer_with_operation_id(
        &mut self,
        turn: &ComposedTurn,
        target_runtime_id: Option<&str>,
        operation_id: Option<&str>,
        files: Option<&crate::local::attachments::StagedAttachments>,
    ) -> Result<(), RuntimeError> {
        let snapshot = self
            .submission_context()
            .ok_or_else(|| RuntimeError::invalid("当前会话不能插入消息"))?;
        self.check_steer_admission(&snapshot)?;
        let runtime = self.active_instance()?;
        let runtime_id = runtime.id.clone();
        let claude_control =
            runtime.type_id == RuntimeKind::ClaudeCode && turn.permission_mode.is_some();
        let agent = if let Some(id) = target_runtime_id {
            let address = self.resolve_runtime_address(id);
            if matches!(address, super::runtime_address::RuntimeAddress::Unknown(_)) {
                return Err(RuntimeError::invalid_message(format!(
                    "当前轮次不能切换运行时，且找不到所选代理，请重新选择代理或排队发送此消息（代理地址：{}）",
                    id.escape_debug()
                )));
            }
            let (target, agent) = address.require_available()?.into_execution();
            if target.instance().id != runtime_id
                || agent.as_ref().is_some_and(|agent| {
                    snapshot.settings.latest_runtime_id.as_deref() != Some(agent.id().as_str())
                })
            {
                let name = agent.as_ref().map_or_else(
                    || target.instance().name.clone(),
                    |agent| self.cohub_diagnostic_name(agent, None),
                );
                return Err(RuntimeError::invalid_message(format!(
                    "当前轮次不能切换至代理「{}」，请排队发送此消息（代理地址：{}）",
                    name,
                    id.escape_debug()
                )));
            }
            agent
        } else {
            None
        };
        let space = agent
            .as_ref()
            .map(|agent| {
                self.resolve_cohub_agent_space(
                    runtime,
                    agent,
                    Some(&snapshot.conversation.id),
                    None,
                )
            })
            .transpose()?;
        self.validate_permission_in_space(
            runtime,
            agent.as_ref(),
            space.as_deref(),
            turn.permission_mode.as_deref(),
        )?;
        if self.is_cohub_context() {
            self.cohub_control()?;
        }
        let selection = self.session.model_selection.clone().flatten();
        let message = self.prepare_active_turn_message(turn, files)?;
        message.require_content()?;
        let input = pi::TurnInput {
            text: message.text,
            effort: None,
            permission_mode: turn.permission_mode.clone(),
            images: message.images,
        };
        if matches!(&self.session.active_state, ActiveState::Native(native) if native.supports_command_port())
            && self
                .native_submission_ticket(execution_workers::ExecutionCommandKind::Steer)?
                .is_some()
        {
            return self.enqueue_native_steer(input, selection);
        }
        self.retire_native_settings_for_submission();
        if self.is_cohub_context() {
            return self.steer_cohub_prompt(
                &input,
                &message.cohub_files,
                operation_id,
                space.as_deref(),
                agent.as_ref(),
            );
        }
        if claude_control {
            return self.start_live_operation(LiveOperation::Steer, move |state| {
                state
                    .live_mut()
                    .ok_or_else(|| RuntimeError::invalid("当前会话不能插入消息"))?
                    .steer(&input)
                    .map_err(|error| RuntimeError::runtime_operation("插入消息", error))
            });
        }
        if matches!(self.session.active_state, ActiveState::Acp(_))
            && let Some(application) =
                self.native_submission_ticket(execution_workers::ExecutionCommandKind::Steer)?
            && let ActiveState::Acp(client) = &mut self.session.active_state
        {
            let receipt = client
                .steer_with_confirmation(&input)
                .map_err(|error| RuntimeError::context("插入消息", error))?;
            self.session.rpc_submission = Some(crate::local::rpc_submission::RpcSubmission {
                application,
                receipt,
                is_steer: true,
                selection: None,
                archive: None,
            });
            self.mark_execution_started(application);
            return Ok(());
        }
        if let Some(application) =
            self.execution_control_ticket(execution_workers::ExecutionCommandKind::Send)?
            && let ActiveState::Pi(pi) = &mut self.session.active_state
        {
            let native = pi
                .begin_submission_steer(&input)
                .map_err(|error| RuntimeError::runtime_operation("插入消息", error.into()))?;
            self.session.pi_submission = Some(editing::PiSubmission {
                application,
                native,
                is_steer: true,
                archive: None,
            });
            self.mark_execution_started(application);
            return Ok(());
        }
        self.session
            .active_state
            .live_mut()
            .ok_or_else(|| RuntimeError::invalid("当前会话不能插入消息"))?
            .steer(&input)
            .map_err(|error| RuntimeError::runtime_operation("插入消息", error))
    }

    pub(in crate::local) fn resumable(
        &self,
        session: &session::Session,
        head: &ConversationHead,
    ) -> bool {
        session.side.is_none()
            && Self::submission_admission(session, head).send.is_ok()
            && self
                .resolve_runtime_address(&head.context_runtime_id)
                .configured_instance()
                .is_ok_and(|runtime| {
                    self.runtime_execution_enabled(runtime)
                        && !matches!(
                            velune_agent_runtime::version::variant(runtime.type_id).resume,
                            velune_agent_runtime::version::ResumeStrategy::Unsupported
                        )
                })
            && !session.work_pending()
            && head.latest_user_message_id.is_some()
            && (session.send_queue.interrupted.is_some()
                || head.run_state == RunState::Failed
                || head.native_can_resume
                || matches!(
                    head.latest_user_turn_outcome,
                    Some(
                        crate::conversation::TurnOutcome::Cancelled
                            | crate::conversation::TurnOutcome::Failed
                    )
                ))
    }
}
