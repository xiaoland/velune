mod files;

mod bootstrap;
mod cage;
mod capabilities;
mod cloudflare;
mod cloudflare_deploy;
mod cloudflare_stream;
mod detached;
mod environment_identity;
mod environment_settings;
mod executable_preparation;
mod health;
mod interactive;
mod repository;
pub use repository::{DirectoryObservation, RepositoryCheckout};
mod resources;
mod runtime_command;
mod ssh;
mod stdio_tunnel;
mod workspace;
pub use workspace::*;

use crate::probe::ProbeBudget;
use crate::version::RuntimeKind;
use bootstrap::BootstrapTransport;
pub use cage::{
    CAGE_GUEST_UNAVAILABLE, CAGE_SHARE_REQUIRED, CAGE_SHARE_UNMOUNTED, CageStartup, LocalCageTarget,
};
pub(crate) use cage::{cage_failure_code, cage_ssh_failure_code};
pub use capabilities::*;
pub use cloudflare::{
    CloudflareSandboxListItem, CloudflareSandboxRemoteCapabilities, CloudflareSandboxStatus,
    CloudflareSandboxTarget,
};
pub use cloudflare_deploy::*;
pub(crate) use detached::DetachedConnection;
pub use detached::{DetachedSessionHandle, DetachedSessionState, DetachedSessionStatus};
pub use environment_settings::*;
pub use executable_preparation::{
    ExecutableFile, ExecutablePreparation, ExecutableProbeEntry, ExecutableStageBudgets,
    ExecutableStageFailure, NodeVersionCheck, RemoteExecutableProbe,
};
pub use health::*;
pub(crate) use interactive::{
    InteractiveCommand, InteractiveSpawnError, InteractiveStream, ProcessLifetime, StreamStderr,
};
pub use resources::install_resources;
pub use runtime_command::RuntimeCommandOutput;
use serde::{Deserialize, Serialize};
use serde_json::json;
pub use ssh::LoopbackTunnel;
use std::{
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("此运行环境未授权访问宿主 loopback")]
    UnsupportedHostLoopback,
    #[error("{detail}")]
    Execution { detail: String, code: &'static str },
}
impl Error {
    fn new(detail: String) -> Self {
        Self::Execution {
            detail,
            code: "internal",
        }
    }
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedHostLoopback => "unsupported_host_loopback",
            Self::Execution { code, .. } => code,
        }
    }
    pub(crate) fn into_detail(self) -> String {
        self.to_string()
    }
}
pub type Result<T> = std::result::Result<T, Error>;
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::new(value.to_string())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(
    tag = "kind",
    content = "ssh",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum ExecutionTarget {
    #[default]
    Local,
    Ssh(SshTarget),
    ClaudeCage(ClaudeCageTarget),
    ClaudeCageLocal(LocalCageTarget),
    CloudflareSandbox(CloudflareSandboxTarget),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentFileLocation {
    Host,
    RemoteEnvironment,
    CohubSpace { bridge_on_host: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct SshTarget {
    pub binary: PathBuf,
    pub destination: String,
    pub port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct ClaudeCageTarget {
    pub ssh: SshTarget,
    pub cage_binary: Option<PathBuf>,
    pub profile_or_instance: Option<String>,
    #[serde(default)]
    pub allow_host_loopback_tunnel: bool,
}

impl ClaudeCageTarget {
    pub fn new(ssh: SshTarget) -> Self {
        Self {
            ssh,
            cage_binary: None,
            profile_or_instance: None,
            allow_host_loopback_tunnel: false,
        }
    }
}

pub struct PreparedCommand {
    pub command: Command,
    pub input_prefix: Vec<u8>,
}

impl ExecutionTarget {
    fn python(&self) -> Command {
        if cfg!(windows) && self.is_local() {
            velune_process::command(windows_search_path("python.exe").unwrap_or("python".into()))
        } else {
            velune_process::command("python3")
        }
    }

    /// Prepare bundled Python source. Arguments go on `command`, and the
    /// caller's stdin follows the source on the same pipe.
    pub fn python_helper(&self, filename: &str, source: &str) -> PreparedCommand {
        PreparedCommand::python(filename, source, |loader| {
            let mut command = self.python();
            command.args(["-c", loader]);
            command
        })
    }

    pub(crate) fn python_launch(&self, filename: &str, source: &str) -> PreparedCommand {
        PreparedCommand::python(filename, source, |loader| {
            let mut command = self.python();
            command.args(["-I", "-S", "-c", loader]);
            command
        })
    }

    pub fn has_auth_token(&self) -> bool {
        matches!(self, Self::CloudflareSandbox(cloud) if cloud.has_auth_token())
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn agent_files(&self, kind: RuntimeKind) -> AgentFileLocation {
        match kind {
            RuntimeKind::Cohub => AgentFileLocation::CohubSpace {
                bridge_on_host: self.is_local(),
            },
            RuntimeKind::Pi
            | RuntimeKind::Codex166
            | RuntimeKind::ClaudeCode
            | RuntimeKind::DeepSeek
            | RuntimeKind::Acp
            | RuntimeKind::Devin => match self {
                Self::Local => AgentFileLocation::Host,
                Self::Ssh(_)
                | Self::ClaudeCage(_)
                | Self::ClaudeCageLocal(_)
                | Self::CloudflareSandbox(_) => AgentFileLocation::RemoteEnvironment,
            },
        }
    }

    pub fn uses_ssh(&self) -> bool {
        self.ssh_target().is_some()
    }

    fn ssh_target(&self) -> Option<&SshTarget> {
        match self {
            Self::Local | Self::CloudflareSandbox(_) | Self::ClaudeCageLocal(_) => None,
            Self::Ssh(ssh) => Some(ssh),
            Self::ClaudeCage(cage) => Some(&cage.ssh),
        }
    }

    fn bootstrap(&self) -> Option<BootstrapTransport<'_>> {
        match self {
            Self::ClaudeCageLocal(cage) => Some(BootstrapTransport::new(cage)),
            _ => self.ssh_target().map(|ssh| BootstrapTransport::new(ssh)),
        }
    }

    pub fn validate(&self) -> Result<()> {
        if let Self::ClaudeCage(cage) = self
            && let Some(binary) = &cage.cage_binary
        {
            absolute(binary)?;
        }
        if let Self::ClaudeCageLocal(cage) = self {
            absolute(&cage.binary)?;
        }
        if let Some(ssh) = self.ssh_target() {
            ssh.validate()?;
        }
        if let Self::CloudflareSandbox(cloud) = self {
            cloud.validate()?;
        }
        Ok(())
    }

    pub fn prepare(&self, command: Command, os_home: Option<&Path>) -> Result<PreparedCommand> {
        self.prepare_with_settings(command, os_home, &RuntimeEnvironmentSettings::default())
    }

    pub(crate) fn prepare_with_settings(
        &self,
        command: Command,
        os_home: Option<&Path>,
        settings: &RuntimeEnvironmentSettings,
    ) -> Result<PreparedCommand> {
        self.prepare_lifetime(command, os_home, settings, true)
    }

    pub(crate) fn prepare_interactive<'a>(
        &'a self,
        launch: impl Into<PreparedCommand>,
        os_home: Option<&Path>,
        settings: &'a RuntimeEnvironmentSettings,
    ) -> Result<InteractiveCommand<'a>> {
        let PreparedCommand {
            mut command,
            input_prefix,
        } = launch.into();
        if let Self::CloudflareSandbox(target) = self {
            self.configure_command(&mut command, os_home)?;
            return Ok(InteractiveCommand::Cloudflare {
                target,
                command,
                settings,
                input_prefix,
            });
        }
        let mut prepared = self.prepare_with_settings(command, os_home, settings)?;
        prepared.input_prefix.extend(input_prefix);
        Ok(InteractiveCommand::Process(prepared))
    }

    pub(crate) fn prepare_claude<'a>(
        &'a self,
        launch: impl Into<PreparedCommand>,
        os_home: Option<&Path>,
        settings: &'a RuntimeEnvironmentSettings,
    ) -> Result<InteractiveCommand<'a>> {
        if self.use_guest_default_claude_config(os_home) {
            let PreparedCommand {
                mut command,
                input_prefix,
            } = launch.into();
            self.configure_command(&mut command, os_home)?;
            let mut prepared = self
                .bootstrap()
                .expect("Cage uses the guest bootstrap")
                .prepare_launch(command, settings, true, true)?;
            prepared.input_prefix.extend(input_prefix);
            return Ok(InteractiveCommand::Process(prepared));
        }
        self.prepare_interactive(launch, os_home, settings)
    }

    fn use_guest_default_claude_config(&self, os_home: Option<&Path>) -> bool {
        os_home.is_none() && matches!(self, Self::ClaudeCage(_) | Self::ClaudeCageLocal(_))
    }

    pub(crate) fn probe_claude_login_output(
        &self,
        mut command: Command,
        os_home: Option<&Path>,
        settings: &RuntimeEnvironmentSettings,
        inherited: &[&str],
        input: &[u8],
        budget: &ProbeBudget,
    ) -> crate::native::Result<Vec<u8>> {
        const OUTPUT_LIMIT: usize = 64 * 1024;
        let mut prepared = if self.is_local() {
            self.prepare_lifetime(command, os_home, settings, false)?
        } else {
            self.configure_command(&mut command, os_home)?;
            let mut request = bootstrap::launch_request(
                &command,
                settings,
                false,
                self.use_guest_default_claude_config(os_home),
            )?;
            request["inherit_environment"] = json!(inherited);
            if let Self::CloudflareSandbox(cloud) = self {
                let output = cloud.request_with_input(&request, input, budget)?;
                if output.len() > OUTPUT_LIMIT {
                    return Err(crate::native::Error::with_code(
                        "Claude 用量响应超过上限",
                        "output_limit",
                    ));
                }
                return Ok(output);
            }
            self.bootstrap()
                .expect("remote shell uses the guest bootstrap")
                .prepare_request(&request)?
        };
        prepared.input_prefix.extend_from_slice(input);
        crate::native::rpc::process_with_output_limits(
            prepared.command,
            (!prepared.input_prefix.is_empty()).then_some(prepared.input_prefix),
            Some(OUTPUT_LIMIT),
            0,
            budget,
        )
    }

    pub fn prepare_helper(&self, command: Command) -> Result<PreparedCommand> {
        self.prepare_lifetime(command, None, &RuntimeEnvironmentSettings::default(), false)
    }

    fn prepare_lifetime(
        &self,
        mut command: Command,
        os_home: Option<&Path>,
        settings: &RuntimeEnvironmentSettings,
        interactive: bool,
    ) -> Result<PreparedCommand> {
        if matches!(self, Self::CloudflareSandbox(_)) {
            return Err(Error::Execution {
                code: "unsupported_stream",
                detail: "Cloudflare Sandbox 不支持流式运行时进程".into(),
            });
        }
        self.configure_command(&mut command, os_home)?;
        match self.bootstrap() {
            Some(transport) => transport.prepare_launch(command, settings, interactive, false),
            None => {
                let variables = settings
                    .variables(&command)?
                    .into_iter()
                    .map(|(name, value)| (name, value.to_owned()))
                    .collect::<Vec<_>>();
                command.envs(variables);
                Ok(PreparedCommand {
                    command,
                    input_prefix: Vec::new(),
                })
            }
        }
    }

    pub fn output(
        &self,
        command: impl Into<PreparedCommand>,
        input: Option<Vec<u8>>,
        os_home: Option<&Path>,
    ) -> Result<Vec<u8>> {
        self.probe_output(command, input, os_home, &helper_budget())
    }

    pub(crate) fn output_with_settings(
        &self,
        command: impl Into<PreparedCommand>,
        input: Option<Vec<u8>>,
        os_home: Option<&Path>,
        settings: &RuntimeEnvironmentSettings,
    ) -> Result<Vec<u8>> {
        self.probe_output_with_settings(command, input, os_home, settings, &helper_budget())
    }

    pub(crate) fn probe_output(
        &self,
        command: impl Into<PreparedCommand>,
        input: Option<Vec<u8>>,
        os_home: Option<&Path>,
        budget: &crate::probe::ProbeBudget,
    ) -> Result<Vec<u8>> {
        self.probe_output_with_settings(
            command,
            input,
            os_home,
            &RuntimeEnvironmentSettings::default(),
            budget,
        )
    }

    pub fn probe_output_with_settings(
        &self,
        command: impl Into<PreparedCommand>,
        input: Option<Vec<u8>>,
        os_home: Option<&Path>,
        settings: &RuntimeEnvironmentSettings,
        budget: &crate::probe::ProbeBudget,
    ) -> Result<Vec<u8>> {
        let (mut command, input) = command.into().with_input(input);
        if let Self::CloudflareSandbox(cloud) = self {
            self.configure_command(&mut command, os_home)?;
            return cloud.output(command, settings, input, budget);
        }
        let prepared = self.prepare_lifetime(command, os_home, settings, false)?;
        prepared.output(input, budget)
    }

    fn configure_command(&self, command: &mut Command, os_home: Option<&Path>) -> Result<()> {
        self.validate()?;
        if let Some(home) = os_home {
            self.validate_path(home)?;
            command.env("HOME", home);
        }
        Ok(())
    }

    fn remote_request(&self, request: &serde_json::Value) -> Result<Vec<u8>> {
        self.remote_request_with_budget(request, &helper_budget())
    }

    fn remote_request_with_budget(
        &self,
        request: &serde_json::Value,
        budget: &ProbeBudget,
    ) -> Result<Vec<u8>> {
        if let Self::CloudflareSandbox(cloud) = self {
            return cloud.request(request, budget);
        }
        match self.bootstrap() {
            Some(transport) => transport.prepare_request(request)?.output(None, budget),
            None => Err(Error::new("本地运行时没有远程文件接口".into())),
        }
    }

    pub fn create_dir_all(&self, path: &Path) -> Result<()> {
        self.create_dir_all_with_budget(path, &helper_budget())
    }
}

fn windows_search_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?
        .to_string_lossy()
        .split(';')
        .map(|entry| entry.trim().replace('"', ""))
        .filter(|entry| !entry.is_empty())
        .map(|entry| Path::new(&entry).join(name))
        .find(|path| path.is_absolute() && path.is_file())
}

