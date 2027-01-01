mod background;
mod bootstrap;
pub(crate) use background::BackgroundProbeBatch;

use super::*;
use crate::runtime_discovery::executable_candidates;
use ExecutableFailure::*;
use ExecutableField::{Binary, NodeBinary};
use std::{
    borrow::Cow,
    sync::{Arc, Mutex},
    task::Waker,
    time::{Duration, Instant},
};
use velune_agent_runtime::{
    execution::{
        ExecutableFile, ExecutablePreparation, ExecutionTarget, RuntimeEnvironmentSettings,
    },
    probe::ProbeBudget,
    version,
};
use velune_application_api::{
    ExecutableCandidate, ExecutableFailure, ExecutableField, ExecutableSource, FOLLOW_SEARCH,
    HarnessExecutableHealth, HarnessExecutableHealthMap, ResolvedExecutable,
};

mod launch;
pub(super) use launch::{LaunchLocation, resolve_launch};

mod location;
use location::{checked_node_version, expects_node, searched_file};

pub(crate) const EXECUTABLE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const EXECUTABLE_METADATA: &str = r#"
import os, stat, sys
try:
    info = os.stat(sys.argv[1])
except (FileNotFoundError, NotADirectoryError):
    print("missing")
else:
    print("file" if stat.S_ISREG(info.st_mode) and (sys.argv[2] == "script" or os.access(sys.argv[1], os.X_OK)) else "invalid")
"#;

#[derive(Clone, PartialEq, Eq)]
struct Location {
    target: ExecutionTarget,
    home: Option<PathBuf>,
    environment: RuntimeEnvironmentSettings,
}

#[derive(Clone)]
pub(crate) struct ExecutableProbe {
    runtime: RuntimeInstance,
    generation: u64,
    location: Result<Location, String>,
}

#[derive(Clone)]
pub(crate) struct ExecutableObservation {
    runtime: RuntimeInstance,
    generation: u64,
    diagnostic: Option<String>,
    location: Result<Location, String>,
    resolved: Vec<ResolvedExecutable>,
    failure: Option<ExecutableFailure>,
    started: Instant,
    files: BTreeMap<String, ExecutableFile>,
}

pub(super) type ExecutableObservations = Arc<Mutex<BTreeMap<String, ExecutableObservation>>>;

#[derive(Clone, Default)]
pub(super) struct LaunchHealth {
    observations: ExecutableObservations,
    wake: Option<Waker>,
    generations: BTreeMap<String, u64>,
}

pub(super) struct LaunchRuntime<'a> {
    pub(super) runtime: Cow<'a, RuntimeInstance>,
    pub(super) binary_version: Option<String>,
    pub(super) resources: Option<PathBuf>,
}

impl std::ops::Deref for LaunchRuntime<'_> {
    type Target = RuntimeInstance;

    fn deref(&self) -> &Self::Target {
        &self.runtime
    }
}

impl LaunchRuntime<'_> {
    pub(super) fn into_owned(self) -> RuntimeInstance {
        self.runtime.into_owned()
    }
}

impl ExecutableProbe {
    pub(crate) fn same_check(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.location == other.location
            && self.runtime.type_id == other.runtime.type_id
            && [Binary, NodeBinary].iter().all(|field| {
                self.runtime.settings.get(field.key()) == other.runtime.settings.get(field.key())
            })
    }

    pub(crate) fn runtime_id(&self) -> &str {
        &self.runtime.id
    }

    pub(crate) fn use_observation(self, result: &ExecutableObservation) -> ExecutableObservation {
        ExecutableObservation {
            runtime: self.runtime,
            generation: self.generation,
            location: self.location,
            ..result.clone()
        }
    }

