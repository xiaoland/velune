use super::*;

impl CoreRuntime {
    pub(in crate::local) fn prepare_with_selection(
        &mut self,
        snapshot: impl Into<browsing::HistorySnapshot>,
        selection: Option<&ModelSelection>,
        is_new: bool,
    ) -> Result<(), RuntimeError> {
        self.prepare_with_project(snapshot, selection, is_new, None)
    }
    pub(in crate::local) fn prepare_with_project(
        &mut self,
        snapshot: impl Into<browsing::HistorySnapshot>,
        selection: Option<&ModelSelection>,
        is_new: bool,
        project: Option<&Retained<NativeProject>>,
    ) -> Result<(), RuntimeError> {
        let start = if is_new {
            ConversationStart::New
        } else {
            ConversationStart::Resume
        };
        self.prepare_with_start(snapshot, selection, start, project)
    }

    pub(in crate::local) fn prepare_codex_fork_connection(
        &mut self,
        source: impl Into<browsing::HistorySnapshot>,
        selection: Option<&ModelSelection>,
    ) -> Result<(), RuntimeError> {
        self.prepare_with_start(source, selection, ConversationStart::ForkConnection, None)
    }

    fn prepare_with_start(
        &mut self,
        snapshot: impl Into<browsing::HistorySnapshot>,
        selection: Option<&ModelSelection>,
        start: ConversationStart,
        project: Option<&Retained<NativeProject>>,
    ) -> Result<(), RuntimeError> {
        let snapshot = snapshot.into();
        let cohub_resume = snapshot.cohub_resume.clone();
        let snapshot = snapshot.into_retained();
        let is_new = matches!(start, ConversationStart::New);
        self.ensure_work_ended()?;
        let conversation_id = snapshot.conversation.id.clone();
        let runtime_kind = self
            .resolve_runtime_address(&snapshot.conversation.runtime_id)
            .configured_instance()?
            .type_id;
        if runtime_kind.uses_acp_client() {
            let owner = self.telemetry.clone();
            telemetry::observe(owner.as_ref(), "harness.prepare", || {
                self.prepare_acp_snapshot(&snapshot, selection, is_new)
            })?;
            if !is_new {
                self.retain_resume_history(snapshot);
            }
            return Ok(());
        }
        if runtime_kind == RuntimeKind::Cohub {
            let owner = self.telemetry.clone();
            telemetry::observe(owner.as_ref(), "harness.prepare", || {
                self.prepare_cohub_snapshot(&snapshot, selection, is_new, project)
            })?;
            if !is_new {
                let mut retained = browsing::HistorySnapshot::from_retained(snapshot);
                retained.cohub_resume = cohub_resume;
                self.retain_resume_history(retained);
            }
            self.session.mark_native_project(project.is_some());
            self.session.model_selection = Some(selection.cloned());
            self.session.model_record_key = None;
            self.session.pending_native_fork = None;
            return Ok(());
        }
        if let Some(ModelSelection::Managed { model_record_key }) = selection {
            self.prepare_snapshot(&snapshot, model_record_key, start, project)?;
        } else {
            let native = match selection {
                Some(ModelSelection::Native {
                    provider_id,
                    model_id,
                }) => Some((provider_id.clone(), model_id.as_str())),
                _ => None,
            };
            let previous = self.owned_history_for_release()?;
            let previous_selection = self.session.model_selection.clone();
            let previous_window = self.session.history_window.take();
            let result = self.prepare_native_snapshot(&snapshot, native, start, project);
            if let Err(error) = result {
                let _ = self.shutdown_active();
                if let Some(snapshot) = previous {
                    self.session.set_history(snapshot);
                    self.session.history_window = previous_window;
                }
                self.session.model_selection = previous_selection;
                if matches!(&error, RuntimeError::Contract(failure) if failure.code == "control_held_elsewhere")
                {
                    self.control_held_elsewhere();
                }
                return Err(error);
            }
            self.session.history_window = previous_window;
        }
        if matches!(start, ConversationStart::Resume) && self.session.side.is_none() {
            self.retain_resume_history(snapshot);
        }
        self.session.mark_native_project(project.is_some());
        self.session.model_selection = Some(selection.cloned());
        self.session.model_record_key = match selection {
            Some(ModelSelection::Managed { model_record_key }) => Some(model_record_key.clone()),
            _ => None,
        };
        if is_new
            || self
                .session
                .pending_native_fork
                .as_ref()
                .is_some_and(|pending| pending.conversation_id() != conversation_id)
        {
            self.session.pending_native_fork = None;
        }
        if let Some(pending) = &self.session.pending_native_fork
            && pending.conversation_id() == conversation_id
            && let ActiveState::Native(session) = &mut self.session.active_state
        {
            session
                .restore_pending_fork(pending)
                .map_err(|error| RuntimeError::context("恢复待创建的会话分支", error))?;
        }
        Ok(())
    }

