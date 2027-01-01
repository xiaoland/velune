use crate::{
    execution::{Error, PreparedCommand, Result, health::cage_call, ssh::shell_quote},
    native::rpc::process_with_output_limits,
    probe::ProbeBudget,
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

pub const CAGE_SHARE_UNMOUNTED: &str = "share.unmounted";
pub const CAGE_GUEST_UNAVAILABLE: &str = "cage_guest_unavailable";
const OBSERVATION_INTERVAL: Duration = Duration::from_secs(4);
const SSH_FAILURE_CODE: &str = "VELUNE_CAGE_SSH_FAILURE_CODE";

#[derive(Clone)]
pub(super) struct Guest {
    ssh: PathBuf,
    config: PathBuf,
    host: String,
    share: String,
    share_mounted: bool,
}

#[derive(Clone)]
enum Access {
    Legacy,
    Ssh(Guest),
    Unavailable { share_unmounted: bool },
}

struct Observation {
    at: Instant,
    access: Access,
    share_unmounted: bool,
}

type Slot = Arc<Mutex<Option<Observation>>>;

fn slot(binary: &Path) -> Slot {
    static OBSERVATIONS: OnceLock<Mutex<HashMap<PathBuf, Slot>>> = OnceLock::new();
    OBSERVATIONS
        .get_or_init(Default::default)
        .lock()
        .expect("Cage guest observations")
        .entry(binary.to_path_buf())
        .or_default()
        .clone()
}

pub(in crate::execution) fn note_unmounted(binary: &Path) {
    let slot = slot(binary);
    let mut observation = slot.lock().expect("Cage guest observation");
    if let Some(entry) = observation.as_mut()
        && matches!(entry.access, Access::Legacy)
    {
        entry.at = Instant::now();
        entry.access = Access::Unavailable {
            share_unmounted: true,
        };
        entry.share_unmounted = true;
    }
}

pub(super) fn access(binary: &Path) -> Result<Option<Guest>> {
    let slot = slot(binary);
    let mut observation = slot.lock().expect("Cage guest observation");
    if observation
        .as_ref()
        .is_none_or(|entry| entry.at.elapsed() >= OBSERVATION_INTERVAL)
    {
        let was_unmounted = observation.as_ref().is_some_and(|old| old.share_unmounted);
        *observation = Some(observe(binary, was_unmounted));
    }
    match &observation.as_ref().expect("observed Cage guest").access {
        Access::Legacy => Ok(None),
        Access::Ssh(guest) => Ok(Some(guest.clone())),
        Access::Unavailable { share_unmounted } => Err(if *share_unmounted {
            Error::Execution {
                code: CAGE_SHARE_UNMOUNTED,
                detail: "Cage 的下载共享已断开，无法访问客机。".into(),
            }
        } else {
            Error::Execution {
                code: CAGE_GUEST_UNAVAILABLE,
                detail: "无法连接 Cage 客机。".into(),
            }
        }),
    }
}

#[derive(Deserialize)]
struct GuestStatus {
    vm_running: bool,
    environment_directory: Option<String>,
    environment_identity_directory: Option<String>,
    local_vm_storage: Option<bool>,
    #[serde(default)]
    storage_missing: bool,
    storage_recovery: Option<StorageRecovery>,
}

#[derive(Deserialize)]
struct StorageRecovery {
    required: bool,
}

fn observe(binary: &Path, was_unmounted: bool) -> Observation {
    let (access, share_unmounted) = match discover(binary, Path::new("/usr/bin/ssh")) {
        Ok(Some(guest)) => {
            let unmounted = !guest.share_mounted;
            (Access::Ssh(guest), unmounted)
        }
        Ok(None) => (Access::Legacy, false),
        Err(()) => (
            Access::Unavailable {
                share_unmounted: was_unmounted,
            },
            was_unmounted,
        ),
    };
    Observation {
        at: Instant::now(),
        access,
        share_unmounted,
    }
}

fn discover(binary: &Path, ssh: &Path) -> std::result::Result<Option<Guest>, ()> {
    let budget = ProbeBudget::new(Duration::from_secs(3));
    let Ok(status) = cage_call::<GuestStatus>(binary, &["call", "status"], &budget) else {
        // A stopped modern controller cannot answer status. Avoid falling back
        // to cage run, which can start a stopped VM.
        let mut version = velune_process::command(binary);
        version.arg("version");
        let version = process_with_output_limits(version, None, Some(1024), 1024, &budget)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|version| semver::Version::parse(version.trim()).ok());
        return if budget.finished()
            || version.is_some_and(|version| version >= semver::Version::new(0, 2, 6))
        {
            Err(())
        } else {
            Ok(None)
        };
    };
    if !status.vm_running
        || status.storage_missing
        || status
            .storage_recovery
            .is_some_and(|storage| storage.required)
    {
        return Err(());
    }
    if status.local_vm_storage == Some(false) {
        return Ok(None);
    }
    let Some(share) = status
        .environment_directory
        .filter(|dir| dir.starts_with('/'))
    else {
        return Ok(None);
    };
    let identity = status
        .environment_identity_directory
        .as_deref()
        .unwrap_or(&share);
    // Cage's info uses the profile's VM identity and storage mapping. Consume
    // the emitted OpenSSH configuration instead of deriving a port or path.
    let mut info = velune_process::command(binary);
    info.args(["info", identity]);
    let info =
        process_with_output_limits(info, None, Some(16 * 1024), 1024, &budget).map_err(|_| ())?;
    let info = std::str::from_utf8(&info).map_err(|_| ())?;
    // Container and older Cage builds may have no Lima SSH entry.
    if !info.lines().any(|line| line.starts_with("ssh_config=")) {
        return Ok(None);
    }
    let mut guest = guest_entry(info, share, ssh).ok_or(())?;
    let probe = format!(
        "python3 -c {} {}",
        shell_quote("import os,sys; print(int(os.path.ismount(sys.argv[1])))"),
        shell_quote(&guest.share),
    );
    let output = process_with_output_limits(guest.command(&probe), None, Some(1024), 1024, &budget)
        .map_err(|_| ())?;
    guest.share_mounted = match String::from_utf8_lossy(&output).trim() {
        "0" => false,
        "1" => true,
        _ => return Err(()),
    };
    Ok(Some(guest))
}

