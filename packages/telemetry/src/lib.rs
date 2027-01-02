mod config;
mod context;
mod diagnostic_format;
mod health;
mod local_log;
mod mcp;
mod operation;
mod operation_summary;
pub use local_log::{JournalError, LocalJournal, LocalLogHealth};
pub use mcp::*;
pub use operation::{CorrelationGap, Operation, Outcome, TraceParent};
pub use velune_application_api::FailureClass;
mod probe;
mod problems;
pub use problems::{
    DiagnosticProblem, ProblemActivity, ProblemEvent, ProblemRecord, ProblemSnapshot, ProblemStatus,
};
mod reconfiguration;
mod sdk;
mod settings;
pub use settings::TelemetrySettings;
mod sdk_diagnostics;
mod transport;
#[cfg(windows)]
mod windows_private;

#[cfg(windows)]
pub fn protect_private_path(path: &std::path::Path, directory: bool) -> std::io::Result<()> {
    windows_private::protect(path, directory)
}
#[cfg(any(test, feature = "test-receiver"))]
pub mod test_receiver;
#[cfg(test)]
mod wire_tests;

use config::Stored;
pub use config::{TelemetryPreference, TelemetryProfile};
pub use context::TraceCarrier;
pub use health::TelemetryExportHealth;
pub use opentelemetry::trace::SpanKind;
pub use probe::TelemetryTestResult;

uniffi::setup_scaffolding!();

pub type HeaderMap = std::collections::BTreeMap<String, String>;
uniffi::custom_type!(HeaderMap, std::collections::HashMap<String, String>, {
    remote,
    lower: |map| map.into_iter().collect(),
    try_lift: |map| Ok(map.into_iter().collect()),
});
use sdk::{Generation, LocalWriter};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub type Result<T> = std::result::Result<T, Error>;
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("遥测地址必须是无认证、路径或查询参数的 HTTP(S) gRPC 地址")]
    InvalidEndpoint,
    #[error("遥测采样率必须在 0 到 1 之间")]
    InvalidSampling,
    #[error("遥测认证 metadata 格式或大小无效")]
    InvalidHeaders,
    #[error("遥测配置过大")]
    TooLarge,
    #[error("启用遥测需要接收端配置")]
    MissingProfile,
    #[error("问题事件缺少有效的标识或上下文")]
    InvalidProblemEvent,
    #[error("问题事件过大")]
    ProblemEventTooLarge,
    #[error("遥测配置格式不受支持；原文件已保留")]
    StorageFormat,
    #[error("遥测配置已改变，请重新读取后保存")]
    Conflict,
    #[error("遥测候选配置不存在或已过期")]
    NoPreparation,
    #[error("无法准备遥测传输")]
    Transport,
    #[error("遥测关联上下文无效")]
    InvalidContext,
    #[error("无法创建遥测随机标识")]
    Random,
    #[error("遥测状态不可用")]
    Unavailable,
    #[error("遥测客户端已关闭")]
    Closed,
    #[error("遥测存储失败：{0}")]
    Io(#[from] std::io::Error),
    #[error("遥测文件无法解析")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TelemetryIdentity {
    pub service_name: String,
    pub version: String,
    pub platform: String,
    pub environment: String,
    pub instance_id: String,
    pub run_id: Option<String>,
}
impl TelemetryIdentity {
    pub fn new(platform: &str, version: &str) -> Result<Self> {
        if !matches!(
            platform,
            "macos" | "windows" | "ios" | "android" | "host" | "test"
        ) || version.len() > 128
        {
            return Err(Error::StorageFormat);
        }
        Ok(Self {
            service_name: format!("velune.{platform}"),
            version: version.into(),
            platform: platform.into(),
            environment: "production".into(),
            instance_id: config::random_id()?,
            run_id: None,
        })
    }
}

#[derive(Clone, Serialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySnapshot {
    pub revision: u64,
    pub preference: TelemetryPreference,
    pub endpoint: Option<String>,
    pub has_authentication: bool,
    pub sample_ratio: f64,
    pub development_override: bool,
    pub rust_active_revision: Option<u64>,
    pub native_active_revision: Option<u64>,
    pub native_applied_revision: Option<u64>,
    pub applied: bool,
    pub status: String,
    pub instance_id: String,
    pub updated_unix_ms: u64,
    pub process_id: u32,
    pub run_id: Option<String>,
    pub execution: Option<TelemetryExecution>,
    pub status_write_failed: bool,
    pub configuration_available: bool,
    pub rust_export: TelemetryExportHealth,
    pub native_export: TelemetryExportHealth,
}

#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryExecution {
    pub active_turns: u64,
    pub observed_unix_ms: u64,
    pub owner_available: bool,
}
pub(crate) type ExecutionState = Arc<Mutex<Option<TelemetryExecution>>>;

