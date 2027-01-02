use super::*;

impl CoreRuntime {
    pub(super) fn mcp_send(
        &mut self,
        caller: &McpCaller,
        device: &str,
        submit: api::Submit,
        new_model: Option<crate::ModelSelection>,
    ) -> Result<(McpSubmission, Option<execution_workers::ExecutionTicket>)> {
        let attachments = submit.input.attachments.unwrap_or_default();
        if (submit.input.text.trim().is_empty() && attachments.is_empty())
            || submit.input.text.len() > 128 * 1024
            || attachments.len() > 32
        {
            return Err(invalid(
                "消息或附件至少提供一项。消息最多 128 KiB，附件最多 32 件",
            ));
        }
        let conversation = match &submit.target {
            api::Target::Existing { conversation_ref } => {
                let Object::Conversation(id) = target_on(device, conversation_ref)? else {
                    return Err(invalid("续发需要 conversation_ref"));
                };
                Some(id)
            }
            api::Target::New { .. } => None,
        };
        let attachments =
            self.mcp_attachment_paths(caller, device, conversation.as_deref(), &attachments)?;
        let options = submit.options.unwrap_or_default();
        let login = self.login_running();
        if login {
            return Err(busy());
        }
        let created = matches!(submit.target, api::Target::New { .. });
        let (id, runtime, source, selection) = match submit.target {
            api::Target::New {
                runtime_ref,
                cwd,
                project_ref,
            } => {
                let Object::Runtime(runtime) = target_on(device, &runtime_ref)? else {
                    return Err(invalid("新会话需要 runtime_ref"));
                };
                let selection = self.create_mcp_conversation(
                    caller,
                    &runtime,
                    cwd,
                    project_ref,
                    new_model,
                    Some(&options),
                )?;
                let id = self
                    .session
                    .conversation_id()
                    .ok_or_else(missing)?
                    .to_owned();
                let source = self
                    .session
                    .projected()
                    .ok_or_else(missing)?
                    .conversation
                    .runtime_id
                    .clone();
                (id, runtime, source, selection)
            }
            api::Target::Existing { conversation_ref } => {
                let Object::Conversation(id) = target_on(device, &conversation_ref)? else {
                    return Err(invalid("续发需要 conversation_ref"));
                };
                if !self.focus_existing(&id) {
                    return Err(missing());
                }
                if self.session.turn_running() || self.observe_current_external_turn() {
                    return Err(busy());
                }
                let view = self.session.projected().ok_or_else(missing)?;
                if !view.pending_interactions.is_empty()
                    || matches!(
                        view.run_state,
                        RunState::Running | RunState::Stopping | RunState::Elsewhere
                    )
                {
                    return Err(busy());
                }
                let (runtime, source, selection) =
                    self.mcp_existing_target(options.model.as_deref())?;
                (id, runtime, source, selection)
            }
        };
        let conv_ref = conversation_ref(device, &id);
        let codex_mode = options.collaboration_mode.map(|mode| {
            use velune_agent_runtime::native::CodexCollaborationMode as NativeMode;
            match mode {
                api::CollaborationMode::Default => NativeMode::Default,
                api::CollaborationMode::Plan => NativeMode::Plan,
            }
        });
        if !created
            && codex_mode.is_some()
            && self
                .resolve_runtime_address(&runtime)
                .require_available()
                .map_err(failure)?
                .into_execution()
                .0
                .instance()
                .type_id
                != RuntimeKind::Codex166
        {
            return Err(Error::new(
                Code::Unsupported,
                "此运行时不支持 Codex 协作模式",
            ));
        }
        let text = self.mcp_message_text(caller, submit.input.text);
        let result = self.mcp_dispatch(
            caller,
            device,
            crate::local::conversations::TurnRequest {
                question_id: None,
                submission_id: None,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::PublicApi,
                source_runtime_id: source,
                conversation_id: id,
                runtime_id: runtime,
                selection,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: options.ignore_daily_limit,
                    text,
                    effort: options.effort,
                    permission_mode: options.permission_mode,
                    attachments,
                },
            },
            codex_mode,
            submit.notify,
            created,
        );
        if created {
            result.map_err(|error| ledger::partial(conv_ref, error))
        } else {
            result
        }
    }

    pub(super) fn create_mcp_conversation(
        &mut self,
        caller: &McpCaller,
        runtime: &str,
        cwd: Option<String>,
        project_ref: Option<String>,
        model: Option<crate::ModelSelection>,
        options: Option<&api::Options>,
    ) -> Result<Option<crate::ModelSelection>> {
        self.focus_new();
        let (configured, _) = self
            .resolve_runtime_address(runtime)
            .require_available()
            .map_err(failure)?
            .into_execution();
        let instance = configured.instance();
        let cwd = cwd.or_else(|| {
            let local = caller.local_session()?;
            (project_ref.is_none() && self.same_access_path(caller, instance))
                .then(|| local.cwd.clone())
                .flatten()
        });
        let turn = crate::ComposedTurn {
            text: String::new(),
            effort: options.and_then(|options| options.effort.clone()),
            permission_mode: options.and_then(|options| options.permission_mode.clone()),
            attachments: vec![],
            ignore_daily_limit: false,
        };
        let selection = self
            .resolve_turn_request(
                runtime,
                velune_application_api::LocalConversation::LEGACY_NEW_CONVERSATION_ID,
                model.as_ref(),
                &turn,
            )
            .map_err(failure)?
            .selection()
            .cloned();
        if options.is_some_and(|options| options.collaboration_mode.is_some())
            && instance.type_id != RuntimeKind::Codex166
        {
            return Err(Error::new(
                Code::Unsupported,
                "此运行时不支持 Codex 协作模式",
            ));
        }
        self.create_conversation_target(runtime, cwd, project_ref, selection.clone())
            .map_err(failure)?;
        self.record_new_conversation_initiator(velune_conversation::ConversationInitiator::Agent)
            .map_err(failure)?;
        Ok(selection)
    }

    pub(super) fn mcp_existing_target(
        &mut self,
        model: Option<&str>,
    ) -> Result<(String, String, Option<crate::ModelSelection>)> {
        let view = self.session.projected().ok_or_else(missing)?;
        let runtime = view.context_runtime_id.clone();
        let source = self
            .session
            .logical_projection
            .as_ref()
            .map(|projection| projection.origin.runtime_id.clone())
            .unwrap_or_else(|| view.conversation.runtime_id.clone());
        let selection = if let Some(name) = model {
            Some(self.collaboration_model(&runtime, name)?)
        } else {
            None
        };
        Ok((runtime, source, selection))
    }

    pub(super) fn mcp_message_text(&self, caller: &McpCaller, text: String) -> String {
        if let Some(local) = caller.local_session() {
            let name = self
                .resolve_runtime_address(&local.runtime_id)
                .configured_instance()
                .map(|runtime| runtime.name.as_str())
                .unwrap_or("Velune");
            velune_conversation::agent_message::compose(
                &text,
                &velune_conversation::agent_message::Sender {
                    runtime_name: name.into(),
                    title: local.title.clone(),
                    conversation_id: local.conversation_id.clone(),
                },
            )
        } else {
            text
        }
    }

    pub(super) fn bind_mcp_turn(&mut self, id_of_turn: &str, resume_target: Option<Vec<u8>>) {
        let previous_activity = self
            .session
            .projected()
            .and_then(|s| s.executions.current.as_ref())
            .map(|a| a.id.clone());
        self.session.mcp_turn = Some(BoundTurn {
            id: id_of_turn.into(),
            previous_activity,
            activity: None,
            interactions: Default::default(),
            awaiting_acceptance: true,
            resume_target,
        });
    }

    fn mcp_dispatch(
        &mut self,
        caller: &McpCaller,
        device: &str,
        request: crate::local::conversations::TurnRequest,
        codex_mode: Option<velune_agent_runtime::native::CodexCollaborationMode>,
        notify: bool,
        created: bool,
    ) -> Result<(McpSubmission, Option<execution_workers::ExecutionTicket>)> {
        let id = request.conversation_id.clone();
        let id = id.as_str();
        let id_of_turn = ledger::identity()?;
        let wake = notify.then(|| self.wake_conversation(caller)).flatten();
        let delivery = if wake.is_some() {
            api::Delivery::LocalWake
        } else {
            api::Delivery::Pull
        };
        self.ledger().begin_turn(ledger::NewTurn {
            id: &id_of_turn,
            conversation: id,
            principal: &caller.principal,
            notify,
            wake_conversation: wake,
            first_turn_runtime: created.then_some(request.runtime_id.as_str()),
            state: "sending",
        })?;
        let resume_target = (!caller.is_remote())
            .then(|| self.resume_target(&request.runtime_id))
            .flatten();
        self.bind_mcp_turn(&id_of_turn, resume_target);
        self.dispatch_bound_turn(device, request, codex_mode, created, id_of_turn, delivery)
    }

    pub(super) fn dispatch_bound_turn(
        &mut self,
        device: &str,
        request: crate::local::conversations::TurnRequest,
        codex_mode: Option<velune_agent_runtime::native::CodexCollaborationMode>,
        created: bool,
        id_of_turn: String,
        delivery: api::Delivery,
    ) -> Result<(McpSubmission, Option<execution_workers::ExecutionTicket>)> {
        let id = request.conversation_id.as_str();
        let submission = McpSubmission {
            conversation: id.into(),
            turn: id_of_turn.clone(),
            created,
            accepted: json!({
                "conversation_ref": conversation_ref(device, id), "turn_id": id_of_turn,
                "turn_ref": turn_ref(device, id, &id_of_turn),
                "state": "accepted", "delivery": delivery,
            }),
        };
        let (result, ticket, _) =
            self.dispatch_send(|core| core.send_mcp_turn(request, codex_mode));
        if ticket.is_none() {
            self.settle_mcp_submission(&submission, result.map(|_| ()))?;
        }
        Ok((submission, ticket))
    }

    pub(super) fn accept_mcp_turn(&mut self, turn: &str) -> Result<()> {
        if self.ledger().turn(turn)?.state == "sending" {
            self.ledger().turn_state(turn, "accepted", &[])?;
        }
        self.observe_mcp_turn();
        // A question may have arrived before the send acknowledgement.
        self.collaboration.events.send_modify(|_| {});
        Ok(())
    }

    pub(super) fn settle_mcp_submission(
        &mut self,
        submission: &McpSubmission,
        result: std::result::Result<(), RuntimeError>,
    ) -> Result {
        let turn = &submission.turn;
        if let Some(bound) = self
            .session
            .mcp_turn
            .as_mut()
            .filter(|bound| &bound.id == turn)
        {
            bound.awaiting_acceptance = false;
        }
        match result {
            Err(error) if !error.delivery_accepted() => {
                let mut error = failure(error);
                if error.code != Code::OutcomeUnknown {
                    if self
                        .session
                        .mcp_turn
                        .as_ref()
                        .is_some_and(|bound| &bound.id == turn)
                    {
                        self.finish_mcp_turn(api::TerminalState::Failed, &[], Some(&error))
                            .map_err(|_| ledger::unknown())?;
                    } else {
                        self.record_mcp_fact(
                            turn,
                            Fact::Failed {
                                messages: &[],
                                plan: None,
                                error: Some(&error),
                                diagnostics: &[],
                            },
                        )?;
                    }
                    return Err(error);
                }
                if self.ledger().turn(turn)?.state == "sending" {
                    self.ledger()
                        .turn_state(turn, "outcome_unknown", &[])
                        .map_err(|_| ledger::unknown())?;
                }
                error.details.get_or_insert_with(|| json!({}))["turn_ref"] =
                    submission.accepted["turn_ref"].clone();
                return Err(error);
            }
            _ => {
                self.accept_mcp_turn(turn)?;
            }
        }
        Ok(submission.accepted.clone())
    }
}
