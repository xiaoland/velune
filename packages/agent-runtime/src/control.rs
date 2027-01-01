use crate::{execution::ExecutionTarget, version::RuntimeKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Observation {
    NotReported,
    Available,
    HeldElsewhere,
    Unknown,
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
            Probe::Codex => RuntimeKind::Codex166,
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
        let observation = self.try_observe(budget).unwrap_or(Observation::Unknown);
        if budget.finished() {
            Observation::Unknown
        } else {
            observation
        }
    }
    fn try_observe(&self, budget: &crate::probe::ProbeBudget) -> Option<Observation> {
        let path = match &self.probe {
            Probe::Codex => {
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