    pub(crate) fn candidates(
        self,
        field: ExecutableField,
    ) -> Result<Vec<ExecutableCandidate>, RuntimeError> {
        let location = self
            .location
            .map_err(|error| RuntimeError::invalid_message(error))?;
        let kind = self.runtime.type_id;
        let search = field.command(kind);
        let budget = ProbeBudget::new(Duration::from_secs(8));
        let paths = if let Some(command) = search {
            executable_candidates(
                &location.target,
                &location.environment,
                location.home.as_deref(),
                command,
                version::variant(kind).family_id,
                false,
                &budget,
            )
            .map_err(|error| RuntimeError::context("重新检测", error))?
        } else {
            Vec::new()
        };
        let node = if field == Binary && matches!(kind, RuntimeKind::Pi | RuntimeKind::DeepSeek) {
            Some(location.entry(&self.runtime, NodeBinary, &budget))
        } else {
            None
        };
        Ok(paths
            .into_iter()
            .map(|path| {
                let executable = if location.target.is_local() {
                    local_executable_metadata(&path, false).is_ok_and(|state| state == "file")
                } else {
                    true
                };
                let result = if !executable {
                    Err(NotExecutable {
                        field,
                        path: path.to_string_lossy().into_owned(),
                    })
                } else if field == NodeBinary {
                    location.node_version(kind, &path, &budget).map(Some)
                } else {
                    match &node {
                        Some(Err(reason)) => Err(reason.clone()),
                        _ => location
                            .binary_version(
                                kind,
                                &path,
                                node.as_ref()
                                    .and_then(|n| n.as_ref().ok())
                                    .map(|n| n.0.as_path()),
                                &budget,
                            )
                            .map(|installation| installation.map(|(version, _)| version)),
                    }
                };
                let (version, reason) = match result {
                    Ok(version) => (version, None),
                    Err(reason) => {
                        let version = match &reason {
                            VersionOutOfRange { detected, .. }
                            | NodeVersionUnsupported { detected, .. } => Some(detected.clone()),
                            _ => None,
                        };
                        (version, Some(reason))
                    }
                };
                ExecutableCandidate {
                    path: path.to_string_lossy().into_owned(),
                    version,
                    supported: reason.is_none(),
                    reason,
                }
            })
            .collect())
    }
}

fn searches(runtime: &RuntimeInstance) -> impl Iterator<Item = ExecutableField> + '_ {
    [Binary, NodeBinary].into_iter().filter(|field| {
        runtime
            .settings
            .get(field.key())
            .is_some_and(|value| value == FOLLOW_SEARCH)
    })
}

pub(super) fn has_launch_search(runtime: &RuntimeInstance) -> bool {
    searches(runtime).next().is_some()
}

pub(super) fn connect_native_launch(
    health: LaunchHealth,
    runtime: &RuntimeInstance,
    config: NativeConfig,
    binary_version: Option<String>,
) -> velune_agent_runtime::native::Result<NativeSession> {
    let mut session = NativeSession::connect_with_observed_version(config, binary_version)?;
    configure_native_restart(health, runtime, &mut session);
    Ok(session)
}

pub(super) fn configure_native_restart(
    health: LaunchHealth,
    runtime: &RuntimeInstance,
    session: &mut NativeSession,
) {
    if has_launch_search(runtime) {
        let runtime = runtime.clone();
        session.refresh_executables_on_restart(move |config| {
            let resolve = || {
                let resolved = resolve_launch(
                    &health,
                    &runtime,
                    LaunchLocation {
                        target: &config.execution,
                        home: config.os_home.as_deref(),
                        environment: &config.environment_settings,
                    },
                    None,
                    false,
                    &ProbeBudget::new(EXECUTABLE_PROBE_TIMEOUT),
                )?;
                Ok::<_, RuntimeError>(velune_agent_runtime::native::RefreshedExecutables {
                    binary: setting_path(&resolved, "binary")?,
                    node: setting_path_optional(&resolved, "nodeBinary"),
                    binary_version: resolved.binary_version,
                })
            };
            resolve().map_err(|error| {
                velune_agent_runtime::execution::Error::Execution {
                    code: "executable_unavailable",
                    detail: error.to_string(),
                }
                .into()
            })
        });
    }
}

impl ExecutableObservation {
    fn version(&self, field: ExecutableField) -> Option<String> {
        self.resolved
            .iter()
            .find(|entry| entry.field == field)?
            .version
            .clone()
    }

    pub(crate) fn health(&self) -> HarnessExecutableHealth {
        match &self.failure {
            Some(reason) => {
                let mut health =
                    HarnessExecutableHealth::unavailable(reason.clone()).for_runtime(&self.runtime);
                if let Some(detail) = &self.diagnostic
                    && let HarnessExecutableHealth::Unavailable { message, .. } = &mut health
                {
                    *message = detail.clone();
                }
                health
            }
            None => HarnessExecutableHealth::Available {
                resolved: self.resolved.clone(),
            },
        }
    }
}

