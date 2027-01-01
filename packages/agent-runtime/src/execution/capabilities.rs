use super::{
    CloudflareSandboxTarget, Error, ExecutionTarget, LocalCageTarget, Path, PathBuf, Result,
    SshTarget, absolute,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkspacePaths {
    Host,
    Posix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnvironmentToHostLoopback {
    Direct,
    ReverseTunnel,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostToEnvironmentPorts {
    Direct,
    Unsupported,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeHostingMode {
    #[default]
    OpenHost,
    CoupledCloud,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeCapabilities {
    pub hosting_mode: RuntimeHostingMode,
    pub process_execution: bool,
    pub interactive_stdio: bool,
    pub native_file_access: bool,
    pub workspace_paths: WorkspacePaths,
    pub probe_environment: bool,
    pub start_environment: bool,
    pub stop_environment: bool,
    pub restart_environment: bool,
    pub resize_compute: bool,
    pub supports_proxy: bool,
    pub supports_timezone: bool,
    pub supports_locale: bool,
    pub environment_to_host_loopback: EnvironmentToHostLoopback,
    pub host_to_environment_ports: HostToEnvironmentPorts,
    pub external_activity_observation: bool,
}

pub(super) enum LoopbackRoute<'a> {
    Direct,
    ReverseTunnel(&'a SshTarget),
    StdioTunnel(&'a LocalCageTarget),
    CloudflareStream(&'a CloudflareSandboxTarget),
    Unsupported,
}

impl ExecutionTarget {
    pub(super) fn loopback_route(&self) -> LoopbackRoute<'_> {
        match self {
            Self::Local => LoopbackRoute::Direct,
            Self::Ssh(ssh) => LoopbackRoute::ReverseTunnel(ssh),
            Self::ClaudeCage(cage) if cage.allow_host_loopback_tunnel => {
                LoopbackRoute::ReverseTunnel(&cage.ssh)
            }
            Self::ClaudeCageLocal(cage) => LoopbackRoute::StdioTunnel(cage),
            Self::ClaudeCage(_) => LoopbackRoute::Unsupported,
            Self::CloudflareSandbox(target) => LoopbackRoute::CloudflareStream(target),
        }
    }

    pub fn capabilities(&self) -> RuntimeCapabilities {
        let cloudflare = matches!(self, Self::CloudflareSandbox(_));
        let (workspace_paths, host_to_environment_ports, external_activity_observation) = match self
        {
            Self::Local => (WorkspacePaths::Host, HostToEnvironmentPorts::Direct, true),
            Self::Ssh(_)
            | Self::ClaudeCage(_)
            | Self::ClaudeCageLocal(_)
            | Self::CloudflareSandbox(_) => (
                WorkspacePaths::Posix,
                HostToEnvironmentPorts::Unsupported,
                false,
            ),
        };
        RuntimeCapabilities {
            hosting_mode: RuntimeHostingMode::OpenHost,
            process_execution: true,
            interactive_stdio: true,
            native_file_access: true,
            workspace_paths,
            probe_environment: true,
            start_environment: cloudflare || matches!(self, Self::ClaudeCageLocal(_)),
            stop_environment: cloudflare,
            restart_environment: cloudflare,
            resize_compute: cloudflare,
            supports_proxy: true,
            supports_timezone: true,
            supports_locale: true,
            environment_to_host_loopback: match self.loopback_route() {
                LoopbackRoute::Direct => EnvironmentToHostLoopback::Direct,
                LoopbackRoute::ReverseTunnel(_)
                | LoopbackRoute::StdioTunnel(_)
                | LoopbackRoute::CloudflareStream(_) => EnvironmentToHostLoopback::ReverseTunnel,
                LoopbackRoute::Unsupported => EnvironmentToHostLoopback::Unsupported,
            },
            host_to_environment_ports,
            external_activity_observation,
        }
    }

    pub fn validate_path(&self, path: &Path) -> Result<()> {
        match self.capabilities().workspace_paths {
            WorkspacePaths::Host => absolute(path),
            WorkspacePaths::Posix => validate_posix_path(path),
        }
    }

    pub fn join_path(&self, base: &Path, child: &Path) -> PathBuf {
        if self.is_local() {
            return base.join(child);
        }
        if child.as_os_str().as_encoded_bytes().starts_with(b"/") || base.as_os_str().is_empty() {
            return child.to_owned();
        }
        let mut path = base.as_os_str().to_owned();
        if !path.as_encoded_bytes().ends_with(b"/") {
            path.push("/");
        }
        path.push(child.as_os_str());
        path.into()
    }

    pub fn target_identity_key(&self) -> String {
        let (kind, ssh, instance) = match self {
            Self::Local => return "local".into(),
            Self::CloudflareSandbox(target) => {
                let mut hash = Sha256::new();
                let endpoint = target.identity_endpoint();
                hash.update((endpoint.len() as u64).to_be_bytes());
                hash.update(endpoint.as_bytes());
                hash.update(target.sandbox_id.as_bytes());
                return format!("cloudflare-sandbox-{:x}", hash.finalize());
            }
            Self::ClaudeCageLocal(cage) => {
                let hash = Sha256::digest(cage.binary.as_os_str().as_encoded_bytes());
                return format!("claude-cage-local-{hash:x}");
            }
            Self::Ssh(ssh) => ("ssh", ssh, None),
            Self::ClaudeCage(cage) => (
                "claude-cage",
                &cage.ssh,
                cage.profile_or_instance.as_deref(),
            ),
        };
        let mut hash = Sha256::new();
        let mut field = |bytes: &[u8]| {
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        };
        field(ssh.destination.as_bytes());
        if let Some(port) = ssh.port {
            field(&port.to_be_bytes());
        } else {
            field(&[]);
        }
        if let Some(instance) = instance {
            field(instance.as_bytes());
        }
        format!("{kind}-{:x}", hash.finalize())
    }
}

pub(super) fn validate_posix_path(path: &Path) -> Result<()> {
    if path
        .to_str()
        .is_some_and(|s| s.starts_with('/') && !s.contains('\0'))
    {
        Ok(())
    } else {
        Err(Error::new(
            "远端路径必须为不含 NUL 的 UTF-8 POSIX 绝对路径".into(),
        ))
    }
}