    fn prepare_native_snapshot(
        &mut self,
        snapshot: &Retained<ConversationSnapshot>,
        native: Option<(Option<String>, &str)>,
        start: ConversationStart,
        project: Option<&Retained<NativeProject>>,
    ) -> Result<(), RuntimeError> {
        let is_new = matches!(start, ConversationStart::New);
        self.resolve_runtime_address(&snapshot.conversation.runtime_id)
            .require_available()?;
        let runtime = self
            .resolve_runtime_address(&snapshot.conversation.runtime_id)
            .configured_instance()?
            .clone();
        let context = self.prepare_execution_context(&runtime)?;
        let cwd = snapshot.conversation.cwd.as_deref().map(Path::new);
        let resolved = context.resolve_launch(&runtime, cwd.filter(|_| is_new))?;
        if resolved.binary_version.is_none() {
            let binary = setting_path(&resolved, "binary")?;
            let node = setting_path_optional(&resolved, "nodeBinary");
            telemetry::observe(self.telemetry.as_ref(), "harness.version", || {
                velune_agent_runtime::version::check_version_at(
                    runtime.type_id,
                    &binary,
                    node.as_deref(),
                    &context.target,
                    context.os_home.as_deref(),
                    &context.environment_settings,
                )
            })
            .map_err(|error| RuntimeError::context("运行时版本检查", error))?;
        }
        let capture = self.capture_launched_session_execution(&runtime, &resolved)?;
        self.shutdown_active()?;
        let selection = native
            .as_ref()
            .map(|(provider_id, model_id)| ModelSelection::Native {
                provider_id: provider_id.clone(),
                model_id: (*model_id).to_owned(),
            });
        if runtime.type_id == RuntimeKind::Pi {
            let servers = self.collaboration_servers(&context.target);
            let uses_host_collaboration = !servers.is_empty();
            let mut config = pi_composition::PiUse::Native.configuration(&resolved, &context)?;
            config.mcp_servers = servers;
            config.model_compaction_reserves =
                pi_composition::pi_compaction_reserves(&runtime, None)?;
            let assembly = self.native_assembly_context(&runtime, cwd, selection.as_ref());
            config.session_resources = self.session_overlay(
                &runtime,
                &assembly,
                (!is_new).then_some(snapshot.conversation.id.as_str()),
                &context.target,
                &context.projection,
                None,
            )?;
            config.provider = native.as_ref().and_then(|(provider, _)| provider.clone());
            config.model = native.as_ref().map(|(_, model)| (*model).to_owned());
            self.install_execution(
                ActiveState::Pi(Box::new(pi::PiSession::new(config))),
                execution::SessionExecution::native(runtime)
                    .with_assembly(assembly)
                    .with_capture(capture)
                    .with_collaboration(uses_host_collaboration),
            );
            self.start_pi_for_session(cwd, (!is_new).then_some(snapshot), None)?;
            let side = self.session.side.is_some();
            let session = self.session.pi()?;
            if side {
                session.restore_context(snapshot);
            }
            self.sync_projection()?;
        } else {
            let servers = self.collaboration_servers(&context.target);
            let uses_host_collaboration = !servers.is_empty();
            let launch_health = context.launch_health.clone();
            let mut config = Self::native_config_at(&resolved, context, None)?;
            let uses_default_model = native.is_none();
            let auto_compaction = native
                .as_ref()
                .map(|(provider_id, model_id)| {
                    runtime.model_auto_compaction(&ModelSelection::Native {
                        provider_id: provider_id.clone(),
                        model_id: (*model_id).to_owned(),
                    })
                })
                .transpose()?
                .flatten();
            if runtime.type_id != RuntimeKind::DeepSeek {
                config.auto_compaction = auto_compaction.clone();
            }
            config.mcp_servers = servers;
            let assembly = self.native_assembly_context(&runtime, cwd, selection.as_ref());
            config.session_resources = self.session_overlay(
                &runtime,
                &assembly,
                Some(&snapshot.conversation.id),
                &config.execution,
                &config.projection_directory,
                Some(&config.agent_dir),
            )?;
            let mut session = telemetry::observe(self.telemetry.as_ref(), "harness.start", || {
                executable_health::connect_native_launch(
                    launch_health,
                    &runtime,
                    config,
                    resolved.binary_version,
                )
            })
            .map_err(|error| RuntimeError::context("原生运行时连接", error))?;
            if runtime.type_id == RuntimeKind::Codex166 && uses_default_model {
                session.set_default_model_auto_compactions(runtime.model_auto_compactions()?);
            }
            if let Some((provider_id, model_id)) = native {
                session
                    .select_native_model(Retained::from_parts(
                        (provider_id, model_id.to_owned()),
                        DataRetention::default(),
                    ))
                    .map_err(|error| RuntimeError::context("原生模型选择", error))?;
            }
            if matches!(start, ConversationStart::ForkConnection) {
            } else if is_new {
                if let Some(side) = &self.session.side {
                    session
                        .create_side_context(cwd, &runtime.id, &side.context)
                        .map_err(|error| RuntimeError::context("侧聊上下文创建", error))?;
                } else {
                    if let Some(context) = self.session.reference_context.take() {
                        session
                            .reference_context(context)
                            .map_err(|error| RuntimeError::context("编辑引用上下文", error))?;
                    }
                    match project {
                        Some(project) => session.create_in_project(cwd, &runtime.id, project),
                        None => session.create(cwd, &runtime.id),
                    }
                    .map_err(|error| RuntimeError::context("原生会话创建", error))?;
                }
            } else {
                let native_id = snapshot
                    .conversation
                    .id
                    .strip_prefix(&format!("{}:", runtime.id))
                    .ok_or_else(|| {
                        RuntimeError::invalid_conversation_id(
                            &snapshot.conversation.id,
                            &runtime.id,
                        )
                    })?;
                if self.session.side.is_some() {
                    session
                        .open_side(native_id, cwd, &runtime.id)
                        .map_err(|error| RuntimeError::context("侧聊打开", error))?;
                } else {
                    let continuity =
                        velune_agent_runtime::native::NativeResumeContext::from_snapshot(snapshot);
                    telemetry::observe(self.telemetry.as_ref(), "harness.resume", || {
                        session.open(native_id, cwd, &runtime.id, continuity)
                    })
                    .map_err(|error| RuntimeError::context("原生会话恢复", error))?;
                }
            }
            if runtime.type_id == RuntimeKind::DeepSeek {
                let auto_compaction = match session.dsh_current_model() {
                    Some((provider_id, model_id)) if uses_default_model => runtime
                        .model_auto_compaction(&ModelSelection::Native {
                            provider_id: Some(provider_id),
                            model_id,
                        })?,
                    _ => auto_compaction,
                };
                session.set_auto_compaction(auto_compaction);
            }
            self.install_execution(
                ActiveState::Native(Box::new(session)),
                execution::SessionExecution::native(runtime)
                    .with_assembly(assembly)
                    .with_capture(capture)
                    .with_collaboration(uses_host_collaboration),
            );
        }
        Ok(())
    }

