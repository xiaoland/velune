use super::*;

impl CoreRuntime {
    pub(in crate::local) fn native_agent_directory(
        &self,
        runtime: &RuntimeInstance,
        target: &ExecutionTarget,
        os_home: Option<&Path>,
    ) -> Result<Option<PathBuf>, RuntimeError> {
        Self::native_agent_directory_from(
            runtime,
            target,
            &self.resolve_runtime_execution(runtime)?.home,
            os_home,
        )
    }

    pub(in crate::local) fn native_agent_directory_from(
        runtime: &RuntimeInstance,
        target: &ExecutionTarget,
        home: &RuntimeHome,
        os_home: Option<&Path>,
    ) -> Result<Option<PathBuf>, RuntimeError> {
        let managed_directory = match runtime.type_id {
            RuntimeKind::Pi => ".pi/agent",
            RuntimeKind::Codex166 => ".codex",
            RuntimeKind::ClaudeCode => ".claude",
            RuntimeKind::DeepSeek => ".dsh",
            RuntimeKind::Cohub => ".config/cohub",
            RuntimeKind::Acp => return Ok(None),
            RuntimeKind::Devin => {
                return velune_agent_runtime::devin::config_directory(
                    target,
                    os_home,
                    &ProbeBudget::new(DEFAULT_RESOURCES_PROBE_TIMEOUT),
                )
                .map(Some)
                .map_err(|error| RuntimeError::context("Devin 配置目录", error));
            }
        };
        if matches!(home, RuntimeHome::Managed { .. }) {
            Ok(Some(target.join_path(
                os_home.ok_or_else(|| RuntimeError::invalid("managed HOME 尚未解析"))?,
                Path::new(managed_directory),
            )))
        } else {
            Ok(setting_path_optional(runtime, "agentDir"))
        }
    }
}

impl ExecutionContextRead {
    pub(super) fn needs_default_observation(&self) -> bool {
        !self.target.is_local()
            && fixed_remote_resources(&self.target, self.configured_resources.as_deref()).is_none()
    }
}

pub(in crate::local) fn probe_remote_resource_directory(
    target: &ExecutionTarget,
    budget: &ProbeBudget,
) -> Result<PathBuf, RuntimeError> {
    if matches!(target, ExecutionTarget::CloudflareSandbox(_)) {
        return Ok(PathBuf::from(CLOUDFLARE_DEFAULT_RESOURCES_DIR));
    }
    let started = std::time::Instant::now();
    let budget_ms = budget
        .deadline()
        .saturating_duration_since(started)
        .as_millis();
    match target.probe_default_resources_dir(budget) {
        Ok(Some((path, true))) => Ok(path),
        Ok(Some((_, false))) | Ok(None) => Err(default_resources_unavailable()),
        Err(error) => {
            let detail = if error.code() == "timeout" {
                let execution_ms = started.elapsed().as_millis();
                format!("{error}（远端目录检查往返 {execution_ms} ms，剩余预算 {budget_ms} ms）")
            } else {
                error.to_string()
            };
            Err(environment_operation_error(
                "确定默认辅助资源目录",
                error.code(),
                detail,
            ))
        }
    }
}

pub(in crate::local) fn default_resources_unavailable() -> RuntimeError {
    RuntimeError::invalid(
        "无法在运行环境默认目录写入辅助资源，请在运行环境「高级选项」中手动指定辅助资源目录",
    )
}

pub(super) fn previous_observation_invalid(
    observation: &Option<RemoteResourcesObservation>,
) -> bool {
    observation
        .as_ref()
        .is_some_and(|item| item.path().is_none())
}

pub(in crate::local) fn fixed_remote_resources(
    target: &ExecutionTarget,
    configured: Option<&str>,
) -> Option<PathBuf> {
    configured.map(PathBuf::from).or_else(|| {
        matches!(target, ExecutionTarget::CloudflareSandbox(_))
            .then(|| PathBuf::from(CLOUDFLARE_DEFAULT_RESOURCES_DIR))
    })
}

pub(super) fn resolve_remote_resources(
    target: &ExecutionTarget,
    configured: Option<&str>,
    budget: &ProbeBudget,
) -> Result<PathBuf, RuntimeError> {
    match fixed_remote_resources(target, configured) {
        Some(directory) => Ok(directory),
        None => probe_remote_resource_directory(target, budget),
    }
}

