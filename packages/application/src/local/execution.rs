use super::*;
use crate::conversation::ConversationSnapshot;

use velune_agent_runtime::execution::{ExecutionTarget, LoopbackTunnel};
use velune_gateway::{
    AnalyticsContext, ExecutionBackends, Runner, RunnerLaunch, RunnerObservation, SessionIdentity,
};

use reaping::{CloseMode, CloseOutcome, close_execution};

pub(super) struct SessionExecution {
    pub(super) runtime: RuntimeInstance,
    pub(super) native_project: bool,
    gateway: Option<GatewayExecution>,
    pub(super) uses_host_collaboration: bool,
    pub(super) captured: Option<SessionExecutionCapture>,
    /// 启动本会话时装配规则求值所用的条件，已加载资源视图据此对照代理上报。
    pub(super) assembly: Option<crate::AssemblyContext>,
}

pub(super) struct SessionExecutionCapture {
    pub source: Option<runtime_source::RuntimeSourceKey>,
    pub execution: runtime_execution::ResolvedExecution,
    pub control_node: Option<PathBuf>,
}

impl SessionExecution {
    pub(super) fn native(runtime: RuntimeInstance) -> Self {
        Self {
            runtime,
            native_project: false,
            gateway: None,
            uses_host_collaboration: false,
            captured: None,
            assembly: None,
        }
    }

    pub(super) fn managed(runtime: RuntimeInstance, gateway: GatewayExecution) -> Self {
        Self {
            runtime,
            native_project: false,
            gateway: Some(gateway),
            uses_host_collaboration: false,
            captured: None,
            assembly: None,
        }
    }

    pub(super) fn with_assembly(mut self, context: crate::AssemblyContext) -> Self {
        self.assembly = Some(context);
        self
    }

    pub(super) fn with_capture(mut self, captured: SessionExecutionCapture) -> Self {
        self.captured = Some(captured);
        self
    }

    pub(super) fn with_collaboration(mut self, uses_host_collaboration: bool) -> Self {
        self.uses_host_collaboration = uses_host_collaboration;
        self
    }

    pub(super) fn gateway(&self) -> Option<&GatewayExecution> {
        self.gateway.as_ref()
    }
}

pub(super) struct GatewayExecution {
    config: GatewayConfig,
    identity: SessionIdentity,
    backends: ExecutionBackends,
    runner: Runner,
    open_user_turns: std::sync::atomic::AtomicUsize,
    tunnel: Option<LoopbackTunnel>,
}

impl GatewayExecution {
    pub(super) fn config(&self) -> &GatewayConfig {
        &self.config
    }

    pub(super) fn runner(&self) -> &Runner {
        &self.runner
    }

    pub(super) fn replace_availability(&self, config: &GatewayConfig) -> Result<(), RuntimeError> {
        self.runner
            .replace_availability(config.to_gateway_config()?)
            .map_err(|error| RuntimeError::context("gateway availability", error))
    }

    pub(super) fn endpoint(&self) -> &str {
        self.tunnel
            .as_ref()
            .map_or(self.runner.endpoint(), LoopbackTunnel::endpoint)
    }

    pub(super) fn via(mut self, target: &ExecutionTarget) -> Result<Self, RuntimeError> {
        self.tunnel = Some(
            LoopbackTunnel::open(target, self.runner.endpoint())
                .map_err(|error| RuntimeError::context("网关宿主回环", error))?,
        );
        Ok(self)
    }

    pub(super) fn begin_user_turn(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.begin_turn(None)
    }
    pub(super) fn begin_turn(
        &self,
        ignore_daily_for: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.runner.begin_turn(ignore_daily_for)?;
        if let Err(error) = self
            .backends
            .begin_user_turn(&self.config.id, &self.identity)
        {
            self.runner.finish_user_turn();
            return Err(Box::new(error));
        }
        self.open_user_turns
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Ok(())
    }

    pub(super) fn cancel(&self) {
        self.backends
            .cancel_session(&self.config.id, &self.identity);
    }

    pub(super) fn finish_user_turn(&self) {
        let began = self
            .open_user_turns
            .try_update(
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
                |count| count.checked_sub(1),
            )
            .is_ok();
        if began {
            self.runner.finish_user_turn();
        }
        self.backends
            .finish_user_turn(&self.config.id, &self.identity);
    }

