use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutableFile {
    pub path: PathBuf,
    device: u64,
    inode: u64,
    size: u64,
    modified_ns: i64,
}

impl ExecutableFile {
    pub(crate) fn from_pi_stat(path: PathBuf, stat: [String; 4]) -> Option<Self> {
        let [device, inode, size, modified_ns] = stat;
        Some(Self {
            path,
            device: device.parse().ok()?,
            inode: inode.parse().ok()?,
            size: size.parse().ok()?,
            modified_ns: modified_ns.parse().ok()?,
        })
    }

    pub fn local(path: PathBuf) -> Option<Self> {
        let metadata = fs::metadata(&path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        #[cfg(unix)]
        let (device, inode, modified_ns) = {
            use std::os::unix::fs::MetadataExt;
            (
                metadata.dev(),
                metadata.ino(),
                metadata
                    .mtime()
                    .checked_mul(1_000_000_000)?
                    .checked_add(metadata.mtime_nsec())?,
            )
        };
        #[cfg(windows)]
        let (device, inode, modified_ns) = {
            use std::os::windows::fs::MetadataExt;
            (
                0,
                metadata.creation_time(),
                metadata.last_write_time().try_into().ok()?,
            )
        };
        Some(Self {
            path,
            device,
            inode,
            size: metadata.len(),
            modified_ns,
        })
    }
}

#[derive(Deserialize)]
pub struct ExecutablePreparation {
    pub directory_available: bool,
    pub files: BTreeMap<String, ExecutableFile>,
    pub node_version: Option<String>,
    pub default_resources: Option<DefaultResourcesObservation>,
}

#[derive(Deserialize)]
pub struct DefaultResourcesObservation {
    pub path: Option<PathBuf>,
    pub writable: bool,
}

/// Check the version only when the remote Node executable has changed.
pub enum NodeVersionCheck<'a> {
    Skip,
    Confirm {
        previous: Option<&'a ExecutableFile>,
    },
}

pub struct RemoteExecutableProbe<'a> {
    pub commands: &'a [&'a str],
    pub references: &'a BTreeMap<&'a str, &'a Path>,
    pub cwd: Option<&'a Path>,
    pub os_home: Option<&'a Path>,
    pub settings: &'a RuntimeEnvironmentSettings,
    pub node: NodeVersionCheck<'a>,
    pub observe_default_resources: bool,
}

impl ExecutionTarget {
    pub fn prepare_remote_executables(
        &self,
        probe: RemoteExecutableProbe<'_>,
        budget: &ProbeBudget,
    ) -> Result<ExecutablePreparation> {
        let RemoteExecutableProbe {
            commands,
            references,
            cwd,
            os_home,
            settings,
            node,
            observe_default_resources,
        } = probe;
        if let Some(cwd) = cwd {
            self.validate_path(cwd)?;
        }
        for path in references.values() {
            self.validate_path(path)?;
        }
        let mut command = velune_process::command("python3");
        self.configure_command(&mut command, os_home)?;
        let mut request = bootstrap::launch_request(&command, settings, false, false)?;
        request["operation"] = json!("prepare_executables");
        request["commands"] = json!(commands);
        request["references"] = json!(references);
        request["cwd"] = json!(cwd);
        let (confirm, previous) = match node {
            NodeVersionCheck::Skip => (false, None),
            NodeVersionCheck::Confirm { previous } => (true, previous),
        };
        request["confirm_node"] = json!(confirm);
        request["observed_node"] = json!(previous);
        request["observe_default_resources"] = json!(observe_default_resources);
        let bytes = self.remote_request_with_budget(&request, budget)?;
        serde_json::from_slice(&bytes)
            .map_err(|_| Error::new("运行环境没有返回有效的启动检查结果".into()))
    }
}

/// An SSH health check's paths and version commands share one bootstrap request.
#[derive(Serialize)]
pub struct ExecutableProbeEntry<'a> {
    pub path: Option<&'a Path>,
    pub command: Option<&'a str>,
    pub script: bool,
}

#[derive(Deserialize)]
pub struct ExecutableProbeReport {
    pub files: BTreeMap<String, ExecutableFile>,
    pub missing: BTreeMap<String, String>,
    pub node_version: Option<String>,
    pub binary_version: Option<String>,
    pub pi_installation: Option<serde_json::Value>,
    pub failed: Option<ExecutableStageFailure>,
}

#[derive(Deserialize)]
pub struct ExecutableStageFailure {
    pub phase: String,
    pub code: String,
    pub elapsed_ms: u64,
    pub budget_ms: u64,
}

/// Per-stage time limits the remote probe applies to path resolution and each version check.
#[derive(Clone, Copy, Debug)]
pub struct ExecutableStageBudgets {
    pub resolution_ms: u64,
    pub version_ms: u64,
}

impl ExecutionTarget {
    pub fn probe_bootstrap_executables(
        &self,
        entries: &BTreeMap<&str, ExecutableProbeEntry<'_>>,
        family: &str,
        os_home: Option<&Path>,
        settings: &RuntimeEnvironmentSettings,
        stages: ExecutableStageBudgets,
        budget: &ProbeBudget,
    ) -> Result<ExecutableProbeReport> {
        for path in entries.values().filter_map(|entry| entry.path) {
            self.validate_path(path)?;
        }
        let mut command = velune_process::command("python3");
        self.configure_command(&mut command, os_home)?;
        let mut request = bootstrap::launch_request(&command, settings, false, false)?;
        request["operation"] = json!("prepare_executables");
        request["health"] = json!({
            "entries": entries,
            "family": family,
            "resolution_ms": stages.resolution_ms,
            "version_ms": stages.version_ms,
            "pi_resolver": (family == "pi").then_some(crate::version::PI_INSTALLATION_PROBE),
        });
        let bytes = self.remote_request_with_budget(&request, budget)?;
        serde_json::from_slice(&bytes)
            .map_err(|_| Error::new("运行环境没有返回有效的入口探测结果".into()))
    }
}