impl CoreRuntime {
    pub(in crate::local) fn resolve_effective_remote_resources(
        &self,
        target: &ExecutionTarget,
        configured: Option<&str>,
    ) -> Result<PathBuf, RuntimeError> {
        let budget = ProbeBudget::new(DEFAULT_RESOURCES_PROBE_TIMEOUT);
        let result = resolve_remote_resources(target, configured, &budget);
        match &result {
            Ok(path) => self.observe_remote_resources(target, configured, path),
            Err(_) => self.forget_remote_resources(target),
        }
        result
    }

    pub(in crate::local) fn observe_prepared_creation_resources(
        &self,
        execution: &ResolvedExecution,
        key: &RemoteResourcesKey,
    ) {
        if key.target_identity == execution.target.target_identity_key() {
            self.observe_remote_resources(
                &execution.target,
                execution.remote_resources_directory.as_deref(),
                Path::new(&key.directory),
            );
        }
    }

    pub(in crate::local) fn cached_remote_resources(
        &self,
        target: &ExecutionTarget,
        configured: Option<&str>,
    ) -> Option<PathBuf> {
        fixed_remote_resources(target, configured).or_else(|| {
            self.remote_resources_observation(target, configured)?
                .path()
                .map(Path::to_owned)
        })
    }

    pub(super) fn remote_resources_observation(
        &self,
        target: &ExecutionTarget,
        configured: Option<&str>,
    ) -> Option<RemoteResourcesObservation> {
        if target.is_local() || fixed_remote_resources(target, configured).is_some() {
            return None;
        }
        self.observed_remote_resources
            .borrow()
            .get(&target.target_identity_key())
            .cloned()
    }

    pub(in crate::local) fn observe_remote_resources(
        &self,
        target: &ExecutionTarget,
        configured: Option<&str>,
        path: &Path,
    ) {
        if !target.is_local() && fixed_remote_resources(target, configured).is_none() {
            let identity = target.target_identity_key();
            let mut observations = self.observed_remote_resources.borrow_mut();
            let previous = observations.get(&identity);
            if previous.and_then(RemoteResourcesObservation::path) == Some(path) {
                return;
            }
            if let Some(previous) = previous {
                previous.recheck(Some(path));
                self.prepared_remote_resources
                    .borrow_mut()
                    .retain(|key| key.target_identity != identity);
            }
            observations.insert(
                identity,
                RemoteResourcesObservation {
                    directory: path.to_owned(),
                    valid: std::sync::Arc::new(AtomicBool::new(true)),
                },
            );
        }
    }

    pub(in crate::local) fn forget_remote_resources(&self, target: &ExecutionTarget) {
        let identity = target.target_identity_key();
        if let Some(previous) = self
            .observed_remote_resources
            .borrow_mut()
            .remove(&identity)
        {
            previous.recheck(None);
        }
        self.prepared_remote_resources
            .borrow_mut()
            .retain(|key| key.target_identity != identity);
    }
}

impl ExecutionPreparation {
    pub(super) fn for_home(
        target: &ExecutionTarget,
        home: &RuntimeHome,
        os_home: Option<&Path>,
    ) -> Self {
        let directories = if matches!(home, RuntimeHome::Managed { .. }) {
            vec![os_home.expect("resolved managed HOME").to_owned()]
        } else {
            Vec::new()
        };
        Self {
            target: target.clone(),
            directories,
            resources: None,
        }
    }

    pub(super) fn capture_remote_resources(
        &mut self,
        directory: PathBuf,
        agent_dir: Option<&Path>,
        os_home: Option<&Path>,
        local_resources: &Path,
        known_resources: &BTreeSet<RemoteResourcesKey>,
    ) -> Result<(), RuntimeError> {
        let key = self.resource_key(&directory, agent_dir, os_home)?;
        if !known_resources.contains(&key) {
            self.resources = Some(RemoteResourcesPreparation::Resolved {
                key,
                local_resources: local_resources.to_owned(),
            });
        }
        Ok(())
    }