struct Candidate {
    id: String,
    stored: Stored,
    generation: Option<Arc<Generation>>,
    created: Instant,
}
struct State {
    stored: Stored,
    active: Option<Arc<Generation>>,
    candidate: Option<Candidate>,
    native_revision: Option<u64>,
    committed_id: Option<String>,
    status: &'static str,
    native_export: TelemetryExportHealth,
}
pub struct ClientTelemetry {
    directory: PathBuf,
    problem_runtime: std::sync::OnceLock<Arc<Mutex<problems::ProblemRuntime>>>,
    identity: TelemetryIdentity,
    development: Option<TelemetryProfile>,
    development_unavailable: bool,
    state: Mutex<State>,
    writer: Option<LocalWriter>,
    local_dispatch: tracing::Dispatch,
    summaries: Arc<operation_summary::Summaries>,
    runtime: RuntimeOwner,
    status_write_failed: std::sync::atomic::AtomicBool,
    status_writer: Mutex<()>,
    file_lock: Mutex<Option<std::fs::File>>,
    configuration_available: bool,
    service: bool,
    current: Mutex<Option<Arc<Generation>>>,
    shared_profile: Mutex<Option<TelemetryProfile>>,
    sdk_diagnostics: Arc<sdk_diagnostics::Diagnostics>,
    execution: ExecutionState,
    status_changes: Arc<tokio::sync::watch::Sender<()>>,
}

#[derive(uniffi::Record)]
pub struct TelemetryPreparation {
    pub id: String,
    pub revision: u64,
    pub profile: Option<TelemetryProfile>,
    pub identity: TelemetryIdentity,
}

enum StorageMode<'a> {
    Client {
        local_logs: bool,
        development_profile: Option<&'a Path>,
    },
    Service,
}

impl ClientTelemetry {
    pub fn open(
        home: &Path,
        identity: TelemetryIdentity,
        local_logs: bool,
        development_profile: Option<&Path>,
    ) -> Result<Arc<Self>> {
        Self::open_inner(
            home,
            identity,
            StorageMode::Client {
                local_logs,
                development_profile,
            },
        )
    }

