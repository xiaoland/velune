use crate::config::ExecutionBackend;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use velune_agent_runtime::execution::{ExecutionTarget, LoopbackTunnel, SshTarget};
use velune_ai::NativeErrorKind;
use velune_ai_provider::acp_cli::{Launch, Process, SessionProfile};
use velune_process::command;

pub(crate) fn launcher(backend: &ExecutionBackend) -> Option<Arc<dyn Launch>> {
    match backend {
        ExecutionBackend::AntigravityCli {
            binary,
            ssh_destination,
        } => Some(Arc::new(crate::antigravity_cli::Launcher::new(
            binary.clone(),
            ssh_destination.clone(),
        ))),
        ExecutionBackend::DevinCli {
            binary,
            ssh_destination,
        } => Some(Arc::new(crate::devin_cli::Launcher::new(
            binary.clone(),
            ssh_destination.clone(),
        ))),
        _ => None,
    }
}

pub(crate) fn list_models(
    backend: ExecutionBackend,
    selected: &[String],
) -> Result<Vec<velune_application_api::SubscriptionModel>, crate::Error> {
    use crate::Error;
    use std::time::Duration;
    let launch =
        launcher(&backend).ok_or_else(|| Error::invalid("此提供商不支持从订阅读取模型。"))?;
    let models = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::invalid("无法读取订阅模型。"))?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(30), async {
                let process = launch.prepare(String::new(), String::new()).await?;
                velune_ai_provider::acp_cli::probe_selection(process, selected).await
            })
            .await
        })
        .map_err(|_| Error::invalid("读取订阅模型超时，请检查连接后重试。"))?
        .map_err(|error| {
            Error::invalid(match error {
                NativeErrorKind::Authentication
                    if matches!(backend, ExecutionBackend::DevinCli { .. }) =>
                {
                    "请在执行环境中运行 devin auth login。"
                }
                NativeErrorKind::Authentication => "请先在执行环境中登录订阅账户。",
                NativeErrorKind::InvalidInput => "请检查 CLI 路径和 SSH 目标。",
                NativeErrorKind::Unsupported => "当前 CLI 不支持读取订阅模型，请检查版本。",
                _ => "无法读取订阅模型，请检查执行环境和 CLI 路径。",
            })
        })?;
    Ok(models
        .into_iter()
        .map(|model| velune_application_api::SubscriptionModel {
            id: model.id,
            label: model.name,
            reasoning_levels: model.reasoning_levels,
            needs_selection: model.needs_selection,
        })
        .collect())
}

pub(crate) fn validate_target(binary: &str, destination: Option<&str>) -> Result<(), &'static str> {
    let absolute = if destination.is_some() {
        binary.starts_with('/')
    } else {
        Path::new(binary).is_absolute()
    };
    if !absolute || binary.chars().any(char::is_control) {
        return Err("CLI 可执行文件须为目标环境中的绝对路径。");
    }
    if let Some(destination) = destination {
        let invalid_component = |part: &str| part.is_empty() || part.starts_with('-');
        let invalid_address = match destination.split_once('@') {
            Some((user, host)) => {
                invalid_component(user) || invalid_component(host) || host.contains('@')
            }
            None => invalid_component(destination),
        };
        if invalid_address
            || destination.contains(['/', '\\'])
            || destination
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err("SSH 目标须为 OpenSSH 主机别名或 user@host。");
        }
    }
    Ok(())
}

pub(crate) fn target(
    binary: &str,
    destination: Option<&str>,
) -> Result<ExecutionTarget, NativeErrorKind> {
    validate_target(binary, destination).map_err(|_| NativeErrorKind::InvalidInput)?;
    if cfg!(windows) && destination.is_some() {
        return Err(NativeErrorKind::Unsupported);
    }
    Ok(match destination {
        Some(destination) => ExecutionTarget::Ssh(SshTarget {
            binary: ssh_binary().ok_or(NativeErrorKind::Transport)?,
            destination: destination.to_owned(),
            port: None,
        }),
        None => ExecutionTarget::Local,
    })
}

