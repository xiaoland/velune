use super::bootstrap::BootstrapDriver;
use super::capabilities::LoopbackRoute;
use super::stdio_tunnel::StdioLoopbackTunnel;
use super::{
    BootstrapTransport, Error, ExecutionTarget, PreparedCommand, Result, SshTarget, absolute,
    bootstrap, unique_name,
};
use serde_json::json;
use std::{
    fs,
    io::Read,
    path::PathBuf,
    process::Command,
    process::Stdio,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
const TIMEOUT: Duration = Duration::from_secs(15);

impl SshTarget {
    pub(super) fn validate(&self) -> Result<()> {
        absolute(&self.binary)?;
        if self.destination.is_empty()
            || self.destination.starts_with('-')
            || self
                .destination
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || self.port == Some(0)
        {
            return Err(Error::new("SSH 目标或端口无效".into()));
        }
        Ok(())
    }
    pub(super) fn command(&self) -> Result<Command> {
        self.validate()?;
        let mut command = velune_process::command(&self.binary);
        command.args([
            "-T",
            "-a",
            "-x",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ConnectTimeout=10",
            "-o",
            "PermitLocalCommand=no",
        ]);
        if let Some(port) = self.port {
            command.arg("-p").arg(port.to_string());
        }
        Ok(command)
    }

    pub(super) fn observation_command(&self) -> Result<Command> {
        let mut command = self.command()?;
        command.args(["-o", "UpdateHostKeys=no"]);
        Ok(command)
    }

    pub(super) fn bootstrap_observation_command(&self) -> Result<PreparedCommand> {
        self.observation_command()
            .map(|command| self.bootstrap_on(command))
    }

    fn bootstrap_on(&self, mut command: Command) -> PreparedCommand {
        PreparedCommand::python(bootstrap::FILENAME, bootstrap::PROGRAM, |loader| {
            command
                .args(["-o", "ClearAllForwardings=yes"])
                .arg(&self.destination)
                .arg(format!("python3 -c {}", shell_quote(loader)));
            command
        })
    }
}

impl BootstrapDriver for SshTarget {
    fn bootstrap_command(&self) -> Result<PreparedCommand> {
        self.command().map(|command| self.bootstrap_on(command))
    }
}

pub(super) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub struct LoopbackTunnel {
    endpoint: String,
    master: Option<Mutex<crate::process_tree::ProcessTree>>,
    directory: Option<PathBuf>,
    stdio: Option<StdioLoopbackTunnel>,
}

impl LoopbackTunnel {
    pub fn open(target: &ExecutionTarget, endpoint: &str) -> Result<Self> {
        target.validate()?;
        let (port, suffix) = loopback_address(endpoint)?;
        let (tunnel, remote_port) = match target.loopback_route() {
            LoopbackRoute::Unsupported => return Err(Error::UnsupportedHostLoopback),
            LoopbackRoute::ReverseTunnel(ssh) => return Self::open_ssh(ssh, port, suffix),
            LoopbackRoute::StdioTunnel(cage) => StdioLoopbackTunnel::open_cage(cage, port)?,
            LoopbackRoute::CloudflareStream(cloud) => {
                StdioLoopbackTunnel::open_cloudflare(cloud, port)?
            }
            LoopbackRoute::Direct => {
                return Ok(Self {
                    endpoint: endpoint.into(),
                    master: None,
                    directory: None,
                    stdio: None,
                });
            }
        };
        Ok(Self {
            endpoint: format!("http://127.0.0.1:{remote_port}{suffix}"),
            master: None,
            directory: None,
            stdio: Some(tunnel),
        })
    }

    fn open_ssh(ssh: &SshTarget, port: u16, suffix: &str) -> Result<Self> {
        let directory = temporary_directory()?;
        let socket = directory.join("s");
        let mut command = ssh.command()?;
        command
            .args([
                "-M",
                "-N",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ControlPersist=no",
                "-o",
                "ExitOnForwardFailure=yes",
                "-S",
            ])
            .arg(&socket)
            .arg(&ssh.destination)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = match crate::process_tree::ProcessTree::spawn(&mut command) {
            Ok(child) => child,
            Err(error) => {
                let _ = fs::remove_dir_all(&directory);
                return Err(error.into());
            }
        };
        let diagnostic = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&diagnostic);
        let mut stderr = child.take_stderr().expect("SSH stderr is piped");
        thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(count) = stderr.read(&mut chunk) {
                if count == 0 {
                    break;
                }
                if let Ok(mut retained) = capture.lock() {
                    let count = count.min(32768_usize.saturating_sub(retained.len()));
                    retained.extend_from_slice(&chunk[..count]);
                }
            }
        });
        let mut tunnel = Self {
            endpoint: String::new(),
            master: Some(Mutex::new(child)),
            directory: Some(directory),
            stdio: None,
        };
        let deadline = Instant::now() + TIMEOUT;
        while !socket.exists() {
            if tunnel
                .master
                .as_mut()
                .expect("SSH master is present")
                .get_mut()
                .expect("unpublished SSH master")
                .try_wait()?
                .is_some()
            {
                return Err(ssh_connection_error(
                    "SSH loopback 连接未能建立",
                    &diagnostic,
                ));
            }
            if Instant::now() >= deadline {
                return Err(ssh_connection_error("SSH loopback 连接超时", &diagnostic));
            }
            thread::sleep(Duration::from_millis(20));
        }
        let mut forward = velune_process::command(&ssh.binary);
        forward.args(["-F", "none"]);
        forward
            .arg("-S")
            .arg(&socket)
            .args(["-O", "forward", "-R"])
            .arg(format!("127.0.0.1:0:127.0.0.1:{port}"))
            .arg(&ssh.destination);
        let bytes = crate::native::rpc::bounded_process(forward, None, 32768)
            .map_err(|error| Error::new(format!("SSH loopback 转发失败：{error}")))?;
        let remote_port = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|value| value.trim().parse::<u16>().ok())
            .filter(|value| *value != 0)
            .ok_or_else(|| Error::new("SSH 未返回有效的远程 loopback 端口".into()))?;
        BootstrapTransport::new(ssh)
            .request(&json!({"operation":"verify_loopback", "port":remote_port}))?;
        tunnel.endpoint = format!("http://127.0.0.1:{remote_port}{suffix}");
        Ok(tunnel)
    }

    /// A bridge can end independently of its binding, e.g. after a guest restarts.
    pub fn is_closed(&self) -> bool {
        if let Some(master) = &self.master {
            return !matches!(
                master
                    .lock()
                    .ok()
                    .and_then(|mut child| child.try_wait().ok()),
                Some(None)
            );
        }
        self.stdio
            .as_ref()
            .is_some_and(StdioLoopbackTunnel::is_closed)
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl Drop for LoopbackTunnel {
    fn drop(&mut self) {
        let child = self.master.take();
        let directory = self.directory.take();
        let stdio = self.stdio.take();
        if child.is_none() && directory.is_none() && stdio.is_none() {
            return;
        }
        crate::reaping::defer(move || {
            drop(child);
            if let Some(directory) = directory {
                let _ = fs::remove_dir_all(directory);
            }
            drop(stdio);
        });
    }
}

fn ssh_connection_error(message: &str, diagnostic: &Mutex<Vec<u8>>) -> Error {
    let detail = diagnostic
        .lock()
        .ok()
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .unwrap_or_default();
    Error::new(if detail.is_empty() {
        message.into()
    } else {
        format!("{message}：{detail}")
    })
}

fn loopback_address(endpoint: &str) -> Result<(u16, &str)> {
    let address = endpoint
        .strip_prefix("http://127.0.0.1:")
        .ok_or_else(|| Error::new("运行时服务必须为 HTTP IPv4 loopback 地址".into()))?;
    let (port, suffix) = address
        .split_once('/')
        .map_or((address, ""), |(port, _)| (port, &address[port.len()..]));
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| Error::new("运行时 loopback 服务端口无效".into()))?;
    Ok((port, suffix))
}

fn temporary_directory() -> Result<PathBuf> {
    #[cfg(unix)]
    let root = PathBuf::from("/tmp");
    #[cfg(not(unix))]
    let root = std::env::temp_dir();
    let directory = root.join(format!("velune-ssh-{}", unique_name()?));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
    }
    #[cfg(not(unix))]
    fs::DirBuilder::new().create(&directory)?;
    Ok(directory)
}