fn guest_entry(info: &str, share: String, ssh: &Path) -> Option<Guest> {
    let field = |key: &str| {
        info.lines()
            .filter_map(|line| line.split_once('='))
            .find_map(|(name, value)| (name == key).then_some(value))
    };
    if field("vm_running")? != "1" {
        return None;
    }
    let config = PathBuf::from(field("ssh_config")?);
    let host = field("ssh_host")?;
    if !config.is_absolute()
        || !config.is_file()
        || host.is_empty()
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        || host.starts_with('-')
    {
        return None;
    }
    Some(Guest {
        ssh: ssh.into(),
        config,
        host: host.into(),
        share,
        share_mounted: true,
    })
}

impl Guest {
    fn command(&self, script: &str) -> Command {
        let mut command = velune_process::command(&self.ssh);
        command
            .arg("-F")
            .arg(&self.config)
            .args([
                "-T",
                "-a",
                "-x",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=2",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "PermitLocalCommand=no",
                "-o",
                "UpdateHostKeys=no",
                "-o",
                "ControlPath=none",
            ])
            .arg(&self.host)
            .arg(format!(
                "cd / && exec \"$SHELL\" -l -c {}",
                shell_quote(script)
            ));
        command
    }

    pub(super) fn python_helper(
        &self,
        filename: &str,
        source: &str,
        interpreter_args: &[&str],
    ) -> PreparedCommand {
        PreparedCommand::python(filename, source, |loader| {
            let args = interpreter_args.iter().copied().chain(["-c", loader]);
            let python = args.map(shell_quote).collect::<Vec<_>>().join(" ");
            let share = shell_quote(&self.share);
            let mut command = self.command(&format!(
                "exec env VELUNE_CAGE_SHARE={share} python3 {python}"
            ));
            command.env(
                SSH_FAILURE_CODE,
                if self.share_mounted {
                    CAGE_GUEST_UNAVAILABLE
                } else {
                    CAGE_SHARE_UNMOUNTED
                },
            );
            command
        })
    }
}

pub(crate) fn ssh_failure_code(command: &Command) -> Option<&'static str> {
    let (_, value) = command
        .get_envs()
        .find(|(key, _)| *key == SSH_FAILURE_CODE)?;
    match value?.to_str()? {
        CAGE_SHARE_UNMOUNTED => Some(CAGE_SHARE_UNMOUNTED),
        CAGE_GUEST_UNAVAILABLE => Some(CAGE_GUEST_UNAVAILABLE),
        _ => None,
    }
}

#[cfg(all(test, unix))]
mod tests;