fn run_prepared(prepared: PreparedCommand, input: Option<Vec<u8>>) -> Result<Vec<u8>> {
    prepared.output(input, &helper_budget())
}

fn helper_budget() -> ProbeBudget {
    ProbeBudget::new(crate::native::rpc::CONTROL_TIMEOUT)
}

impl PreparedCommand {
    fn python(filename: &str, source: &str, launch: impl FnOnce(&str) -> Command) -> Self {
        use sha2::{Digest, Sha256};

        // Read exactly the source bytes without buffering ahead. Some helpers
        // read the next request from fd 0 or keep the stream open for frames.
        let loader = format!(
            r#"import hashlib, os, sys
def source():
    remaining = {}
    chunks = []
    while remaining:
        chunk = os.read(0, min(remaining, 65536))
        if not chunk:
            raise ValueError("incomplete helper source")
        chunks.append(chunk)
        remaining -= len(chunk)
    return b"".join(chunks)
program = source()
if hashlib.sha256(program).hexdigest() != "{}":
    raise ValueError("invalid helper source")
sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8")
exec(compile(program, {filename:?}, "exec"))
"#,
            source.len(),
            hex(&Sha256::digest(source))
        );
        Self {
            command: launch(&loader),
            input_prefix: source.as_bytes().to_vec(),
        }
    }

