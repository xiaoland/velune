use crate::{execution::ExecutionTarget, version::RuntimeKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;

mod observation_cache;
pub(crate) type FileWatch = std::collections::BTreeMap<PathBuf, Option<Vec<String>>>;
pub const CONTROL_STATUS_TIMEOUT: &str = "核对持有方状态超时，请稍后重试。";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Observation {
    NotReported,
    Available,
    HeldElsewhere,
    ExternalControl {
        owner: Box<Owner>,
        queue: Option<Vec<velune_conversation::QueuedMessage>>,
        takeover: Box<velune_conversation::TakeoverAvailability>,
        history_stamp: Option<String>,
    },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    pub pid: u32,
    pub uid: u32,
    pub start: String,
    #[serde(default)]
    pub start_unix_ms: Option<i64>,
    pub binary: PathBuf,
    pub name: String,
    pub sockets: Vec<PathBuf>,
    pub locks: Vec<PathBuf>,
    #[serde(default)]
    pub state_db: Option<PathBuf>,
    #[serde(default)]
    pub queue_db: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub execution: ExecutionTarget,
    pub os_home: Option<PathBuf>,
    pub agent_dir: PathBuf,
    pub native_id: String,
    pub probe: Probe,
}
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Probe {
    Codex,
    CodexQueue,
    DeepSeek {
        node_binary: PathBuf,
        resources: PathBuf,
    },
}

pub fn reports_control(kind: RuntimeKind) -> bool {
    matches!(kind, RuntimeKind::Codex166 | RuntimeKind::DeepSeek)
}

impl Target {
    pub fn kind(&self) -> RuntimeKind {
        match self.probe {
            Probe::Codex | Probe::CodexQueue => RuntimeKind::Codex166,
            Probe::DeepSeek { .. } => RuntimeKind::DeepSeek,
        }
    }
    pub fn observe(&self) -> Observation {
        self.observe_with_budget(&crate::probe::ProbeBudget::new(
            std::time::Duration::from_secs(5),
        ))
    }
    pub fn observe_with_budget(&self, budget: &crate::probe::ProbeBudget) -> Observation {
        if budget.finished() {
            return Observation::Unknown;
        }
        if matches!(self.probe, Probe::CodexQueue)
            && self.lock_path().is_some()
            && crate::native::recover_external_archive(self, budget).is_err()
        {
            return Observation::Unknown;
        }
        let observation = self.try_observe(budget).unwrap_or(Observation::Unknown);
        if budget.finished() {
            Observation::Unknown
        } else if observation == Observation::HeldElsewhere
            && matches!(self.probe, Probe::CodexQueue)
        {
            self.external_queue_report(budget)
                .unwrap_or(Observation::HeldElsewhere)
        } else {
            observation_cache::forget(self);
            observation
        }
    }
    pub(crate) fn lock_path(&self) -> Option<PathBuf> {
        if self.kind() != RuntimeKind::Codex166
            || self.native_id.is_empty()
            || !self
                .native_id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        {
            return None;
        }
        Some(self.execution.join_path(
            &self.agent_dir,
            format!("thread-writer-locks/{}.lock", self.native_id).as_ref(),
        ))
    }

    pub fn owner(&self, budget: &crate::probe::ProbeBudget) -> Option<Owner> {
        let path = self.lock_path()?;
        if self.try_observe(budget)? != Observation::HeldElsewhere {
            return None;
        }
        let command = self.execution.python_helper(
            "control_owner.py",
            include_str!("../resources/control_owner.py"),
        );
        let bytes = self
            .execution
            .probe_output(
                command,
                Some(serde_json::to_vec(&json!({"path":path})).ok()?),
                self.os_home.as_deref(),
                budget,
            )
            .ok()?;
        let owner: Owner = serde_json::from_slice(&bytes).ok()?;
        (self.try_observe(budget)? == Observation::HeldElsewhere).then_some(owner)
    }

    pub(crate) fn queue_config(&self, owner: &Owner) -> crate::history::HistoryConfig {
        crate::history::HistoryConfig {
            kind: RuntimeKind::Codex166,
            execution: self.execution.clone(),
            os_home: self.os_home.clone(),
            environment_settings: Default::default(),
            binary: owner.binary.clone(),
            node_binary: Default::default(),
            resources_directory: Default::default(),
            root: self
                .execution
                .join_path(&self.agent_dir, "sessions".as_ref()),
            home: self.agent_dir.clone(),
        }
    }

    fn external_queue_report(&self, budget: &crate::probe::ProbeBudget) -> Option<Observation> {
        if let Some(observation) = observation_cache::unchanged(self, budget) {
            return Some(observation);
        }
        let started = std::time::Instant::now();
        #[derive(Deserialize)]
        struct ObservedOwner {
            owner: Owner,
            timed_out: bool,
            queue: Option<Vec<serde_json::Value>>,
            before: Option<FileWatch>,
            owner_ms: u64,
            queue_ms: u64,
            queue_status: String,
        }
        let command = self.execution.python_helper(
            "control_owner.py",
            include_str!("../resources/control_owner.py"),
        );
        let owner = self
            .execution
            .probe_output(
                command,
                serde_json::to_vec(&json!({"path":self.lock_path()?,"partial":true,
                    "thread":self.native_id,"budget_ms":budget.remaining().as_millis() as u64}))
                .ok(),
                self.os_home.as_deref(),
                budget,
            )
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ObservedOwner>(&bytes).ok());
        tracing::info!(target: "velune_agent_runtime", event = "external_control_probe", stage = "owner",
            elapsed_ms = started.elapsed().as_millis() as u64, success = owner.is_some(),
            owner_ms = owner.as_ref().map(|value| value.owner_ms),
            descriptors_known = owner.as_ref().is_some_and(|value| !value.owner.locks.is_empty()),
            timed_out = budget.finished() || owner.as_ref().is_some_and(|value| value.timed_out));
        let ObservedOwner {
            owner,
            timed_out,
            queue,
            before,
            queue_ms,
            queue_status,
            ..
        } = owner?;
        tracing::info!(target: "velune_agent_runtime", event = "external_control_probe", stage = "queue",
            elapsed_ms = queue_ms, status = queue_status.as_str(), success = queue.is_some());
        let details = crate::native::observe_takeover(
            self,
            &owner,
            budget,
            timed_out || queue_status == "timeout",
            queue,
            before.as_ref(),
        );
        // The previous double full owner inspection could discard every fact at
        // the deadline. A cheap lock check catches release; commands still
        // independently identify and verify the exact owner before acting.
        if self.execution.is_local() || !budget.finished() {
            if let Some(Observation::Available) = self.try_observe(budget) {
                observation_cache::forget(self);
                return Some(Observation::Available);
            }
        }
        let observation = Observation::ExternalControl {
            owner: Box::new(owner),
            queue: details.queue,
            takeover: Box::new(details.availability),
            history_stamp: details.history_stamp,
        };
        if let Some(watch) = details.watch {
            observation_cache::remember(self, watch, &observation);
        }
        tracing::info!(target: "velune_agent_runtime", event = "external_control_probe", stage = "complete",
            elapsed_ms = started.elapsed().as_millis() as u64, timed_out = budget.finished());
        Some(observation)
    }

    pub fn submit_external_queue(
        &self,
        expected: &Owner,
        submission: &str,
        input: &crate::TurnInput,
    ) -> crate::native::Result<crate::native::ExternalQueueReceipt> {
        use crate::native::Error;
        let budget = crate::probe::ProbeBudget::new(std::time::Duration::from_secs(5));
        if self.owner(&budget).as_ref() != Some(expected) {
            return Err(Error::with_code(
                "会话持有方已变化，请刷新后重试",
                "control_owner_changed",
            ));
        }
        crate::native::submit_external_queue(
            &self.queue_config(expected),
            &self.native_id,
            submission,
            input,
        )
    }

    pub(crate) fn try_observe(&self, budget: &crate::probe::ProbeBudget) -> Option<Observation> {
        let path = match &self.probe {
            Probe::Codex | Probe::CodexQueue => {
                if self.native_id.is_empty()
                    || !self
                        .native_id
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() || b == b'-')
                {
                    return None;
                }
                self.execution.join_path(
                    &self.agent_dir,
                    format!("thread-writer-locks/{}.lock", self.native_id).as_ref(),
                )
            }
            Probe::DeepSeek {
                node_binary,
                resources,
            } => {
                let mut command = velune_process::command(node_binary);
                command.arg(
                    self.execution
                        .join_path(resources, "huihua_sessions.mts".as_ref()),
                );
                let bytes = self
                    .execution
                    .probe_output(
                        command,
                        Some(
                            serde_json::to_vec(&json!({
                                "operation":"locate", "provider":"deepseek", "home":self.agent_dir,
                                "roots":[self.execution.join_path(&self.agent_dir, "sessions".as_ref())], "nativeId":self.native_id
                            }))
                            .ok()?,
                        ),
                        self.os_home.as_deref(),
                        budget,
                    )
                    .ok()?;
                let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
                let source = PathBuf::from(value["path"].as_str()?);
                source.parent()?.to_owned()
            }
        };
        #[cfg(unix)]
        if self.execution.is_local() {
            let path = if self.kind() == RuntimeKind::DeepSeek {
                path.join("session.lock")
            } else {
                path
            };
            return Some(observe_local_lock(&path));
        }
        #[cfg(windows)]
        if self.execution.is_local() {
            return Some(observe_windows(&path, self.kind()));
        }
        let command = self.execution.python_helper(
            "control_probe.py",
            include_str!("../resources/control_probe.py"),
        );
        let bytes = self.execution.probe_output(command, Some(serde_json::to_vec(&json!({
            "kind":if self.kind() == RuntimeKind::DeepSeek {"deepseek"} else {"codex"}, "path":path
        })).ok()?), self.os_home.as_deref(), budget).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

#[cfg(unix)]
fn observe_local_lock(path: &std::path::Path) -> Observation {
    use std::os::fd::AsRawFd;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Observation::Available,
        Err(_) => return Observation::Unknown,
    };
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
        Observation::Available
    } else {
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::WouldBlock {
            Observation::HeldElsewhere
        } else {
            Observation::Unknown
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn lock_is_independent_of_turn_and_stale_file() {
        use std::os::fd::AsRawFd;
        let path = std::env::temp_dir().join(format!("velune-control-{}", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        assert_eq!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        assert_eq!(observe_local_lock(&path), Observation::HeldElsewhere);
        drop(file);
        assert_eq!(observe_local_lock(&path), Observation::Available);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(observe_local_lock(&path), Observation::Available);
    }
}

#[cfg(windows)]
fn observe_windows(path: &std::path::Path, kind: RuntimeKind) -> Observation {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError},
        Storage::FileSystem::{LockFileEx, UnlockFileEx},
        System::{
            IO::OVERLAPPED,
            Threading::{OpenSemaphoreW, ReleaseSemaphore, WaitForSingleObject},
        },
    };
    if kind == RuntimeKind::DeepSeek {
        use sha2::{Digest, Sha256};
        let Ok(path) = std::path::absolute(path) else {
            return Observation::Unknown;
        };
        let name = format!(
            "Local\\dsh-session-lock-{:x}",
            Sha256::digest(
                path.to_string_lossy()
                    .replace('/', "\\")
                    .to_lowercase()
                    .as_bytes()
            )
        );
        let wide = name.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        unsafe {
            let handle = OpenSemaphoreW(0x00100000 | 0x0002, 0, wide.as_ptr());
            if handle.is_null() {
                return if GetLastError() == 2 {
                    Observation::Available
                } else {
                    Observation::Unknown
                };
            }
            let result = match WaitForSingleObject(handle, 0) {
                0 if ReleaseSemaphore(handle, 1, std::ptr::null_mut()) != 0 => {
                    Observation::Available
                }
                258 => Observation::HeldElsewhere,
                _ => Observation::Unknown,
            };
            CloseHandle(handle);
            return result;
        }
    }
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Observation::Available,
        Err(_) => return Observation::Unknown,
    };
    unsafe {
        let mut overlap: OVERLAPPED = std::mem::zeroed();
        let handle = file.as_raw_handle();
        if LockFileEx(handle, 3, 0, 1, 0, &mut overlap) != 0 {
            UnlockFileEx(handle, 0, 1, 0, &mut overlap);
            Observation::Available
        } else if GetLastError() == 33 {
            Observation::HeldElsewhere
        } else {
            Observation::Unknown
        }
    }
}

impl Owner {
    pub fn token(&self) -> String {
        use sha2::{Digest, Sha256};
        let identity =
            serde_json::to_vec(&(self.pid, self.uid, &self.start, &self.binary, &self.locks))
                .expect("owner identity");
        format!("{:x}", Sha256::digest(identity))
    }
}
