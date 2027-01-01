use super::*;
use crate::{Failure, RuntimeExecution, RuntimeHome, RuntimeTransport};
use sha2::Digest;
use std::sync::atomic::{AtomicBool, Ordering};
use velune_agent_runtime::execution::{
    CLOUDFLARE_DEFAULT_RESOURCES_DIR, EnvironmentToHostLoopback, ExecutionTarget, SshTarget,
};
use velune_agent_runtime::probe::ProbeBudget;

mod preparation;

mod probes;
mod resources;
pub(super) use probes::{
    driver_action, project_capabilities, project_compute_profile, project_health,
    project_lifecycle_state,
};
pub(super) use resources::fixed_remote_resources;
pub(super) use resources::{default_resources_unavailable, probe_remote_resource_directory};
use resources::{previous_observation_invalid, resolve_remote_resources};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResolvedExecution {
    pub environment_settings: velune_agent_runtime::execution::RuntimeEnvironmentSettings,
    pub target: ExecutionTarget,
    pub home: RuntimeHome,
    pub remote_resources_directory: Option<String>,
}

impl ResolvedExecution {
    pub(super) fn allows_host_loopback(&self) -> bool {
        allows_host_loopback(&self.target)
    }
}

pub(super) fn allows_host_loopback(target: &ExecutionTarget) -> bool {
    target.capabilities().environment_to_host_loopback != EnvironmentToHostLoopback::Unsupported
}

pub(super) use crate::runtime_catalog::environment_target;

pub(super) struct ExecutionContext {
    pub launch_health: executable_health::LaunchHealth,
    pub environment_settings: velune_agent_runtime::execution::RuntimeEnvironmentSettings,
    pub target: ExecutionTarget,
    pub os_home: Option<PathBuf>,
    pub agent_dir: PathBuf,
    pub resources: PathBuf,
    pub projection: PathBuf,
}

impl ExecutionContext {
    pub(super) fn resolve_launch<'a>(
        &self,
        runtime: &'a RuntimeInstance,
        cwd: Option<&Path>,
    ) -> Result<executable_health::LaunchRuntime<'a>, RuntimeError> {
        self.resolve_launch_with_budget(
            runtime,
            cwd,
            &ProbeBudget::new(std::time::Duration::from_secs(10)),
        )
    }

    pub(super) fn resolve_launch_with_budget<'a>(
        &self,
        runtime: &'a RuntimeInstance,
        cwd: Option<&Path>,
        budget: &ProbeBudget,
    ) -> Result<executable_health::LaunchRuntime<'a>, RuntimeError> {
        super::executable_health::resolve_launch(
            &self.launch_health,
            runtime,
            executable_health::LaunchLocation {
                target: &self.target,
                home: self.os_home.as_deref(),
                environment: &self.environment_settings,
            },
            cwd,
            false,
            budget,
        )
    }
}

pub(super) struct ExecutionContextRead {
    pub target: ExecutionTarget,
    pub os_home: Option<PathBuf>,
    agent_dir: PathBuf,
    settings: velune_agent_runtime::execution::RuntimeEnvironmentSettings,
    launch_health: executable_health::LaunchHealth,
    home: RuntimeHome,
    local_resources: PathBuf,
    configured_resources: Option<String>,
    projection_root: PathBuf,
    known_resources: BTreeSet<RemoteResourcesKey>,
    previous_observation: Option<RemoteResourcesObservation>,
}

impl ExecutionContextRead {
    fn resolve(
        &self,
        observed: Option<PathBuf>,
        budget: &ProbeBudget,
    ) -> Result<ExecutionContext, RuntimeError> {
        let resources = match (&self.target, observed) {
            (ExecutionTarget::Local, _) => self.local_resources.clone(),
            (_, Some(directory)) => directory,
            (_, None) => {
                let result = resolve_remote_resources(
                    &self.target,
                    self.configured_resources.as_deref(),
                    budget,
                );
                if let Some(previous) = &self.previous_observation {
                    previous.recheck(result.as_deref().ok());
                }
                result?
            }
        };
        Ok(self.context_at(resources))
    }