fn failed_field(failure: &ExecutableFailure) -> Option<ExecutableField> {
    match failure {
        PinnedPathMissing { field, .. }
        | NotExecutable { field, .. }
        | SearchNotFound { field, .. }
        | VersionOutOfRange { field, .. }
        | NodeMissing { field, .. }
        | NodeVersionUnsupported { field, .. }
        | ProbeTimeout { field, .. }
        | InstallationInvalid { field, .. }
        | VersionProbeFailed { field, .. } => Some(*field),
        AuthenticationRequired { .. } | Unknown { .. } => None,
    }
}

impl LaunchHealth {
    fn publish(&self, observation: ExecutableObservation) {
        let changed =
            store_executable_observation(&mut self.observations.lock().unwrap(), observation);
        if changed && let Some(wake) = &self.wake {
            wake.wake_by_ref();
        }
    }
}

fn local_executable_metadata(path: &Path, script: bool) -> std::io::Result<&'static str> {
    match fs::metadata(path) {
        Ok(meta) => {
            #[cfg(unix)]
            let permitted = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o111 != 0
            };
            #[cfg(windows)]
            let permitted = path
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("exe")
                        || ext.eq_ignore_ascii_case("cmd")
                        || ext.eq_ignore_ascii_case("bat")
                });
            Ok(if meta.is_file() && (script || permitted) {
                "file"
            } else {
                "invalid"
            })
        }
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok("missing")
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => Ok("invalid"),
        Err(err) => Err(err),
    }
}

fn map_probe_error(
    field: ExecutableField,
    path: Option<&Path>,
    code: &str,
    detail: String,
) -> ExecutableFailure {
    let path = path.map(|path| path.to_string_lossy().into_owned());
    match code {
        "timeout" => ProbeTimeout { field, path },
        "entrypoint_missing"
        | "package_missing"
        | "launcher_unsupported"
        | "invalid_package"
        | "installation_resolution_failed" => InstallationInvalid {
            field,
            path: path.unwrap_or_default(),
            code: code.into(),
            detail,
        },
        "version_probe_failed" | "process_exit" => VersionProbeFailed {
            field,
            path: path.unwrap_or_default(),
            detail,
        },
        _ => Unknown { detail },
    }
}

fn store_executable_observation(
    cache: &mut BTreeMap<String, ExecutableObservation>,
    observation: ExecutableObservation,
) -> bool {
    let current = cache.get(&observation.runtime.id);
    if current.is_some_and(|value| {
        value.generation > observation.generation
            || (value.generation == observation.generation && value.started > observation.started)
    }) {
        return false;
    }
    let changed = current.is_none_or(|value| {
        value.failure != observation.failure
            || value.diagnostic != observation.diagnostic
            || (value.failure.is_none() && value.resolved != observation.resolved)
    });
    cache.insert(observation.runtime.id.clone(), observation);
    changed
}

