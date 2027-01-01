use super::*;

impl CoreRuntime {
    pub(super) fn install_pi_edit_launch(
        &mut self,
        edit: &mut PiEdit,
        state: ActiveState,
        launch: PiEditLaunch,
    ) -> Result<EditProgress, RuntimeError> {
        let PiEditLaunch {
            execution,
            prepared_resources,
        } = launch;
        self.install_execution(state, execution);
        if let Some(key) = prepared_resources {
            self.prepared_remote_resources.borrow_mut().insert(key);
        }
        self.session.model_selection = Some(edit.selection.clone());
        self.session.model_record_key = match &edit.selection {
            Some(crate::ModelSelection::Managed { model_record_key }) => {
                Some(model_record_key.clone())
            }
            _ => None,
        };
        let key = self.session.model_record_key.clone();
        let history = self
            .session
            .pi()?
            .begin_edit_history(&edit.runtime.id, key)
            .map_err(|error| RuntimeError::context("同步编辑来源", error))?;
        edit.phase = if edit.fallback_committed {
            Phase::History(history)
        } else {
            Phase::Source(history)
        };
        Ok(EditProgress::Waiting)
    }

    pub(super) fn capture_pi_edit_launch(
        &mut self,
        edit: &PiEdit,
        source: impl Into<browsing::HistorySnapshot>,
    ) -> Result<Launch, RuntimeError> {
        let source = source.into();
        let runtime = &edit.runtime;
        let (context, preparation) = self.execution_preparation(runtime)?;
        let resolved = context.resolve_launch(runtime, None)?;
        let checked_version = resolved.binary_version.is_some();
        let mut config =
            pi_composition::PiUse::HistoricalEdit.configuration(&resolved, &context)?;
        let managed_key = match &edit.selection {
            Some(crate::ModelSelection::Managed { model_record_key }) => {
                Some(model_record_key.as_str())
            }
            _ => None,
        };
        config.model_compaction_reserves =
            crate::local::pi_composition::pi_compaction_reserves(runtime, managed_key)?;
        config.mcp_servers = self.collaboration_servers(&context.target);
        config.working_dir = source.conversation.cwd.as_ref().map(PathBuf::from);
        let history_config = pi_composition::PiUse::History.configuration(&resolved, &context)?;
        let lane = self.lane_projection(&context.target, &context.projection);
        let assembly = match managed_key {
            Some(key) => self.assembly_context(runtime, config.working_dir.as_deref(), key),
            None => self.native_assembly_context(
                runtime,
                config.working_dir.as_deref(),
                edit.selection.as_ref(),
            ),
        };
        let overlay = self.overlay_plan(&assembly, Some(&edit.conversation_id))?;
        let managed = if let Some(crate::ModelSelection::Managed { model_record_key }) =
            &edit.selection
        {
            let gateway = edit
                .gateway
                .clone()
                .ok_or_else(|| RuntimeError::not_found("网关", &runtime.gateway_id))?;
            let pi_composition::PiManagedModel {
                physical_id,
                aliases,
                protocol,
            } = pi_composition::PiManagedModel::resolve(&gateway, model_record_key)?;
            config.provider = Some("velune".into());
            config.model = Some("auto".into());
            config.models_path = Some(context.target.join_path(&lane, Path::new("models.json")));
            config.selection_file = Some(
                context
                    .target
                    .join_path(&lane, Path::new("velune-selection.json")),
            );
            let launch = self.gateway_launch(
                runtime,
                gateway,
                aliases,
                Some(edit.conversation_id.clone()),
            );
            Some((launch, physical_id, model_record_key.clone(), protocol))
        } else {
            None
        };
        let capture = self.capture_launched_session_execution(runtime, &resolved)?;
        let runtime = runtime.clone();
        Ok(Box::new(move |state| {
            let prepared_resources = preparation.prepare()?;
            let location = pi_location::PiLocation::resolve_reference(
                &history_config,
                &runtime.id,
                &source.conversation.id,
            )?;
            config.session = Some(location.path().to_owned());
            if let Some(cwd) = &config.working_dir
                && !config
                    .execution
                    .is_directory(cwd)
                    .map_err(|error| RuntimeError::context("会话工作目录检查", error))?
            {
                return Err(RuntimeError::invalid(
                    "会话工作目录必须是执行机器上的已有目录",
                ));
            }
            if !checked_version {
                velune_agent_runtime::version::check_version_at(
                    RuntimeKind::Pi,
                    &config.binary,
                    config.node_binary.as_deref(),
                    &config.execution,
                    config.os_home.as_deref(),
                    &config.environment_settings,
                )
                .map_err(|error| RuntimeError::context("运行时版本检查", error))?;
            }
            let uses_host_collaboration = !config.mcp_servers.is_empty();
            let (execution, model_key) = if let Some((launch, physical, key, protocol)) = managed {
                let gateway = launch.start()?.via(&config.execution)?;
                config.gateway_token = Some(gateway.runner().token().into());
                materialize_models(&config, gateway.config(), gateway.endpoint(), protocol)?;
                write_selection_file(&config, &key, &physical)?;
                (
                    execution::SessionExecution::managed(runtime, gateway)
                        .with_capture(capture)
                        .with_collaboration(uses_host_collaboration),
                    Some(key),
                )
            } else {
                (
                    execution::SessionExecution::native(runtime)
                        .with_capture(capture)
                        .with_collaboration(uses_host_collaboration),
                    None,
                )
            };
            config
                .validate_sdk()
                .map_err(|error| RuntimeError::context("Pi SDK 检查", error))?;
            let execution = execution.with_assembly(assembly);
            config.session_resources = overlay.prepare(
                RuntimeKind::Pi,
                &config.execution,
                &context.projection,
                None,
            )?;
            let mut client = pi::Client::spawn(config.clone())
                .map_err(|error| RuntimeError::context("Pi 启动", error))?;
            let (_, readiness) = client
                .state()
                .map_err(|error| RuntimeError::context("Pi readiness", error))?;
            location.check_sdk_id(readiness["nativeSession"]["sessionId"].as_str())?;
            let mut projection = PiProjection::new(source.conversation.clone());
            projection.set_session_file(location.path());
            if let Some(snapshot) = &mut projection.snapshot {
                snapshot.model_record_key = model_key;
            }
            let mut pi = pi::PiSession::new(config);
            pi.start(client, projection);
            pi.restore_context(&source);
            *state = ActiveState::Pi(Box::new(pi));
            Ok(PiEditIoValue::Launch(Box::new(PiEditLaunch {
                execution,
                prepared_resources,
            })))
        }))
    }
}