    fn context_at(&self, resources: PathBuf) -> ExecutionContext {
        let projection = if self.target.is_local() {
            self.projection_root.clone()
        } else {
            self.target.join_path(&resources, &self.projection_root)
        };
        ExecutionContext {
            launch_health: self.launch_health.clone(),
            environment_settings: self.settings.clone(),
            target: self.target.clone(),
            os_home: self.os_home.clone(),
            agent_dir: self.agent_dir.clone(),
            resources,
            projection,
        }
    }

    fn preparation(
        &self,
        context: &ExecutionContext,
    ) -> Result<ExecutionPreparation, RuntimeError> {
        let mut preparation =
            ExecutionPreparation::for_home(&context.target, &self.home, context.os_home.as_deref());
        if !preparation.directories.is_empty() {
            preparation.directories.push(context.agent_dir.clone());
        }
        if !context.target.is_local() {
            let empty = BTreeSet::new();
            preparation.capture_remote_resources(
                context.resources.clone(),
                Some(&context.agent_dir),
                context.os_home.as_deref(),
                &self.local_resources,
                if previous_observation_invalid(&self.previous_observation) {
                    &empty
                } else {
                    &self.known_resources
                },
            )?;
        }
        Ok(preparation)
    }

    pub(super) fn prepare(
        &self,
        budget: &ProbeBudget,
    ) -> Result<(ExecutionContext, Option<RemoteResourcesKey>), RuntimeError> {
        let context = self.resolve(None, budget)?;
        let preparation = self.preparation(&context)?;
        let installed = preparation.prepare()?;
        let observed = if self.needs_default_observation() {
            Some(preparation.resource_key(
                &context.resources,
                Some(&context.agent_dir),
                context.os_home.as_deref(),
            )?)
        } else {
            installed
        };
        Ok((context, observed))
    }

    pub(super) fn prepare_launch<'a>(
        &self,
        runtime: &'a RuntimeInstance,
        cwd: Option<&Path>,
        budget: &ProbeBudget,
    ) -> Result<
        (
            ExecutionContext,
            Option<RemoteResourcesKey>,
            executable_health::LaunchRuntime<'a>,
        ),
        RuntimeError,
    > {
        let bundle = matches!(self.target, ExecutionTarget::Ssh(_))
            && self.needs_default_observation()
            && (cwd.is_some() || executable_health::has_launch_search(runtime));
        if !bundle {
            let (context, prepared) = self.prepare(budget)?;
            let resolved = context.resolve_launch_with_budget(runtime, cwd, budget)?;
            return Ok((context, prepared, resolved));
        }
        let mut preparation =
            ExecutionPreparation::for_home(&self.target, &self.home, self.os_home.as_deref());
        if !preparation.directories.is_empty() {
            preparation.directories.push(self.agent_dir.clone());
            preparation.prepare_directories(budget)?;
        }
        let resolved = executable_health::resolve_launch(
            &self.launch_health,
            runtime,
            executable_health::LaunchLocation {
                target: &self.target,
                home: self.os_home.as_deref(),
                environment: &self.settings,
            },
            cwd,
            true,
            budget,
        );
        if let Some(previous) = &self.previous_observation {
            previous.recheck(
                resolved
                    .as_ref()
                    .ok()
                    .and_then(|launch| launch.resources.as_deref()),
            );
        }
        let mut resolved = resolved?;
        let directory = resolved
            .resources
            .take()
            .expect("combined SSH resource observation");
        let key =
            preparation.resource_key(&directory, Some(&self.agent_dir), self.os_home.as_deref())?;
        if previous_observation_invalid(&self.previous_observation)
            || !self.known_resources.contains(&key)
        {
            preparation.install_resources(&key, &self.local_resources)?;
        }
        let context = self.resolve(Some(directory), budget)?;
        Ok((context, Some(key), resolved))
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RemoteResourcesKey {
    target_identity: String,
    directory: String,
}

impl RemoteResourcesKey {
    pub(super) fn directory(&self) -> &Path {
        Path::new(&self.directory)
    }
}

const DEFAULT_RESOURCES_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone)]
pub(super) struct RemoteResourcesObservation {
    directory: PathBuf,
    valid: std::sync::Arc<AtomicBool>,
}