    fn with_input(self, input: Option<Vec<u8>>) -> (Command, Option<Vec<u8>>) {
        let mut bytes = self.input_prefix;
        if bytes.is_empty() {
            return (self.command, input);
        }
        if let Some(input) = input {
            bytes.extend(input);
        }
        (self.command, Some(bytes))
    }

    fn output(self, input: Option<Vec<u8>>, budget: &ProbeBudget) -> Result<Vec<u8>> {
        let (command, input) = self.with_input(input);
        // Remember a legacy Cage refusal before another history helper enters
        // agent-vm's queue. Only shortcuts later commands for that Cage binary.
        let cage = command
            .get_args()
            .take(3)
            .eq(["run", "--workdir", "/"])
            .then(|| PathBuf::from(command.get_program()));
        run_probe(command, input.filter(|bytes| !bytes.is_empty()), budget).inspect_err(|error| {
            if error.code() == CAGE_SHARE_UNMOUNTED
                && let Some(cage) = cage
            {
                cage::note_unmounted(&cage);
            }
        })
    }
}

impl From<Command> for PreparedCommand {
    fn from(command: Command) -> Self {
        Self {
            command,
            input_prefix: Vec::new(),
        }
    }
}

fn run_probe(command: Command, input: Option<Vec<u8>>, budget: &ProbeBudget) -> Result<Vec<u8>> {
    crate::native::rpc::bounded_process_with_budget(command, input, 32768, budget).map_err(
        |error| Error::Execution {
            code: error.code(),
            detail: error.to_string(),
        },
    )
}

fn write_local(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::new("写入路径缺少父目录".into()))?;
    ExecutionTarget::Local.create_dir_all(parent)?;
    let temporary = parent.join(format!(".velune-{}", unique_name()?));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result.map_err(Into::into)
}

fn unique_name() -> Result<String> {
    let mut bytes = [0; 12];
    getrandom::fill(&mut bytes).map_err(|_| Error::new("临时路径随机源不可用".into()))?;
    Ok(hex(&bytes))
}
fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut value = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        value.push(HEX[(byte >> 4) as usize] as char);
        value.push(HEX[(byte & 15) as usize] as char);
    }
    value
}
fn absolute(path: &Path) -> Result<()> {
    if path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0) {
        Ok(())
    } else {
        Err(Error::new("运行时路径必须为绝对路径".into()))
    }
}
#[cfg(test)]
#[path = "execution/tests.rs"]
mod tests;
