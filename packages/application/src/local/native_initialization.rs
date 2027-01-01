use super::*;
use velune_agent_runtime::{
    creation::{DataRetention, Retained},
    probe::ProbeBudget,
};

impl CoreRuntime {
    pub(super) fn initialize_native_conversation(
        &mut self,
        runtime: RuntimeInstance,
        cwd: Option<String>,
        selection: Option<crate::ModelSelection>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        self.validate_model_selection(&runtime, selection.as_ref())?;
        let cwd = cwd.map(PathBuf::from);
        let context = self.read_execution_context(&runtime)?;
        if cwd
            .as_ref()
            .is_some_and(|cwd| context.target.validate_path(cwd).is_err())
        {
            return Err(RuntimeError::invalid("会话工作目录必须为绝对路径"));
        }
        let deepseek = runtime.type_id == RuntimeKind::DeepSeek;
        let home_lookup =
            (deepseek && cwd.is_none() && context.os_home.is_none() && !context.target.is_local())
                .then(|| self.remote_home_read(&context.target));
        let known_home = context.os_home.clone().or_else(|| {
            (deepseek && context.target.is_local())
                .then(std::env::home_dir)
                .flatten()
        });
        let servers = self.collaboration_servers(&context.target);
        let uses_host_collaboration = !servers.is_empty();
        let auto_compaction = selection
            .as_ref()
            .map(|model| runtime.model_auto_compaction(model))
            .transpose()?
            .flatten();
        let owner = self.telemetry.clone();
        let launch_runtime = runtime.clone();
        let launch_selection = selection.clone();
        // 新建的会话还没有标识，也就没有手动开关；规则按所选原生模型求值，未选时模型未知。
        let assembly = self.native_assembly_context(&runtime, cwd.as_deref(), selection.as_ref());
        let overlay_plan = self.overlay_plan(&assembly, None)?;
        self.start_native_creation(
            runtime,
            selection,
            uses_host_collaboration,
            Some(assembly),
            move || {
                let budget = creation_directory_budget();
                let (context, prepared, resolved) =
                    context.prepare_launch(&launch_runtime, cwd.as_deref(), &budget)?;
                let checked_version = resolved.binary_version.clone();
                let launch_health = context.launch_health.clone();
                let mut config = Self::native_config_at(&resolved, context, None)?;
                if !deepseek {
                    config.auto_compaction = auto_compaction.clone();
                }
                config.mcp_servers = servers;
                config.session_resources = overlay_plan.prepare(
                    launch_runtime.type_id,
                    &config.execution,
                    &config.projection_directory,
                    Some(&config.agent_dir),
                )?;
                let cwd = match cwd {
                    Some(cwd) => Some(cwd),
                    None if deepseek => {
                        let home = known_home
                            .or_else(|| {
                                home_lookup.and_then(|read| read.resolve(&config.execution))
                            })
                            .ok_or_else(|| {
                                RuntimeError::from(crate::Failure::new(
                                    crate::FailureClass::Unavailable,
                                    "暂时无法确定执行机器的用户目录",
                                ))
                            })?;
                        let path = config
                            .execution
                            .join_path(&home, Path::new("Documents/Velune"));
                        config
                            .execution
                            .create_dir_all_with_budget(&path, &budget)
                            .map_err(|error| {
                                runtime_execution::environment_operation_error(
                                    "创建无工作区目录失败",
                                    error.code(),
                                    &error,
                                )
                            })?;
                        Some(path)
                    }
                    None => None,
                };
                if deepseek && checked_version.is_none() {
                    telemetry::observe(owner.as_ref(), "harness.version", || {
                        velune_agent_runtime::version::check_version_at(
                            RuntimeKind::DeepSeek,
                            &config.binary,
                            config.node_binary.as_deref(),
                            &config.execution,
                            config.os_home.as_deref(),
                            &config.environment_settings,
                        )
                    })
                    .map_err(|error| RuntimeError::context("运行时版本检查", error))?;
                }
                let mut native = telemetry::observe(owner.as_ref(), "harness.start", || {
                    executable_health::connect_native_launch(
                        launch_health,
                        &launch_runtime,
                        config,
                        checked_version,
                    )
                })
                .map_err(|error| RuntimeError::context("原生运行时连接", error))?;
                let resolved = resolved.into_owned();
                let runtime = launch_runtime;
                let selection = launch_selection;
                if selection.is_none() && !deepseek {
                    native.set_default_model_auto_compactions(runtime.model_auto_compactions()?);
                }
                if let Some(crate::ModelSelection::Native {
                    provider_id,
                    model_id,
                }) = &selection
                {
                    native
                        .select_native_model(Retained::from_parts(
                            (provider_id.clone(), model_id.clone()),
                            DataRetention::default(),
                        ))
                        .map_err(|error| RuntimeError::context("原生模型选择", error))?;
                }
                native
                    .create(cwd.as_deref(), &runtime.id)
                    .map_err(|error| {
                        RuntimeError::runtime_operation("原生会话创建", Box::new(error))
                    })?;
                if deepseek {
                    let auto_compaction = match native.dsh_current_model() {
                        Some((provider_id, model_id)) if selection.is_none() => runtime
                            .model_auto_compaction(&crate::ModelSelection::Native {
                                provider_id: Some(provider_id),
                                model_id,
                            })?,
                        _ => auto_compaction,
                    };
                    native.set_auto_compaction(auto_compaction);
                }
                Ok((ActiveState::Native(Box::new(native)), prepared, resolved))
            },
        )
    }