    pub(super) fn resource_key(
        &self,
        directory: &Path,
        agent_dir: Option<&Path>,
        os_home: Option<&Path>,
    ) -> Result<RemoteResourcesKey, RuntimeError> {
        let directory = remote_path_text(&self.target, directory)?;
        let path = posix_components(directory);
        if agent_dir
            .map(|root| remote_path_text(&self.target, root))
            .transpose()?
            .is_some_and(|root| path.starts_with(&posix_components(root)))
            || os_home
                .map(|home| remote_path_text(&self.target, home))
                .transpose()?
                .is_some_and(|home| path == posix_components(home))
        {
            return Err(RuntimeError::invalid(
                "远端辅助资源目录必须独立于运行时 HOME 与原生配置目录",
            ));
        }
        Ok(RemoteResourcesKey {
            target_identity: self.target.target_identity_key(),
            directory: directory.to_owned(),
        })
    }

    pub(super) fn install_resources(
        &self,
        key: &RemoteResourcesKey,
        local: &Path,
    ) -> Result<(), RuntimeError> {
        velune_agent_runtime::execution::install_resources(&self.target, local, key.directory())
            .map_err(|error| environment_operation_error("远端辅助资源安装", error.code(), &error))
    }

    pub(in crate::local) fn prepare(&self) -> Result<Option<RemoteResourcesKey>, RuntimeError> {
        self.prepare_with_known_resources(&BTreeSet::new())
    }

    pub(in crate::local) fn resolve_default_resources(
        &self,
    ) -> Result<Option<RemoteResourcesKey>, RuntimeError> {
        match &self.resources {
            Some(RemoteResourcesPreparation::Default(default)) => {
                self.resolve_default_resource_key(default).map(Some)
            }
            _ => Ok(None),
        }
    }

    fn prepare_default(
        &self,
        default: &DefaultResourcesPreparation,
        known: &BTreeSet<RemoteResourcesKey>,
    ) -> Result<RemoteResourcesKey, RuntimeError> {
        let key = self.resolve_default_resource_key(default)?;
        if !known.contains(&key)
            && (previous_observation_invalid(&default.previous_observation)
                || !default.known_resources.contains(&key))
        {
            self.install_resources(&key, &default.local_resources)?;
        }
        // The reader needs this operation's resolved directory even after an installation hit.
        Ok(key)
    }

    fn resolve_default_resource_key(
        &self,
        default: &DefaultResourcesPreparation,
    ) -> Result<RemoteResourcesKey, RuntimeError> {
        // Allow the SSH connection's full 10 s timeout plus guest startup.
        let budget = ProbeBudget::new(std::time::Duration::from_secs(15));
        let directory = probe_remote_resource_directory(&self.target, &budget);
        if let Some(previous) = &default.previous_observation {
            previous.recheck(directory.as_deref().ok());
        }
        self.resource_key(
            &directory?,
            default.agent_dir.as_deref(),
            default.os_home.as_deref(),
        )
    }

    pub(in crate::local) fn prepare_directories(
        &self,
        budget: &ProbeBudget,
    ) -> Result<(), RuntimeError> {
        for directory in &self.directories {
            self.target
                .create_dir_all_with_budget(directory, budget)
                .map_err(|error| {
                    environment_operation_error("managed HOME 初始化", error.code(), &error)
                })?;
        }
        Ok(())
    }

    pub(in crate::local) fn prepare_with_known_resources(
        &self,
        known: &BTreeSet<RemoteResourcesKey>,
    ) -> Result<Option<RemoteResourcesKey>, RuntimeError> {
        for directory in &self.directories {
            self.target.create_dir_all(directory).map_err(|error| {
                environment_operation_error("managed HOME 初始化", error.code(), &error)
            })?;
        }
        match &self.resources {
            Some(RemoteResourcesPreparation::Default(default)) => {
                self.prepare_default(default, known).map(Some)
            }
            Some(RemoteResourcesPreparation::Resolved {
                key,
                local_resources,
            }) if !known.contains(key) => {
                self.install_resources(key, local_resources)?;
                Ok(Some(key.clone()))
            }
            _ => Ok(None),
        }
    }
}

fn remote_path_text<'a>(target: &ExecutionTarget, path: &'a Path) -> Result<&'a str, RuntimeError> {
    target
        .validate_path(path)
        .map_err(|error| RuntimeError::context("远端资源与配置根目录", error))?;
    Ok(path.to_str().expect("validated POSIX path"))
}

pub(super) fn posix_components(path: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts
}