    /// The service profile is process-local and never copied to client preferences.
    pub fn open_service(
        state_dir: &Path,
        identity: TelemetryIdentity,
        profile: Option<TelemetryProfile>,
    ) -> Result<Arc<Self>> {
        if let Some(profile) = &profile {
            profile.validate()?;
        }
        let owner = Self::open_inner(state_dir, identity, StorageMode::Service)?;
        {
            let mut state = owner.lock()?;
            state.stored.revision = 1;
            state.stored.preference = if profile.is_some() {
                TelemetryPreference::On
            } else {
                TelemetryPreference::Off
            };
            if let Some(profile) = profile {
                state.active = Some(Arc::new(Generation::prepare(&owner, &profile, 1)?));
                state.stored.profile = Some(profile);
            }
        }
        owner.confirm_native(1, true)?;
        Ok(owner)
    }
    fn open_inner(
        home: &Path,
        mut identity: TelemetryIdentity,
        mode: StorageMode<'_>,
    ) -> Result<Arc<Self>> {
        let service = matches!(mode, StorageMode::Service);
        let (local_logs, development_profile) = match mode {
            StorageMode::Client {
                local_logs,
                development_profile,
            } => (local_logs, development_profile),
            StorageMode::Service => (true, None),
        };
        if !home.is_absolute() {
            return Err(Error::StorageFormat);
        }
        let directory = home.join("telemetry");
        let (stored, configuration_available) = if service {
            (Stored::empty()?, false)
        } else {
            match config::read::<Stored>(&directory.join("config.json")) {
                Ok(stored) if stored.validate().is_ok() => (stored, true),
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                    (Stored::empty()?, true)
                }
                _ => (Stored::empty()?, false),
            }
        };
        let (development, development_unavailable) = match development_profile
            .map(config::read::<TelemetryProfile>)
            .transpose()
        {
            Ok(profile)
                if profile
                    .as_ref()
                    .is_none_or(|profile| profile.validate().is_ok()) =>
            {
                (profile, false)
            }
            _ => (None, true),
        };
        if development.is_some() {
            identity.environment = "development".into();
        }
        let writer = if local_logs {
            let logs = home.join("logs");
            std::fs::create_dir_all(home)?;
            Some(LocalWriter::new(logs)?)
        } else {
            None
        };
        let local_dispatch = sdk::local_dispatch(writer.clone());
        let shared_profile = Mutex::new(stored.profile.clone());
        let sdk_diagnostics = sdk_diagnostics::Diagnostics::new(
            directory.join("sdk-diagnostics.json"),
            identity.instance_id.clone(),
        );
        let owner = Arc::new(Self {
            directory,
            problem_runtime: Default::default(),
            identity,
            development,
            development_unavailable,
            state: Mutex::new(State {
                stored,
                active: None,
                candidate: None,
                native_revision: None,
                committed_id: None,
                status: if configuration_available {
                    "inactive"
                } else {
                    "configuration_unavailable"
                },
                native_export: TelemetryExportHealth::default(),
            }),
            writer,
            local_dispatch,
            summaries: Arc::default(),
            runtime: RuntimeOwner(Some(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .thread_name("velune-telemetry")
                    .build()?,
            )),
            status_write_failed: std::sync::atomic::AtomicBool::new(false),
            status_writer: Mutex::new(()),
            file_lock: Mutex::new(None),
            configuration_available,
            service,
            current: Mutex::new(None),
            shared_profile,
            sdk_diagnostics,
            execution: Arc::new(Mutex::new(None)),
            status_changes: Arc::new(tokio::sync::watch::channel(()).0),
        });
        let weak = Arc::downgrade(&owner);
        owner.runtime.spawn(async move {
            let mut ticks = tokio::time::interval(Duration::from_secs(15));
            ticks.tick().await;
            loop {
                ticks.tick().await;
                let Some(owner) = weak.upgrade() else { break };
                if owner.lock().is_ok_and(|state| state.status == "stopped") {
                    break;
                }
                owner.flush_summaries(false);
                owner.write_status();
            }
        });
        Ok(owner)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, State>> {
        self.state.lock().map_err(|_| Error::Unavailable)
    }
    fn effective(&self, stored: &Stored) -> Option<TelemetryProfile> {
        match stored.preference {
            TelemetryPreference::Off => None,
            TelemetryPreference::On => stored.profile.clone(),
            TelemetryPreference::Unset => self.development.clone(),
        }
    }
    pub fn snapshot(&self) -> Result<TelemetrySnapshot> {
        let state = self.lock()?;
        let profile = self
            .effective(&state.stored)
            .or_else(|| state.stored.profile.clone());
        let rust_revision = state
            .active
            .as_ref()
            .filter(|_| state.native_revision == Some(state.stored.revision))
            .map(|g| g.revision);
        Ok(TelemetrySnapshot {
            revision: state.stored.revision,
            preference: state.stored.preference,
            endpoint: profile.as_ref().map(|p| p.endpoint.clone()),
            has_authentication: profile.as_ref().is_some_and(|p| !p.headers.is_empty()),
            sample_ratio: profile.as_ref().map_or(1.0, |p| p.sample_ratio),
            development_override: state.stored.preference == TelemetryPreference::Unset
                && self.development.is_some(),
            rust_active_revision: rust_revision,
            native_active_revision: state.active.as_ref().and(state.native_revision),
            native_applied_revision: state.native_revision,
            applied: self.applied(&state),
            status: if !matches!(state.status, "awaiting_native" | "stopped")
                && self.development_unavailable
                && state.stored.preference == TelemetryPreference::Unset
            {
                "development_configuration_unavailable".into()
            } else {
                state.status.into()
            },
            instance_id: self.identity.instance_id.clone(),
            updated_unix_ms: now_ms(),
            process_id: std::process::id(),
            run_id: self.identity.run_id.clone(),
            execution: self
                .execution
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            status_write_failed: self
                .status_write_failed
                .load(std::sync::atomic::Ordering::Relaxed),
            configuration_available: self.configuration_available || self.service,
            rust_export: state
                .active
                .as_ref()
                .map(|g| g.health.lock().unwrap_or_else(|e| e.into_inner()).clone())
                .unwrap_or_default(),
            native_export: state.native_export.clone(),
        })
    }
    pub fn observe_status(self: &Arc<Self>) -> StatusObserver {
        StatusObserver {
            owner: self.clone(),
            pending: tokio::sync::Mutex::new((true, self.status_changes.subscribe())),
            cancelled: tokio::sync::watch::channel(false).0,
        }
    }