    pub(in crate::local) fn native_config(
        &self,
        runtime: &RuntimeInstance,
        gateway: Option<GatewayInjection>,
    ) -> Result<NativeConfig, RuntimeError> {
        let context = self.prepare_execution_context(runtime)?;
        let resolved = context.resolve_launch(runtime, None)?;
        Self::native_config_at(&resolved, context, gateway)
    }

    pub(in crate::local) fn native_config_at(
        runtime: &RuntimeInstance,
        context: runtime_execution::ExecutionContext,
        gateway: Option<GatewayInjection>,
    ) -> Result<NativeConfig, RuntimeError> {
        let kind = NativeKind::of(runtime.type_id)
            .ok_or_else(|| RuntimeError::invalid("所选运行时不支持此原生操作"))?;
        Ok(NativeConfig {
            kind,
            binary: setting_path(runtime, "binary")?,
            node_binary: setting_path_optional(runtime, "nodeBinary"),
            agent_dir: context.agent_dir,
            resources_directory: context.resources,
            projection_directory: context.projection,
            execution: context.target,
            environment_settings: context.environment_settings,
            os_home: context.os_home,
            gateway,
            auto_compaction: None,
            mcp_servers: Vec::new(),
            session_agents: Vec::new(),
            session_resources: Default::default(),
        })
    }
}
