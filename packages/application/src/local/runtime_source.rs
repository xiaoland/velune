use super::*;

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Reader {
    Pi(Box<PiConfig>),
    Native(HistoryConfig),
    Acp(velune_agent_runtime::acp::Config),
    Cohub(Box<velune_agent_runtime::cohub::CohubConfig>),
}

impl Reader {
    pub(super) fn requires_history_validation(&self) -> bool {
        match self {
            Self::Native(config) => !config.execution.is_local(),
            Self::Pi(config) => !config.execution.is_local(),
            Self::Cohub(_) => true,
            Self::Acp(_) => false,
        }
    }

    pub(super) fn with_prepared_resources<'a>(
        &'a self,
        prepared: Option<&runtime_execution::RemoteResourcesKey>,
    ) -> std::borrow::Cow<'a, Self> {
        let Some(prepared) = prepared else {
            return std::borrow::Cow::Borrowed(self);
        };
        let directory = prepared.directory();
        let mut reader = self.clone();
        match &mut reader {
            Self::Native(config) => config.resources_directory = directory.to_owned(),
            Self::Cohub(config) => config.resources_directory = directory.to_owned(),
            Self::Pi(config) => {
                config.sdk_helper = Some(
                    config
                        .execution
                        .join_path(directory, Path::new("pi_sessions.mjs")),
                );
            }
            Self::Acp(_) => {}
        }
        std::borrow::Cow::Owned(reader)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct RuntimeSource {
    runtime_id: String,
    kind: RuntimeKind,
    reader: Reader,
}

#[derive(Clone)]
pub(super) struct ExecutionIdentity {
    pub(super) runtime: RuntimeInstance,
    pub(super) execution: runtime_execution::ResolvedExecution,
}

impl ExecutionIdentity {
    pub(super) fn new(
        runtime: &RuntimeInstance,
        execution: runtime_execution::ResolvedExecution,
    ) -> Self {
        Self {
            runtime: Self::configuration(runtime),
            execution,
        }
    }

    fn configuration(runtime: &RuntimeInstance) -> RuntimeInstance {
        let mut configuration = runtime.execution_configuration();
        configuration.name.clear();
        configuration
    }

    pub(super) fn is_current(&self, core: &CoreRuntime) -> bool {
        core.resolve_runtime_address(&self.runtime.id)
            .configured_instance()
            .is_ok_and(|runtime| {
                core.runtime_execution_enabled(runtime)
                    && Self::configuration(runtime) == self.runtime
                    && core
                        .resolve_runtime_execution(runtime)
                        .is_ok_and(|execution| execution == self.execution)
            })
    }
}

#[derive(Clone)]
pub(super) struct RuntimeSourceKey(Arc<RuntimeSource>, Option<Arc<ExecutionIdentity>>);

impl std::fmt::Debug for RuntimeSourceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeSourceKey")
            .field("runtime_id", &self.runtime_id())
            .field("kind", &self.kind())
            .finish_non_exhaustive()
    }
}

impl PartialEq for RuntimeSourceKey {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for RuntimeSourceKey {}

impl RuntimeSourceKey {
    pub(super) fn runtime_id(&self) -> &str {
        &self.0.runtime_id
    }

    pub(super) fn reader(&self) -> &Reader {
        &self.0.reader
    }

    pub(super) fn with_prepared_resources(
        self,
        key: Option<&runtime_execution::RemoteResourcesKey>,
    ) -> Self {
        if key.is_none() {
            return self;
        }
        Self(
            Arc::new(RuntimeSource {
                runtime_id: self.runtime_id().into(),
                kind: self.kind(),
                reader: self.reader().with_prepared_resources(key).into_owned(),
            }),
            self.1,
        )
    }

    pub(super) fn kind(&self) -> RuntimeKind {
        self.0.kind
    }

    pub(super) fn same_writer_source(&self, other: &Self) -> bool {
        self.0.kind == other.0.kind && self.0.reader == other.0.reader
    }

    pub(super) fn is_current(&self, core: &CoreRuntime) -> bool {
        if let Some(identity) = &self.1 {
            return identity.is_current(core);
        }
        core.resolve_runtime_address(self.runtime_id())
            .configured_instance()
            .is_ok_and(|runtime| {
                core.runtime_execution_enabled(runtime)
                    && core
                        .runtime_source_key(runtime)
                        .is_ok_and(|current| current == *self)
            })
    }