impl CoreRuntime {
    fn executable_generation(&self, id: &str) -> u64 {
        self.executable_config_generations
            .get(id)
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn advance_executable_config(&mut self, changed: &BTreeSet<String>) {
        if changed.is_empty() {
            return;
        }
        self.executable_config_generation = self.executable_config_generation.wrapping_add(1);
        for id in changed {
            self.executable_config_generations
                .insert(id.clone(), self.executable_config_generation);
        }
        self.executable_config_generations.retain(|id, _| {
            self.runtime_instances
                .iter()
                .any(|runtime| &runtime.id == id)
        });
    }

    pub(crate) fn executable_probe(&self, runtime: &RuntimeInstance) -> ExecutableProbe {
        let location = self.resolve_runtime_execution(runtime).and_then(|context| {
            let (target, home) = self.runtime_location_from(runtime, &context)?;
            Ok(Location {
                target,
                home,
                environment: context.environment_settings,
            })
        });
        ExecutableProbe {
            runtime: runtime.clone(),
            generation: self.executable_generation(&runtime.id),
            location: location.map_err(|err| err.to_string()),
        }
    }

    pub(crate) fn has_enabled_executable_search(&self) -> bool {
        self.runtime_instances.iter().any(|runtime| {
            self.runtime_execution_enabled(runtime)
                && [Binary, NodeBinary].into_iter().any(|field| {
                    runtime
                        .settings
                        .get(field.key())
                        .is_some_and(|value| value == FOLLOW_SEARCH)
                })
        })
    }

    pub(crate) fn executable_probes(&self) -> Vec<ExecutableProbe> {
        self.runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime))
            .map(|runtime| self.executable_probe(runtime))
            .collect()
    }

    pub(crate) fn executable_probe_for_published(
        &self,
        published: &RuntimeInstance,
    ) -> Result<ExecutableProbe, RuntimeError> {
        let record = |runtime: &RuntimeInstance| {
            let mut record = super::configuration::published_runtime(runtime);
            record.settings.remove("execution");
            record
        };
        let runtime = self
            .resolve_runtime_address(&published.id)
            .configured_instance()?;
        if record(runtime) != record(published) {
            return Err(RuntimeError::invalid("运行时配置已改变，请刷新后重试"));
        }
        Ok(self.executable_probe(runtime))
    }

    pub(super) fn launch_health(&self) -> LaunchHealth {
        LaunchHealth {
            observations: self.executable_health.clone(),
            generations: self.executable_config_generations.clone(),
            wake: self.owner_waker(OwnerEvent::ExecutableHealth),
        }
    }

    pub(crate) fn observe_executables(&self, mut observations: Vec<ExecutableObservation>) -> bool {
        observations.retain(|observation| self.current_executable_observation(observation));
        let mut changed = false;
        let mut cache = self.executable_health.lock().unwrap();
        cache.retain(|_, observation| self.runtime_instances.contains(&observation.runtime));
        for observation in observations {
            changed |= store_executable_observation(&mut cache, observation);
        }
        changed
    }

    fn current_executable_observation(&self, observation: &ExecutableObservation) -> bool {
        self.executable_generation(&observation.runtime.id) == observation.generation
            && self.runtime_instances.contains(&observation.runtime)
            && self.executable_probe(&observation.runtime).location == observation.location
    }

    pub(crate) fn executable_health_map(&self) -> HarnessExecutableHealthMap {
        let observations = self.executable_health.lock().unwrap().clone();
        observations
            .into_iter()
            .filter(|(_, observation)| self.current_executable_observation(observation))
            .map(|(id, observation)| (id, observation.health()))
            .collect()
    }

    fn current_cached_executable(
        &self,
        runtime: &RuntimeInstance,
    ) -> Option<ExecutableObservation> {
        let observed = self
            .executable_health
            .lock()
            .unwrap()
            .get(&runtime.id)
            .cloned()?;
        (observed.runtime == *runtime && self.current_executable_observation(&observed))
            .then_some(observed)
    }

    pub(super) fn check_cohub_history_executable(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<(), RuntimeError> {
        if let Some(observed) = self.current_cached_executable(runtime)
            && let Some(failure) = &observed.failure
        {
            // A timed-out version check cannot resolve a searched Node. With
            // a pinned local Node the history helper can use its own budget.
            let can_read_history = matches!(
                failure,
                ProbeTimeout {
                    field: NodeBinary,
                    ..
                }
            ) && !has_launch_search(runtime)
                && observed
                    .location
                    .as_ref()
                    .is_ok_and(|location| location.target.is_local());
            if !can_read_history {
                return Err(RuntimeError::executable(observed.health()));
            }
        }
        Ok(())
    }

    pub(super) fn checked_runtime<'a>(
        &self,
        runtime: &'a RuntimeInstance,
    ) -> Result<std::borrow::Cow<'a, RuntimeInstance>, RuntimeError> {
        let searches = searches(runtime).collect::<Vec<_>>();
        if searches.is_empty() {
            return Ok(Cow::Borrowed(runtime));
        }
        let observed = self.current_cached_executable(runtime).ok_or_else(|| {
            RuntimeError::executable(HarnessExecutableHealth::unknown(
                "请刷新运行时以读取搜索结果",
            ))
        })?;
        if observed.failure.is_some() {
            return Err(RuntimeError::executable(observed.health()));
        }
        let mut checked = runtime.clone();
        for field in searches {
            let entry = observed
                .resolved
                .iter()
                .find(|entry| entry.field == field)
                .ok_or_else(|| {
                    RuntimeError::executable(HarnessExecutableHealth::unknown(
                        "请刷新运行时以读取搜索结果",
                    ))
                })?;
            checked
                .settings
                .insert(field.key().into(), entry.path.clone());
        }
        Ok(Cow::Owned(checked))
    }
}

#[cfg(test)]
mod history_tests;