impl RemoteResourcesObservation {
    fn path(&self) -> Option<&Path> {
        self.valid
            .load(Ordering::Relaxed)
            .then_some(&self.directory)
    }

    fn recheck(&self, observed: Option<&Path>) {
        // A worker can invalidate only the observation it captured at admission.
        if observed != Some(self.directory.as_path()) {
            self.valid.store(false, Ordering::Relaxed);
        }
    }
}

#[derive(Clone)]
pub(super) struct ExecutionPreparation {
    target: ExecutionTarget,
    directories: Vec<PathBuf>,
    resources: Option<RemoteResourcesPreparation>,
}

#[derive(Clone)]
enum RemoteResourcesPreparation {
    Resolved {
        key: RemoteResourcesKey,
        local_resources: PathBuf,
    },
    Default(DefaultResourcesPreparation),
}

#[derive(Clone)]
struct DefaultResourcesPreparation {
    agent_dir: Option<PathBuf>,
    os_home: Option<PathBuf>,
    local_resources: PathBuf,
    known_resources: BTreeSet<RemoteResourcesKey>,
    previous_observation: Option<RemoteResourcesObservation>,
}

#[track_caller]
pub(super) fn environment_operation_error(
    operation: &str,
    code: &str,
    error: impl std::fmt::Display,
) -> RuntimeError {
    let detail = error.to_string();
    if matches!(
        code,
        "transport"
            | "detached_transport"
            | "timeout"
            | "spawn"
            | "process_exit"
            | "unavailable"
            | velune_agent_runtime::execution::CAGE_GUEST_UNAVAILABLE
            | velune_agent_runtime::execution::CAGE_SHARE_UNMOUNTED
            | velune_agent_runtime::execution::CAGE_SHARE_REQUIRED
    ) {
        let mut failure = crate::Failure::new(
            crate::FailureClass::Unavailable,
            format!("{operation}：{detail}"),
        );
        failure.code = code.into();
        failure.phase = "runtime_environment".into();
        failure.diagnostics =
            velune_application_api::FailureDiagnostics::default().context(operation, &detail);
        RuntimeError::from(failure)
    } else {
        RuntimeError::context(operation, detail)
    }
}

impl CoreRuntime {
    pub(super) fn authenticated_environment_target(
        &self,
        runtime: &velune_application_api::AgentRuntime,
    ) -> Result<(ExecutionTarget, Option<String>), RuntimeError> {
        let (target, resources) = environment_target(runtime.spec.clone());
        let target = match target {
            ExecutionTarget::CloudflareSandbox(cloud) => ExecutionTarget::CloudflareSandbox(
                cloud.with_auth_token(self.load_environment_bearer(runtime)?),
            ),
            other => other,
        };
        Ok((target, resources))
    }

    pub(super) fn deferred_environment_target(
        &self,
        runtime: &crate::config::AgentRuntime,
    ) -> (ExecutionTarget, Option<String>) {
        let (target, resources) = environment_target(runtime.spec.clone());
        let target = match target {
            ExecutionTarget::CloudflareSandbox(cloud) => {
                let home = self.options.home_directory.clone();
                let runtime = runtime.clone();
                let scope =
                    runtime_environment_auth::environment_credential_path(&home, &runtime.id);
                ExecutionTarget::CloudflareSandbox(cloud.with_bearer_source(scope, move || {
                    runtime_environment_auth::load_environment_bearer(&home, &runtime).map_err(
                        |error| velune_agent_runtime::execution::Error::Execution {
                            code: "environment_auth_read",
                            detail: error.to_string(),
                        },
                    )
                }))
            }
            other => other,
        };
        (target, resources)
    }