    pub(super) fn matches(&self, core: &CoreRuntime, runtime: &RuntimeInstance) -> bool {
        self.is_current(core)
            && core
                .runtime_source_key(runtime)
                .is_ok_and(|source| source == *self)
    }
}

impl CoreRuntime {
    pub(super) fn list_source_key(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<RuntimeSourceKey, RuntimeError> {
        if runtime.type_id == RuntimeKind::Cohub {
            self.check_cohub_history_executable(runtime)?;
        }
        self.runtime_source_key(runtime)
    }

    pub(super) fn runtime_source_key(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<RuntimeSourceKey, RuntimeError> {
        let reader = match runtime.type_id {
            RuntimeKind::Pi => Reader::Pi(Box::new(pi_composition::PiUse::History.configuration(
                self.checked_runtime(runtime)?.as_ref(),
                &self.history_source_context(runtime)?,
            )?)),
            RuntimeKind::Acp | RuntimeKind::Devin => {
                Reader::Acp(self.acp_configuration(runtime, Vec::new())?)
            }
            RuntimeKind::Cohub => Reader::Cohub(Box::new(self.cohub_history_config(runtime)?)),
            RuntimeKind::Codex166 | RuntimeKind::ClaudeCode | RuntimeKind::DeepSeek => {
                Reader::Native(
                    self.history_configuration_at(runtime, self.history_source_context(runtime)?)?,
                )
            }
        };
        Ok(Self::source_key_for_reader(runtime, reader))
    }

    pub(super) fn capture_cohub_source(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<RuntimeSourceKey, RuntimeError> {
        let execution = self.resolve_runtime_execution(runtime)?;
        let resources = self
            .cached_remote_resources(
                &execution.target,
                execution.remote_resources_directory.as_deref(),
            )
            .unwrap_or_else(|| self.options.resources_directory.clone());
        let config = self.cohub_configuration_at(runtime, execution.clone(), resources, false)?;
        let mut source = Self::source_key_for_reader(runtime, Reader::Cohub(Box::new(config)));
        source.1 = Some(Arc::new(ExecutionIdentity::new(runtime, execution)));
        Ok(source)
    }

    pub(super) fn observe_cohub_source(&self, source: &RuntimeSourceKey) {
        if let (Some(identity), Reader::Cohub(config)) = (&source.1, source.reader()) {
            let execution = &identity.execution;
            self.observe_remote_resources(
                &execution.target,
                execution.remote_resources_directory.as_deref(),
                &config.resources_directory,
            );
        }
    }

    fn source_key_for_reader(runtime: &RuntimeInstance, mut reader: Reader) -> RuntimeSourceKey {
        let target = match &mut reader {
            Reader::Pi(config) => &mut config.execution,
            Reader::Native(config) => &mut config.execution,
            Reader::Acp(config) => &mut config.execution,
            Reader::Cohub(config) => &mut config.execution,
        };
        if let velune_agent_runtime::execution::ExecutionTarget::ClaudeCage(cage) = target {
            cage.cage_binary = None;
            cage.allow_host_loopback_tunnel = false;
        }
        RuntimeSourceKey(
            Arc::new(RuntimeSource {
                runtime_id: runtime.id.clone(),
                kind: runtime.type_id,
                reader,
            }),
            None,
        )
    }

    pub(super) fn launch_source_key(
        &self,
        intent: &RuntimeInstance,
        resolved: &RuntimeInstance,
    ) -> Result<RuntimeSourceKey, RuntimeError> {
        let mut source = self.runtime_source_key(resolved)?;
        if executable_health::has_launch_search(intent) {
            source.1 = Some(Arc::new(ExecutionIdentity::new(
                intent,
                self.resolve_runtime_execution(intent)?,
            )));
        }
        Ok(source)
    }

    pub(super) fn session_execution_source(
        &self,
        execution: &execution::SessionExecution,
    ) -> Result<RuntimeSourceKey, RuntimeError> {
        if let Some(captured) = &execution.captured {
            return captured
                .source
                .clone()
                .ok_or_else(|| RuntimeError::invalid("原执行没有可读取的原生来源"));
        }
        self.runtime_source_key(&execution.runtime)
    }

    pub(super) fn active_execution_source(&self) -> Result<RuntimeSourceKey, RuntimeError> {
        if let Some(execution) = self.session.execution() {
            return self.session_execution_source(execution);
        }
        self.runtime_source_key(self.active_instance()?)
    }

    pub(super) fn same_runtime_source(
        &self,
        before: &RuntimeInstance,
        after: &RuntimeInstance,
    ) -> bool {
        match (
            self.runtime_source_key(before),
            self.runtime_source_key(after),
        ) {
            (Ok(before), Ok(after)) => before == after,
            _ => false,
        }
    }
}