    pub fn local_log_health(&self) -> Option<LocalLogHealth> {
        self.writer.as_ref().map(LocalWriter::health)
    }
    pub fn dispatch(&self) -> tracing::Dispatch {
        self.current
            .lock()
            .ok()
            .and_then(|current| current.as_ref().map(|g| g.dispatch.clone()))
            .unwrap_or_else(|| self.local_dispatch.clone())
    }
    pub fn observe_execution(&self, active_turns: u64) {
        *self.execution.lock().unwrap_or_else(|e| e.into_inner()) = Some(TelemetryExecution {
            active_turns,
            observed_unix_ms: now_ms(),
            owner_available: true,
        });
    }
    pub fn execution_owner_unavailable(&self) {
        if let Some(snapshot) = self
            .execution
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            snapshot.owner_available = false;
        }
    }
    pub fn active_revision(&self) -> Option<u64> {
        self.current
            .lock()
            .ok()
            .and_then(|current| current.as_ref().map(|g| g.revision))
    }
    fn flush_summaries(&self, force: bool) {
        self.summaries.flush(&self.local_dispatch, force);
        if let Some(generation) = self
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            generation.summaries.flush(&generation.dispatch, force);
        }
    }

    pub fn flush(&self) -> bool {
        self.flush_summaries(true);
        let sdk = self
            .lock()
            .ok()
            .and_then(|s| s.active.clone())
            .is_none_or(|g| g.flush());
        let local = self
            .writer
            .as_ref()
            .is_none_or(|writer| writer.flush().is_ok());
        sdk && local
    }
    pub fn shutdown(&self) -> Result<()> {
        self.flush_summaries(true);
        let mut state = self.lock()?;
        self.current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let active = state.active.take();
        let candidate = state.candidate.take();
        state.native_revision = None;
        state.status = "stopped";
        drop(state);
        if let Some(active) = active {
            active.flush();
            active.shutdown();
        }
        if let Some(candidate) = candidate {
            self.cleanup(candidate.generation);
        }
        let persisted = self.writer.as_ref().map(LocalWriter::shutdown).transpose();
        self.write_status();
        self.status_changes.send_replace(());
        persisted?;
        Ok(())
    }
    fn cleanup(&self, generation: Option<Arc<Generation>>) {
        if let Some(generation) = generation {
            generation.revoke();
            std::thread::spawn(move || generation.shutdown());
        }
    }
    fn write_status(&self) {
        let _guard = self.status_writer.lock().unwrap_or_else(|e| e.into_inner());
        let result = self.snapshot().and_then(|snapshot| {
            let mut status = serde_json::to_value(snapshot)?;
            status["localLog"] = serde_json::to_value(self.local_log_health())?;
            config::write(&self.directory.join("status.json"), &status)
        });
        if self
            .status_write_failed
            .swap(result.is_err(), std::sync::atomic::Ordering::Relaxed)
            != result.is_err()
        {
            self.status_changes.send_replace(());
        }
    }
    fn acquire_file_lock(&self) -> Result<()> {
        let mut held = self.file_lock.lock().map_err(|_| Error::Unavailable)?;
        if held.is_some() {
            return Ok(());
        }
        config::private_directory(&self.directory)?;
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            std::fs::set_permissions(&self.directory, std::fs::Permissions::from_mode(0o700))?;
            options.mode(0o600);
        }
        let file = options.open(self.directory.join("config.lock"))?;
        file.try_lock().map_err(|_| Error::Conflict)?;
        *held = Some(file);
        Ok(())
    }
}

pub struct StatusObserver {
    owner: Arc<ClientTelemetry>,
    pending: tokio::sync::Mutex<(bool, tokio::sync::watch::Receiver<()>)>,
    cancelled: tokio::sync::watch::Sender<bool>,
}

impl StatusObserver {
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    pub fn next_change(&self) -> Result<TelemetrySnapshot> {
        let mut cancelled = self.cancelled.subscribe();
        self.owner.runtime.block_on(async {
            let mut pending = self.pending.lock().await;
            if *cancelled.borrow() {
                return Err(Error::Closed);
            }
            if pending.0 {
                pending.0 = false;
                pending.1.borrow_and_update();
            } else {
                tokio::select! {
                    result = pending.1.changed() => result.map_err(|_| Error::Closed)?,
                    _ = cancelled.wait_for(|value| *value) => return Err(Error::Closed),
                }
            }
            self.owner.snapshot()
        })
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

struct RuntimeOwner(Option<tokio::runtime::Runtime>);
impl std::ops::Deref for RuntimeOwner {
    type Target = tokio::runtime::Runtime;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().unwrap()
    }
}
impl Drop for RuntimeOwner {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}
impl Drop for ClientTelemetry {
    fn drop(&mut self) {
        self.current
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(writer) = &self.writer {
            writer.close();
        }
        let state = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = state.active.take() {
            active.revoke();
            std::thread::spawn(move || active.shutdown());
        }
        if let Some(candidate) = state.candidate.take().and_then(|c| c.generation) {
            candidate.revoke();
            std::thread::spawn(move || candidate.shutdown());
        }
    }
}

#[cfg(test)]
mod tests;

/// Correlate opaque session identifiers without publishing paths or native input.
pub fn diagnostic_id(identity: &str) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(identity.as_bytes()))
}