    #[cfg(all(test, unix))]
    pub(super) fn uses_backends(&self, backends: &ExecutionBackends) -> bool {
        Arc::ptr_eq(&self.backends.claude_code, &backends.claude_code)
            && Arc::ptr_eq(&self.backends.acp_cli, &backends.acp_cli)
    }
}

pub(super) struct GatewayLaunch {
    config: GatewayConfig,
    identity: SessionIdentity,
    launch: RunnerLaunch,
}

impl GatewayLaunch {
    pub(super) fn start(self) -> Result<GatewayExecution, RuntimeError> {
        let backends = self.launch.backends.clone();
        let runner = Runner::start(
            self.config.to_gateway_config()?,
            self.launch,
            Some(self.identity.clone()),
        )
        .map_err(|error| RuntimeError::context("gateway startup", error))?;
        Ok(GatewayExecution {
            config: self.config,
            identity: self.identity,
            backends,
            runner,
            open_user_turns: std::sync::atomic::AtomicUsize::new(0),
            tunnel: None,
        })
    }
}

impl CoreRuntime {
    pub(super) fn capture_session_execution(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<SessionExecutionCapture, RuntimeError> {
        Ok(SessionExecutionCapture {
            source: self.runtime_source_key(runtime).ok(),
            control_node: setting_path_optional(
                self.checked_runtime(runtime)?.as_ref(),
                "nodeBinary",
            ),
            execution: self.resolve_runtime_execution(runtime)?,
        })
    }

    pub(super) fn capture_launched_session_execution(
        &self,
        intent: &RuntimeInstance,
        resolved: &RuntimeInstance,
    ) -> Result<SessionExecutionCapture, RuntimeError> {
        Ok(SessionExecutionCapture {
            source: self.launch_source_key(intent, resolved).ok(),
            control_node: setting_path_optional(resolved, "nodeBinary"),
            execution: self.resolve_runtime_execution(intent)?,
        })
    }

    pub(super) fn prepare_runtime(
        &mut self,
        runtime_id: &str,
        model_record_key: &str,
        cwd: Option<&Path>,
    ) -> Result<(), RuntimeError> {
        let owner = self.telemetry.clone();
        telemetry::observe(owner.as_ref(), "harness.prepare", || {
            self.prepare_runtime_inner(runtime_id, model_record_key, cwd)
        })
    }
    fn prepare_runtime_inner(
        &mut self,
        runtime_id: &str,
        model_record_key: &str,
        cwd: Option<&Path>,
    ) -> Result<(), RuntimeError> {
        self.resolve_runtime_address(runtime_id)
            .require_available()?;
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .require_configured()?
            .instance()
            .clone();
        self.validate_session_model(&runtime, model_record_key)?;
        let gateway = self
            .gateways
            .iter()
            .find(|item| item.id == runtime.gateway_id)
            .cloned()
            .ok_or_else(|| RuntimeError::not_found("网关", &runtime.gateway_id))?;
        for key in gateway.members(model_record_key) {
            if let Ok(member) = gateway.resolve_dispatch(&key) {
                let _ = self
                    .subscription_quota
                    .query(&gateway.id, &member.provider().id, false);
            }
        }
        let conversation = self.session.conversation_id().map(str::to_owned);
        if runtime.type_id != RuntimeKind::Pi {
            self.shutdown_active()?;
            let (context, preparation) = self.execution_preparation(&runtime)?;
            let lane = self.lane_projection(&context.target, &context.projection);
            let aliases = self.native_aliases(&runtime, model_record_key)?;
            let gateway = self
                .gateway_launch(&runtime, gateway, aliases, conversation.clone())
                .start()?;
            let injection = Self::native_injection(&runtime, &gateway, model_record_key)?;
            self.prepare_captured_execution(preparation)?;
            let servers = self.collaboration_servers(&context.target);
            let resolved = context.resolve_launch(&runtime, cwd)?;
            let capture = self.capture_launched_session_execution(&runtime, &resolved)?;
            let launch_health = context.launch_health.clone();
            let mut config = Self::native_config_at(&resolved, context, Some(injection))?;
            config.auto_compaction =
                runtime.model_auto_compaction(&crate::ModelSelection::Managed {
                    model_record_key: model_record_key.to_owned(),
                })?;
            let uses_host_collaboration = !servers.is_empty();
            config.mcp_servers = servers;
            config.session_agents = self.turn_subagents(&runtime);
            let assembly = self.assembly_context(&runtime, cwd, model_record_key);
            let overlay = self.session_overlay(
                &runtime,
                &assembly,
                conversation.as_deref(),
                &config.execution,
                &config.projection_directory,
                Some(&config.agent_dir),
            )?;
            config.session_resources = overlay;
            config.projection_directory = lane;
            let session = telemetry::observe(self.telemetry.as_ref(), "harness.start", || {
                executable_health::connect_native_launch(
                    launch_health,
                    &runtime,
                    config,
                    resolved.binary_version,
                )
            })
            .map_err(|error| RuntimeError::context("运行时连接失败", error))?;
            self.install_execution(
                ActiveState::Native(Box::new(session)),
                SessionExecution::managed(runtime, gateway)
                    .with_assembly(assembly)
                    .with_capture(capture)
                    .with_collaboration(uses_host_collaboration),
            );
            self.session.model_record_key = None;
            return Ok(());
        }
        let pi_composition::PiManagedModel {
            physical_id,
            aliases,
            protocol,
        } = pi_composition::PiManagedModel::resolve(&gateway, model_record_key)?;
        self.shutdown_active()?;
        let context = self.prepare_execution_context(&runtime)?;
        let resolved = context.resolve_launch(&runtime, cwd)?;
        let capture = self.capture_launched_session_execution(&runtime, &resolved)?;
        let gateway = self
            .gateway_launch(&runtime, gateway, aliases, conversation.clone())
            .start()?
            .via(&context.target)?;
        let projection_dir = self.lane_projection(&context.target, &context.projection);
        let mut config = pi_composition::PiUse::Managed.configuration(&resolved, &context)?;
        let assembly = self.assembly_context(&runtime, cwd, model_record_key);
        config.session_resources = self.session_overlay(
            &runtime,
            &assembly,
            conversation.as_deref(),
            &context.target,
            &context.projection,
            None,
        )?;
        config.mcp_servers = self.collaboration_servers(&context.target);
        config.provider = Some("velune".into());
        config.model = Some("auto".into());
        config.models_path = Some(
            context
                .target
                .join_path(&projection_dir, Path::new("models.json")),
        );
        config.selection_file = Some(
            context
                .target
                .join_path(&projection_dir, Path::new("velune-selection.json")),
        );
        config.model_compaction_reserves =
            pi_composition::pi_compaction_reserves(&runtime, Some(model_record_key))?;
        config.gateway_token = Some(gateway.runner().token().into());
        config
            .validate_sdk()
            .map_err(|error| RuntimeError::invalid_message(error.to_string()))?;
        materialize_models(&config, gateway.config(), gateway.endpoint(), protocol)?;
        write_selection_file(&config, model_record_key, &physical_id)?;
        let uses_host_collaboration = !config.mcp_servers.is_empty();
        self.install_execution(
            ActiveState::Pi(Box::new(pi::PiSession::new(config))),
            SessionExecution::managed(runtime, gateway)
                .with_assembly(assembly)
                .with_capture(capture)
                .with_collaboration(uses_host_collaboration),
        );
        self.session.model_record_key = None;
        Ok(())
    }

    pub(super) fn gateway_launch(
        &self,
        runtime: &RuntimeInstance,
        config: GatewayConfig,
        aliases: BTreeMap<String, String>,
        conversation_id: Option<String>,
    ) -> GatewayLaunch {
        let (namespace, id) = match &conversation_id {
            Some(id) => ("velune.conversation", id.clone()),
            None => ("velune.prepared_execution", crate::new_record_key()),
        };
        let execution_location = self.runtime_location_label(runtime);
        GatewayLaunch {
            identity: SessionIdentity {
                namespace: namespace.into(),
                id,
            },
            launch: RunnerLaunch {
                resolver: crate::authentication_resolver::ProviderResolver::capture_for_dispatch(
                    &config,
                    &self.options,
                    self.subscription_quota.clone(),
                ),
                aliases,
                health: self.scheduling_state.clone(),
                quotas: self.subscription_quota.source(&config.id),
                backends: self.execution_backends.clone(),
                observation: RunnerObservation {
                    analytics: Some(self.analytics.clone()),
                    telemetry: self.telemetry.clone(),
                    context: AnalyticsContext {
                        runtime_id: Some(runtime.id.clone()),
                        runtime_name: Some(runtime.name.clone()),
                        runtime_kind: Some(runtime.type_id.id().to_owned()),
                        conversation_id,
                        turn_id: None,
                        execution_location: Some(execution_location.to_owned()),
                        correlation_gap: None,
                        project_id: None,
                    },
                },
            },
            config,
        }
    }

    pub(super) fn start_pi_for_session(
        &mut self,
        cwd: Option<&Path>,
        source: Option<&ConversationSnapshot>,
        model_record_key: Option<&str>,
    ) -> Result<(), RuntimeError> {
        let runtime = self
            .session
            .execution()
            .ok_or_else(|| RuntimeError::invalid("Pi 执行运行时不可用"))?
            .runtime
            .clone();
        let runtime_context = format!(
            "runtime startup；{}",
            super::browsing::runtime_context(&runtime)
        );
        let runtime_start_error = |phase: &'static str, error| {
            tracing::warn!(
                target: "velune_application",
                event = "runtime_start_failed",
                phase,
                runtime_id = %runtime.id,
                runtime_name = %runtime.name,
                runtime_type_id = %runtime.type_id,
                binary = ?runtime.settings.get("binary"),
                node_binary = ?runtime.settings.get("nodeBinary"),
                agent_dir = ?runtime.settings.get("agentDir"),
                detail = %error,
            );
            RuntimeError::pi_context(phase, &runtime_context, error)
        };
        if let Some(cwd) = cwd {
            self.validate_runtime_cwd(&runtime, cwd)?;
        }
        let cwd = cwd.map(Path::to_owned);
        let mut config = self.session.pi()?.config().clone();
        let location = source
            .map(|source| {
                pi_location::PiLocation::resolve_reference(
                    &config,
                    &runtime.id,
                    &source.conversation.id,
                )
            })
            .transpose()?;
        let session = location.as_ref().map(pi_location::PiLocation::path);
        self.shutdown_pi()?;
        if let Some(source) = source.filter(|_| self.session.side.is_none())
            && self.conversation_reaping(&runtime.id, &source.conversation.id)?
        {
            return Err(RuntimeError::busy());
        }
        config.working_dir = cwd.clone();
        config.session = session.map(Path::to_owned);
        config.side = self.session.side.is_some();
        config.name = None;
        let mut client = telemetry::observe(self.telemetry.as_ref(), "harness.start", || {
            pi::Client::spawn(config.clone())
        })
        .map_err(|error| runtime_start_error("startup", error))?;
        let (_, readiness) = client
            .state()
            .map_err(|error| runtime_start_error("startup", error))?;
        let reported_path = readiness["nativeSession"]["sessionFile"]
            .as_str()
            .map(Path::new);
        if !config.side
            && let (Some(expected), Some(reported)) = (session, reported_path)
            && reported != expected
        {
            return Err(super::browsing::history_read_changed());
        }
        if !config.side
            && let Some(location) = &location
        {
            location.check_sdk_id(readiness["nativeSession"]["sessionId"].as_str())?;
        }
        let runtime_id = runtime.id.as_str();
        let mut projection = if config.side {
            let id = source
                .map(|source| source.conversation.id.clone())
                .unwrap_or_else(|| "active".into());
            new_pi_projection(id, runtime_id, cwd.as_deref())
        } else if let Some(source) = source {
            PiProjection::resume(pi::PiResumeContext::from_snapshot(source))
        } else {
            let path = reported_path
                .and_then(Path::to_str)
                .filter(|path| !path.is_empty())
                .ok_or_else(|| {
                    runtime_start_error(
                        "startup",
                        pi::Error::Sdk("Pi 未返回新会话的原生文件身份".into()),
                    )
                })?;
            let id = history::pi_reference(
                runtime_id,
                readiness["nativeSession"]["sessionId"].as_str(),
                path,
            );
            new_pi_projection(id, runtime_id, cwd.as_deref())
        };
        let session_file = if config.side {
            session
        } else {
            reported_path.or(session)
        };
        if let Some(path) = session_file {
            projection.set_session_file(path);
        }
        drop(readiness);
        if let Some(snapshot) = projection.snapshot.as_mut() {
            snapshot.model_record_key = model_record_key.map(str::to_owned);
        }
        let session = self.session.pi()?;
        *session.config_mut() = config;
        session.start(client, projection);
        self.session.model_record_key = model_record_key.map(str::to_owned);
        self.drain_runtime()?;
        Ok(())
    }