    pub(super) fn initialize_pi_conversation(
        &mut self,
        runtime: RuntimeInstance,
        cwd: Option<String>,
        selection: Option<crate::ModelSelection>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        self.validate_model_selection(&runtime, selection.as_ref())?;
        let cwd = cwd.map(PathBuf::from);
        let context = self.read_execution_context(&runtime)?;
        if cwd
            .as_ref()
            .is_some_and(|cwd| context.target.validate_path(cwd).is_err())
        {
            return Err(RuntimeError::invalid("会话工作目录必须为绝对路径"));
        }
        let home_lookup =
            (cwd.is_none() && context.os_home.is_none() && !context.target.is_local())
                .then(|| self.remote_home_read(&context.target));
        let known_home = context
            .os_home
            .clone()
            .or_else(|| context.target.is_local().then(std::env::home_dir).flatten());
        let servers = self.collaboration_servers(&context.target);
        let uses_host_collaboration = !servers.is_empty();
        let native = match &selection {
            Some(crate::ModelSelection::Native {
                provider_id,
                model_id,
            }) => Some((provider_id.clone(), model_id.clone())),
            _ => None,
        };
        let launch_runtime = runtime.clone();
        let owner = self.telemetry.clone();
        let runtime_id = runtime.id.clone();
        let runtime_context = format!(
            "runtime startup；{}",
            super::browsing::runtime_context(&runtime)
        );
        let assembly = self.native_assembly_context(&runtime, cwd.as_deref(), selection.as_ref());
        let overlay = self.overlay_plan(&assembly, None)?;
        self.start_native_creation(
            runtime,
            selection,
            uses_host_collaboration,
            Some(assembly),
            move || {
                let budget = creation_directory_budget();
                let (context, prepared, resolved) =
                    context.prepare_launch(&launch_runtime, cwd.as_deref(), &budget)?;
                let checked_version = resolved.binary_version.clone();
                let mut config =
                    pi_composition::PiUse::Native.configuration(&resolved, &context)?;
                config.mcp_servers = servers;
                config.model_compaction_reserves =
                    pi_composition::pi_compaction_reserves(&launch_runtime, None)?;
                config.provider = native.as_ref().and_then(|(provider, _)| provider.clone());
                config.model = native.as_ref().map(|(_, model)| model.clone());
                let target = &context.target;
                let cwd = match cwd {
                    Some(cwd) => cwd,
                    None => {
                        let home = known_home
                            .or_else(|| home_lookup.and_then(|read| read.resolve(target)))
                            .ok_or_else(|| {
                                RuntimeError::from(crate::Failure::new(
                                    crate::FailureClass::Unavailable,
                                    "暂时无法确定执行机器的用户目录",
                                ))
                            })?;
                        let path = target.join_path(&home, Path::new("Documents/Velune"));
                        target
                            .create_dir_all_with_budget(&path, &budget)
                            .map_err(|error| {
                                runtime_execution::environment_operation_error(
                                    "创建无工作区目录失败",
                                    error.code(),
                                    &error,
                                )
                            })?;
                        path
                    }
                };
                if checked_version.is_none() {
                    telemetry::observe(owner.as_ref(), "harness.version", || {
                        velune_agent_runtime::version::check_version_at(
                            RuntimeKind::Pi,
                            &config.binary,
                            config.node_binary.as_deref(),
                            target,
                            context.os_home.as_deref(),
                            &context.environment_settings,
                        )
                    })
                    .map_err(|error| RuntimeError::context("运行时版本检查", error))?;
                }
                config.session_resources =
                    overlay.prepare(RuntimeKind::Pi, target, &context.projection, None)?;
                config.working_dir = Some(cwd.clone());
                let mut client = telemetry::observe(owner.as_ref(), "harness.start", || {
                    pi::Client::spawn(config.clone())
                })
                .map_err(|error| RuntimeError::context(&runtime_context, error))?;
                let (_, readiness) = client
                    .state()
                    .map_err(|error| RuntimeError::context(&runtime_context, error))?;
                let path = readiness["nativeSession"]["sessionFile"]
                    .as_str()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| {
                        RuntimeError::context(
                            &runtime_context,
                            pi::Error::Sdk("Pi 未返回新会话的原生文件身份".into()),
                        )
                    })?
                    .to_owned();
                let id = history::pi_reference(
                    &runtime_id,
                    readiness["nativeSession"]["sessionId"].as_str(),
                    &path,
                );
                drop(readiness);
                let mut projection =
                    super::execution::new_pi_projection(id, &runtime_id, Some(&cwd));
                projection.set_session_file(Path::new(&path));
                let mut session = pi::PiSession::new(config);
                session.start(client, projection);
                if let Some((provider, model_id)) = &native {
                    session
                        .set_model(provider.as_deref(), model_id)
                        .map_err(|error| RuntimeError::context("原生模型选择", error))?;
                }
                Ok((
                    ActiveState::Pi(Box::new(session)),
                    prepared,
                    resolved.into_owned(),
                ))
            },
        )
    }

    pub(super) fn initialize_remote_acp_conversation(
        &mut self,
        runtime: RuntimeInstance,
        cwd: Option<String>,
        selection: Option<crate::ModelSelection>,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        self.validate_model_selection(&runtime, selection.as_ref())?;
        let (target, home) = self.runtime_location(&runtime)?;
        let cwd = cwd.map(PathBuf::from);
        if let Some(path) = &cwd {
            target
                .validate_path(path)
                .map_err(|_| RuntimeError::invalid("会话工作目录必须为绝对路径"))?;
        }
        let lookup = (cwd.is_none() && home.is_none()).then(|| self.remote_home_read(&target));
        let preparation = self.runtime_preparation(&runtime)?;
        let servers = self.collaboration_servers(&target);
        let uses_host_collaboration = !servers.is_empty();
        let config = self.acp_configuration(&runtime, servers)?;
        let owner = self.telemetry.clone();
        let runtime_id = runtime.id.clone();
        let launch_selection = selection.clone();
        let launch_runtime = runtime.clone();
        let assembly = self.native_assembly_context(&runtime, cwd.as_deref(), selection.as_ref());
        let overlay = self.overlay_plan(&assembly, None)?;
        let resource_context = overlay
            .needs_devin_context(runtime.type_id)
            .then(|| self.execution_preparation(&runtime).map(|v| v.0))
            .transpose()?;
        self.start_native_creation(
            runtime,
            selection,
            uses_host_collaboration,
            Some(assembly),
            move || {
                let budget = creation_directory_budget();
                preparation.prepare_directories(&budget)?;
                let cwd = match cwd {
                    Some(path) => {
                        validate_creation_directory(&target, &path, &budget)?;
                        path
                    }
                    None => {
                        let home = home
                            .or_else(|| lookup.and_then(|read| read.resolve(&target)))
                            .ok_or_else(|| {
                                RuntimeError::from(crate::Failure::new(
                                    crate::FailureClass::Unavailable,
                                    "暂时无法确定执行机器的用户目录",
                                ))
                            })?;
                        let path = target.join_path(&home, Path::new("Documents/Velune"));
                        target
                            .create_dir_all_with_budget(&path, &budget)
                            .map_err(|error| {
                                runtime_execution::environment_operation_error(
                                    "创建无工作区目录失败",
                                    error.code(),
                                    &error,
                                )
                            })?;
                        path
                    }
                };
                let resources =
                    overlay.acp_resources(launch_runtime.type_id, resource_context.as_ref())?;
                let (mut client, _) =
                    acp_composition::connect_acp_session(config, owner.as_ref(), resources)?;
                client
                    .create(&cwd, &runtime_id)
                    .map_err(|error| RuntimeError::context("ACP 会话准备", error))?;
                if let Some(crate::ModelSelection::Native { model_id, .. }) = launch_selection {
                    client
                        .select_model(&model_id)
                        .map_err(|error| RuntimeError::context("ACP 模型选择", error))?;
                }
                Ok((ActiveState::Acp(Box::new(client)), None, launch_runtime))
            },
        )
    }

    fn start_native_creation(
        &mut self,
        runtime: RuntimeInstance,
        selection: Option<crate::ModelSelection>,
        uses_host_collaboration: bool,
        assembly: Option<crate::AssemblyContext>,
        create: impl FnOnce() -> Result<
            (
                ActiveState,
                Option<runtime_execution::RemoteResourcesKey>,
                RuntimeInstance,
            ),
            RuntimeError,
        > + Send
        + 'static,
    ) -> Result<crate::SnapshotResult, RuntimeError> {
        let execution = self.resolve_runtime_execution(&runtime)?;
        let identity = runtime_source::ExecutionIdentity::new(&runtime, execution.clone());
        let capture = execution::SessionExecutionCapture {
            source: None,
            control_node: None,
            execution,
        };
        let state = std::mem::take(&mut self.session.active_state);
        let mut session_execution = execution::SessionExecution::native(runtime)
            .with_capture(capture)
            .with_collaboration(uses_host_collaboration);
        if let Some(assembly) = assembly {
            session_execution = session_execution.with_assembly(assembly);
        }
        self.install_execution(state, session_execution);
        self.session.model_selection = Some(selection);
        let owner = self.telemetry.clone();
        let creation =
            self.start_live_operation_with_outcome(LiveOperation::NativeCreate, move |state| {
                match telemetry::observe(owner.as_ref(), "harness.prepare", create) {
                    Ok((created, prepared, resolved)) => {
                        *state = created;
                        execution_workers::OperationOutcome::after_creation(prepared, resolved)
                    }
                    Err(error) => Err(error).into(),
                }
            });
        if let Err(error) = creation {
            self.session.clear_execution();
            return Err(error);
        }
        if let ActiveState::Pending(pending) = &mut self.session.active_state {
            pending.mark_initialization(identity);
        }
        self.snapshot_result()
    }

    pub(super) fn finish_native_creation(
        &mut self,
        prepared_resources: Option<runtime_execution::RemoteResourcesKey>,
        resolved: RuntimeInstance,
    ) -> Result<(), RuntimeError> {
        if let Some(key) = &prepared_resources
            && let Some(capture) = self
                .session
                .execution()
                .and_then(|execution| execution.captured.as_ref())
        {
            self.observe_prepared_creation_resources(&capture.execution, key);
        }
        let source = self
            .session
            .execution()
            .and_then(|execution| self.launch_source_key(&execution.runtime, &resolved).ok());
        if let Some(capture) = self
            .session
            .execution_mut()
            .and_then(|execution| execution.captured.as_mut())
        {
            capture.source = source;
            capture.control_node = setting_path_optional(&resolved, "nodeBinary");
        }
        let native = self
            .session
            .projected()
            .ok_or_else(|| {
                RuntimeError::operation_completed("原生会话已创建，但没有返回可显示的身份")
            })?
            .conversation
            .clone();
        self.record_active_file_origin(&native.id)?;
        if let Some(key) = prepared_resources {
            self.prepared_remote_resources.borrow_mut().insert(key);
        }
        if let ActiveState::Acp(client) = &self.session.active_state {
            self.acp_capability_cache.borrow_mut().insert(
                native.runtime_id.clone(),
                acp_composition::acp_capabilities(client),
            );
        }
        self.session.logical_projection = None;
        self.session.pending_native_fork = None;
        self.session.model_record_key = None;
        self.session.unsubmitted_draft = Some(UnsubmittedDraft {
            public_id: native.id.clone(),
            original_runtime_id: native.runtime_id.clone(),
            runtime_id: native.runtime_id,
            native_id: native.id,
            creation_token: None,
        });
        let creation_token = self.capture_created_draft();
        self.session
            .unsubmitted_draft
            .as_mut()
            .expect("created draft retained")
            .creation_token = creation_token;
        Ok(())
    }
}

fn creation_directory_budget() -> ProbeBudget {
    ProbeBudget::new(std::time::Duration::from_secs(10))
}

fn validate_creation_directory(
    target: &velune_agent_runtime::execution::ExecutionTarget,
    cwd: &Path,
    budget: &ProbeBudget,
) -> Result<(), RuntimeError> {
    if !target
        .is_directory_with_budget(cwd, budget)
        .map_err(|error| {
            runtime_execution::environment_operation_error("会话工作目录检查", error.code(), &error)
        })?
    {
        return Err(RuntimeError::invalid(
            "会话工作目录必须是执行机器上的已有目录",
        ));
    }
    Ok(())
}