fn ssh_binary() -> Option<PathBuf> {
    std::iter::once(PathBuf::from("/usr/bin/ssh"))
        .chain(
            std::env::var_os("PATH")
                .iter()
                .flat_map(std::env::split_paths)
                .map(|path| path.join("ssh")),
        )
        .find(|path| path.is_absolute() && path.is_file())
}

pub(crate) struct Workspace {
    pub(crate) target: ExecutionTarget,
    pub(crate) path: PathBuf,
    tunnel: Option<LoopbackTunnel>,
}

impl Workspace {
    pub(crate) fn prepare(
        mut self,
        child: Command,
        loopback_mcp: &str,
        profile: SessionProfile,
    ) -> Result<Process, NativeErrorKind> {
        let cwd = child
            .get_current_dir()
            .unwrap_or(&self.path)
            .to_str()
            .ok_or(NativeErrorKind::InvalidInput)?
            .to_owned();
        let prepared = self
            .target
            .prepare(child, None)
            .map_err(|_| NativeErrorKind::Transport)?;
        let mcp_endpoint = if loopback_mcp.is_empty() {
            String::new()
        } else {
            let tunnel = LoopbackTunnel::open(&self.target, loopback_mcp)
                .map_err(|_| NativeErrorKind::Transport)?;
            let endpoint = tunnel.endpoint().to_owned();
            self.tunnel = Some(tunnel);
            endpoint
        };
        Ok(Process {
            profile,
            command: prepared.command,
            input_prefix: prepared.input_prefix,
            cwd,
            mcp_endpoint,
            guard: Some(Box::new(self)),
        })
    }

    pub(crate) fn create(target: ExecutionTarget, files: &[(&str, &str, u32)]) -> Result<Self, ()> {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| ())?;
        let nonce = u128::from_ne_bytes(bytes);
        let name = format!("velune-acp-{nonce:032x}");
        if target.is_local() {
            let path = std::env::temp_dir().join(name);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&path)
                    .map_err(|_| ())?;
            }
            #[cfg(not(unix))]
            fs::create_dir(&path).map_err(|_| ())?;
            let workspace = Self {
                target,
                path,
                tunnel: None,
            };
            for (relative, content, mode) in files {
                use std::io::Write;
                let path = workspace.path.join(relative);
                fs::create_dir_all(path.parent().ok_or(())?).map_err(|_| ())?;
                let mut options = fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(*mode);
                }
                #[cfg(not(unix))]
                let _ = mode;
                options
                    .open(path)
                    .and_then(|mut file| file.write_all(content.as_bytes()))
                    .map_err(|_| ())?;
            }
            return Ok(workspace);
        }

        let path = PathBuf::from(format!("/tmp/{name}"));
        let mut mkdir = command("python3");
        mkdir
            .args([
                "-c",
                r#"
import json, os, shutil, sys
path = sys.argv[1]
os.mkdir(path, 0o700)
try:
    for relative, content, mode in json.load(sys.stdin):
        file_path = os.path.join(path, relative)
        os.makedirs(os.path.dirname(file_path), exist_ok=True)
        fd = os.open(file_path, os.O_CREAT | os.O_WRONLY | os.O_EXCL, mode)
        with os.fdopen(fd, "w", encoding="utf-8") as file:
            file.write(content)
except BaseException:
    shutil.rmtree(path, ignore_errors=True)
    raise
"#,
            ])
            .arg(&path);
        let input = serde_json::to_vec(files).map_err(|_| ())?;
        target.output(mkdir, Some(input), None).map_err(|_| ())?;
        Ok(Self {
            target,
            path,
            tunnel: None,
        })
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if self.target.is_local() {
            let _ = fs::remove_dir_all(&self.path);
            return;
        }
        let target = self.target.clone();
        let path = self.path.clone();
        let tunnel = self.tunnel.take();
        let _ = std::thread::Builder::new().spawn(move || {
            drop(tunnel);
            let _ = target.remove_dir_all(&path);
        });
    }
}