    pub(super) fn shutdown_pi(&mut self) -> Result<(), RuntimeError> {
        let key = self.active_close_key();
        let (stopped, releases) =
            velune_agent_runtime::reaping::collect(|| match &mut self.session.active_state {
                ActiveState::Pi(session) => session.stop(),
                _ => Ok(()),
            });
        self.reap_polled_resources(key, releases);
        self.session.model_record_key = None;
        stopped.map_err(|error| RuntimeError::context("runtime shutdown", error))
    }

    pub(super) fn shutdown_active(&mut self) -> Result<(), RuntimeError> {
        self.finish_active_execution(CloseMode::Stop)
    }

    pub(super) fn close_active(&mut self) -> Result<(), RuntimeError> {
        let mode = if self.session.can_detach_on_shutdown() {
            CloseMode::Detach
        } else if !self.session.cancel_requested
            && self
                .session
                .active_state
                .live()
                .is_some_and(|live| live.survives_host_exit() && live.turn_running())
        {
            CloseMode::InterruptAndStop
        } else {
            CloseMode::Stop
        };
        self.finish_active_execution(mode)
    }

    pub(super) fn finish_active_execution(&mut self, mode: CloseMode) -> Result<(), RuntimeError> {
        let owner = self.telemetry.clone();
        telemetry::observe(owner.as_ref(), "harness.stop", || {
            self.shutdown_active_inner(mode)
        })
    }
    fn shutdown_active_inner(&mut self, mode: CloseMode) -> Result<(), RuntimeError> {
        if matches!(self.session.active_state, ActiveState::Pending(_))
            || self.session.native_controls.pending()
        {
            return Err(RuntimeError::busy());
        }
        let cancellation_requested = self.session.cancel_requested;
        self.session.refresh_pending_native_fork()?;
        if self.session.claude_submission.is_some()
            || self.session.pi_submission.is_some()
            || self.session.rpc_submission.is_some()
            || self.session.acp_config_write.is_some()
        {
            let _ = self.poll_runtime_events();
        }
        let (_, releases) = velune_agent_runtime::reaping::collect(|| {
            self.settle_retiring_submissions();
        });
        self.session.remember_live_usage();
        let key = self.active_close_key();
        let closing = std::mem::take(&mut self.session.active_state);
        let execution = self.session.take_execution();
        let detached_record = self.session.saved_detached_turn.take().filter(|_| {
            closing
                .live()
                .and_then(LiveConversation::detached_handle)
                .is_some()
        });
        self.session.native_controls = Default::default();
        self.session.compacting = false;
        self.session.model_record_key = None;
        let result = if closing.live().is_none() && execution.is_none() && releases.is_empty() {
            Ok(())
        } else if !self.owner_wakers.is_empty()
            && let Some(reaper) = &mut self.execution_workers.reaper
        {
            let generation =
                reaper.submit(key, Some(self.session.key), detached_record, move || {
                    close_execution(closing, execution, mode, releases)
                });
            self.session.close_generation = Some(generation);
            Ok(())
        } else {
            let outcome = close_execution(closing, execution, mode, releases);
            if matches!(outcome, CloseOutcome::Exited) {
                self.finish_detached_reap(detached_record)?;
            }
            outcome.into_result()
        };
        self.complete_turn_observation(if result.is_ok() && cancellation_requested {
            velune_telemetry::Outcome::Cancelled
        } else {
            velune_telemetry::Outcome::Unknown
        });
        result
    }
}

#[cfg(all(test, unix))]
pub(super) mod gateway_execution_tests;

pub(super) fn new_pi_projection(id: String, runtime_id: &str, cwd: Option<&Path>) -> PiProjection {
    PiProjection::new(ConversationSummary {
        initiator: None,
        native_read_state: None,
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        id,
        title: velune_conversation::ConversationTitle::Untitled,
        updated_at_unix_ms: None,
        created_at_unix_ms: Some(organization::unix_ms_now()),
        runtime_id: runtime_id.into(),
        cwd: cwd.map(|path| path.to_string_lossy().into_owned()),
        parent_conversation_id: None,
        fork_parent_id: None,
    })
}