    pub(super) fn resolve_runtime_execution(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ResolvedExecution, RuntimeError> {
        let (target, home, remote_resources_directory, environment_settings) =
            if let Some(harness) = self
                .agent_harnesses
                .iter()
                .find(|harness| harness.id == runtime.id)
            {
                let (_, home) =
                    crate::runtime_catalog::resolve_binding(&self.agent_runtimes, harness)?;
                let velune_application_api::HarnessRuntimeBinding::Bound { runtime_id, .. } =
                    &harness.runtime_binding
                else {
                    unreachable!("resolve_binding returned a bound environment")
                };
                if self.stopping_environments.contains_key(runtime_id) {
                    return Err(RuntimeError::busy());
                }
                let environment = self.read_agent_runtime(runtime_id)?;
                let (target, resources) = self.deferred_environment_target(&environment);
                let settings = crate::runtime_catalog::driver_environment_settings(
                    &environment.environment_settings,
                );
                (target, home, resources, settings)
            } else {
                let execution = runtime.execution()?;
                let target = match execution.transport {
                    RuntimeTransport::Local => ExecutionTarget::Local,
                    RuntimeTransport::Ssh {
                        binary,
                        destination,
                        port,
                    } => ExecutionTarget::Ssh(SshTarget {
                        binary: binary.into(),
                        destination,
                        port,
                    }),
                };
                (
                    target,
                    execution.home,
                    execution.remote_resources_directory,
                    Default::default(),
                )
            };
        target
            .validate()
            .map_err(|error| RuntimeError::context("运行位置配置", error))?;
        Ok(ResolvedExecution {
            environment_settings,
            target,
            home,
            remote_resources_directory,
        })
    }

    pub(super) fn runtime_location(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(ExecutionTarget, Option<PathBuf>), RuntimeError> {
        self.runtime_location_from(runtime, &self.resolve_runtime_execution(runtime)?)
    }

    pub(super) fn active_execution_location(
        &self,
    ) -> Result<(ExecutionTarget, Option<PathBuf>), RuntimeError> {
        if let Some(execution) = self.session.execution()
            && let Some(captured) = &execution.captured
        {
            return self.runtime_location_from(&execution.runtime, &captured.execution);
        }
        self.runtime_location(self.active_instance()?)
    }

    pub(super) fn runtime_location_from(
        &self,
        runtime: &RuntimeInstance,
        execution: &ResolvedExecution,
    ) -> Result<(ExecutionTarget, Option<PathBuf>), RuntimeError> {
        let target = &execution.target;
        let key = format!("{:x}", sha2::Sha256::digest(runtime.id.as_bytes()));
        let os_home = match &execution.home {
            RuntimeHome::Inherit => None,
            RuntimeHome::Existing { path } => Some(path.into()),
            RuntimeHome::Managed { remote_root } => Some(match target {
                ExecutionTarget::Local => {
                    self.options.home_directory.join("runtime-homes").join(&key)
                }
                _ => target.join_path(
                    Path::new(remote_root.as_deref().expect("validated remote HOME")),
                    Path::new(&key),
                ),
            }),
        };
        Ok((target.clone(), os_home))
    }

    pub(super) fn runtime_preparation(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionPreparation, RuntimeError> {
        let execution = self.resolve_runtime_execution(runtime)?;
        let (target, os_home) = self.runtime_location_from(runtime, &execution)?;
        Ok(ExecutionPreparation::for_home(
            &target,
            &execution.home,
            os_home.as_deref(),
        ))
    }

    pub(super) fn prepare_runtime_location(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(ExecutionTarget, Option<PathBuf>), RuntimeError> {
        let execution = self.resolve_runtime_execution(runtime)?;
        let (target, os_home) = self.runtime_location_from(runtime, &execution)?;
        ExecutionPreparation::for_home(&target, &execution.home, os_home.as_deref()).prepare()?;
        Ok((target, os_home))
    }

    pub(super) fn execution_context(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionContext, RuntimeError> {
        self.execution_context_from(runtime, &self.resolve_runtime_execution(runtime)?)
    }

    pub(super) fn execution_context_from(
        &self,
        runtime: &RuntimeInstance,
        execution: &ResolvedExecution,
    ) -> Result<ExecutionContext, RuntimeError> {
        self.execution_context_at(runtime, execution, None)
    }

    pub(super) fn reader_execution_context(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionContext, RuntimeError> {
        let execution = self.resolve_runtime_execution(runtime)?;
        let observed = self.cached_remote_resources(
            &execution.target,
            execution.remote_resources_directory.as_deref(),
        );
        self.execution_context_at(runtime, &execution, observed)
    }

    /// For source identity and worker planning. An implicit guest directory
    /// is resolved by the worker's history preparation for each read.
    pub(super) fn history_source_context(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionContext, RuntimeError> {
        let read = self.read_execution_context(runtime)?;
        let resources = if read.target.is_local() {
            read.local_resources.clone()
        } else {
            fixed_remote_resources(&read.target, read.configured_resources.as_deref())
                .unwrap_or_default()
        };
        Ok(read.context_at(resources))
    }

    fn execution_context_at(
        &self,
        runtime: &RuntimeInstance,
        execution: &ResolvedExecution,
        observed: Option<PathBuf>,
    ) -> Result<ExecutionContext, RuntimeError> {
        let read = self.read_execution_context_from(runtime, execution)?;
        let budget = ProbeBudget::new(DEFAULT_RESOURCES_PROBE_TIMEOUT);
        let fresh = observed.is_none();
        let context = read.resolve(observed, &budget).inspect_err(|_| {
            self.forget_remote_resources(&read.target);
        })?;
        if fresh {
            self.observe_remote_resources(
                &context.target,
                read.configured_resources.as_deref(),
                &context.resources,
            );
        }
        Ok(context)
    }

    pub(super) fn read_execution_context(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionContextRead, RuntimeError> {
        self.read_execution_context_from(runtime, &self.resolve_runtime_execution(runtime)?)
    }

    fn read_execution_context_from(
        &self,
        runtime: &RuntimeInstance,
        execution: &ResolvedExecution,
    ) -> Result<ExecutionContextRead, RuntimeError> {
        let (target, os_home) = self.runtime_location_from(runtime, execution)?;
        let key = format!("{:x}", sha2::Sha256::digest(runtime.id.as_bytes()));
        let agent_dir = Self::native_agent_directory_from(
            runtime,
            &target,
            &execution.home,
            os_home.as_deref(),
        )?
        .ok_or_else(|| RuntimeError::invalid("此运行时没有原生配置目录"))?;
        let projection = Path::new("runtime-projections").join(key);
        let projection_root = if target.is_local() {
            self.options.home_directory.join(projection)
        } else {
            projection
        };
        Ok(ExecutionContextRead {
            previous_observation: self.remote_resources_observation(
                &target,
                execution.remote_resources_directory.as_deref(),
            ),
            target,
            os_home,
            agent_dir,
            settings: execution.environment_settings.clone(),
            launch_health: self.launch_health(),
            home: execution.home.clone(),
            local_resources: self.options.resources_directory.clone(),
            configured_resources: execution.remote_resources_directory.clone(),
            projection_root,
            known_resources: self.prepared_remote_resources.borrow().clone(),
        })
    }

    pub(super) fn prepare_execution_context(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<ExecutionContext, RuntimeError> {
        let (context, preparation) = self.execution_preparation(runtime)?;
        self.prepare_captured_execution(preparation)?;
        Ok(context)
    }

    pub(super) fn prepare_captured_execution(
        &self,
        preparation: ExecutionPreparation,
    ) -> Result<(), RuntimeError> {
        if let Some(key) = preparation.prepare()? {
            self.prepared_remote_resources.borrow_mut().insert(key);
        }
        Ok(())
    }

    pub(crate) fn runtime_execution(
        &self,
        runtime_id: String,
    ) -> Result<RuntimeExecution, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance();
        if let Some(harness) = self
            .agent_harnesses
            .iter()
            .find(|item| item.id == runtime_id)
        {
            return Ok(crate::runtime_catalog::legacy_execution(
                &self.agent_runtimes,
                harness,
            )?);
        }
        Ok(runtime.execution()?)
    }

    pub(crate) fn probe_agent_runtime(
        &self,
        id: &str,
    ) -> Result<velune_application_api::RuntimeProbeReport, RuntimeError> {
        let probe = self.prepare_environment_probe(id, None)?;
        let outcome = probe.run(&ProbeBudget::new(std::time::Duration::from_secs(10)))?;
        self.finish_environment_probe(&outcome)
            .map_err(|failure| RuntimeError::context("运行环境探测", failure))?;
        Ok(outcome.report)
    }

    pub(super) fn runtime_location_label(&self, runtime: &RuntimeInstance) -> &'static str {
        match self
            .resolve_runtime_execution(runtime)
            .map(|execution| execution.target)
        {
            Ok(ExecutionTarget::Local) => "local",
            Ok(ExecutionTarget::Ssh(_)) => "ssh",
            Ok(ExecutionTarget::CloudflareSandbox(_)) => "cloudflare-sandbox",
            Ok(ExecutionTarget::ClaudeCage(_) | ExecutionTarget::ClaudeCageLocal(_)) => {
                "claude-cage"
            }
            Err(_) => "unknown",
        }
    }

    pub(crate) fn runtime_home_directory(
        &self,
        runtime_id: String,
    ) -> Result<Option<String>, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance();
        Ok(self
            .runtime_location(runtime)?
            .1
            .map(|home| home.to_string_lossy().into_owned()))
    }

    pub(super) fn validate_runtime_cwd(
        &self,
        runtime: &RuntimeInstance,
        cwd: &Path,
    ) -> Result<(), RuntimeError> {
        let (target, _) = self.runtime_location(runtime)?;
        if target.validate_path(cwd).is_err()
            || !target.is_directory(cwd).map_err(|error| {
                environment_operation_error("会话工作目录检查", error.code(), &error)
            })?
        {
            return Err(RuntimeError::invalid(
                "会话工作目录必须是执行机器上的已有绝对目录",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EnvironmentProbe {
    credential_source: Option<(PathBuf, velune_application_api::AgentRuntime)>,
    target: ExecutionTarget,
    resources: Option<PathBuf>,
    startup: CageStartupObservation,
    key: EnvironmentProbeKey,
}

#[derive(Clone, PartialEq, Eq)]
struct EnvironmentProbeKey {
    runtime_id: String,
    saved_generation: Option<u64>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum CageStartupObservation {
    None,
    Starting,
    Failed(String),
}

pub(crate) struct EnvironmentProbeOutcome {
    saved_generation: Option<u64>,
    report: velune_application_api::RuntimeProbeReport,
    ssh_default_resources: Option<(ExecutionTarget, Option<PathBuf>)>,
}

#[cfg(test)]
mod tests {
    use super::resources::posix_components;

    #[test]
    fn remote_resource_paths_compare_posix_components() {
        let native = posix_components("/home/agent/.claude");
        assert!(posix_components("/home/agent/shared/../.claude//./helpers").starts_with(&native));
        assert!(!posix_components("/home/agent/.claude/../helpers").starts_with(&native));
        assert!(!posix_components(r"/home/agent/.claude\helpers").starts_with(&native));
        assert_eq!(
            posix_components("/../home//agent/."),
            posix_components("/home/agent")
        );
    }
}
