use super::{
    Error, ExecutionTarget, PreparedCommand, Result, RuntimeEnvironmentSettings,
    bootstrap::{BootstrapTransport, RemoteCommand},
    cloudflare::valid_sandbox_id,
    cloudflare_stream::{self, Connection, Handshake, Open, ServerFrame, StreamFrames},
    helper_budget, unique_name,
};
use crate::{
    execution::ProcessLifetime,
    native::rpc::{CONTROL_TIMEOUT, MAX_STDERR_BYTES, process_with_output_limits},
    process_tree::ProcessTree,
    transport::PipeWriter,
};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io::{self, BufRead, BufReader, Cursor, Read},
    path::{Path, PathBuf},
    process::{ChildStdout, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Instant,
};

const FRAME_LIMIT: usize = 128 * 1024;
const RECORD_LIMIT: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DetachedSessionHandle {
    pub target: ExecutionTarget,
    pub id: String,
    pub generation: String,
    pub session_id: String,
    pub guest_id: String,
    pub resource_dir: Option<PathBuf>,
}

impl DetachedSessionHandle {
    pub fn matches_target(&self, target: &ExecutionTarget) -> bool {
        match (&self.target, target) {
            (
                ExecutionTarget::CloudflareSandbox(saved),
                ExecutionTarget::CloudflareSandbox(current),
            ) => saved.identity_endpoint() == current.identity_endpoint(),
            (saved, current) => saved == current,
        }
    }
}

#[derive(Serialize)]
pub(super) struct DetachedIdentity<'a> {
    handle_id: &'a str,
    generation: &'a str,
    session_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    guest_id: Option<&'a str>,
}

impl DetachedIdentity<'_> {
    fn new(handle: &DetachedSessionHandle) -> DetachedIdentity<'_> {
        DetachedIdentity {
            handle_id: &handle.id,
            generation: &handle.generation,
            session_id: &handle.session_id,
            guest_id: (!handle.guest_id.is_empty()).then_some(handle.guest_id.as_str()),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DetachedSessionState {
    Running,
    Finished,
    Missing,
    Stale,
    Gap,
    Terminated,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct DetachedSessionStatus {
    pub status: DetachedSessionState,
    pub cursor: u64,
    pub head: u64,
    pub exit_code: Option<i32>,
    pub terminal_reason: Option<String>,
    pub owned: bool,
    guest_id: Option<String>,
    handle_id: Option<String>,
    generation: Option<String>,
    session_id: Option<String>,
}

pub(crate) struct DetachedConnection {
    pub(crate) handle: DetachedSessionHandle,
    pub(crate) status: DetachedSessionStatus,
    pub(crate) child: ProcessLifetime,
    pub(crate) input: PipeWriter,
    pub(crate) output: DetachedOutput,
    pub(crate) stderr: Arc<Mutex<Vec<u8>>>,
}

impl ExecutionTarget {
    pub fn supports_detached_sessions(&self) -> bool {
        matches!(self, Self::CloudflareSandbox(_)) || self.ssh_target().is_some()
    }

    pub(crate) fn launch_detached(
        &self,
        launch: impl Into<PreparedCommand>,
        os_home: Option<&Path>,
        settings: &RuntimeEnvironmentSettings,
        session_id: &str,
        generation: &str,
        resource_dir: Option<&Path>,
    ) -> Result<DetachedConnection> {
        let PreparedCommand {
            mut command,
            input_prefix,
        } = launch.into();
        self.configure_command(&mut command, os_home)?;
        if let Some(path) = resource_dir {
            self.validate_path(path)?;
        }
        validate_identity(session_id)?;
        validate_identity(generation)?;
        let mut handle = DetachedSessionHandle {
            target: self.clone(),
            id: unique_name()?,
            generation: generation.into(),
            session_id: session_id.into(),
            guest_id: String::new(),
            resource_dir: resource_dir.map(Path::to_path_buf),
        };
        let remote = RemoteCommand::new(&command, settings)?;
        if let Self::CloudflareSandbox(cloud) = self {
            let connection = Connection::open_with_input(
                cloud,
                Open::Spawn {
                    command: remote,
                    detach: Some(DetachedIdentity::new(&handle)),
                },
                input_prefix,
                &helper_budget(),
            )?;
            let Handshake::Ready(status) = &connection.handshake else {
                return Err(protocol_error());
            };
            status.check_stream(0)?;
            if status.status != DetachedSessionState::Running {
                return Err(session_error("process_exit", "远端分离会话已在启动时结束"));
            }
            handle.guest_id = status.guest_id.clone().ok_or_else(protocol_error)?;
            validate_identity(&handle.guest_id)?;
            status.check_identity(&handle)?;
            handle.target = Self::CloudflareSandbox(cloud.clone().with_auth_token(None));
            let status = status.clone();
            return cloudflare_connection(connection, handle, false, status);
        }
        let transport = self.detached_transport()?;
        let request = json!({
            "operation": "launch_detached",
            "stdin_prefix": base64::engine::general_purpose::STANDARD.encode(input_prefix),
            "id": handle.id,
            "generation": handle.generation,
            "session_id": handle.session_id,
            "harness_id": velune_conversation::RuntimeKind::ClaudeCode.id(),
            "resource_dir": resource_dir,
            "cursor": 0,
            "argv": remote.argv,
            "environment": remote.environment,
            "cwd": remote.cwd,
            "use_guest_default_claude_config": os_home.is_none()
                && matches!(self, Self::ClaudeCage(_)),
        });
        let connection = PendingConnection::start(transport.prepare_request(&request)?)?;
        connection.status.check_stream(0)?;
        if connection.status.status != DetachedSessionState::Running {
            return Err(session_error("process_exit", "远端分离会话已在启动时结束"));
        }
        handle.guest_id = connection
            .status
            .guest_id
            .clone()
            .ok_or_else(protocol_error)?;
        validate_identity(&handle.guest_id)?;
        connection.status.check_identity(&handle)?;
        Ok(connection.confirm(handle, false))
    }

    pub(crate) fn attach_detached(
        &self,
        handle: &DetachedSessionHandle,
        cursor: u64,
    ) -> Result<Option<DetachedConnection>> {
        if let Self::CloudflareSandbox(cloud) = self {
            self.validate_detached_handle(handle)?;
            let connection = Connection::open(
                cloud,
                Open::Attach {
                    identity: DetachedIdentity::new(handle),
                    cursor,
                },
                &helper_budget(),
            )?;
            let status = match &connection.handshake {
                Handshake::Ready(status) | Handshake::Rejected(status) => status,
                Handshake::Direct => return Err(protocol_error()),
            };
            status.check_identity(handle)?;
            if matches!(
                status.status,
                DetachedSessionState::Missing | DetachedSessionState::Terminated
            ) {
                return Ok(None);
            }
            status.check_stream(cursor)?;
            if !matches!(connection.handshake, Handshake::Ready(_)) {
                return Err(protocol_error());
            }
            let status = status.clone();
            return cloudflare_connection(connection, handle.clone(), true, status).map(Some);
        }
        let prepared = self.detached_request("attach_detached", handle, cursor)?;
        let connection = PendingConnection::start(prepared)?;
        connection.status.check_identity(handle)?;
        if matches!(
            connection.status.status,
            DetachedSessionState::Missing | DetachedSessionState::Terminated
        ) {
            return Ok(None);
        }
        connection.status.check_stream(cursor)?;
        Ok(Some(connection.confirm(handle.clone(), true)))
    }

    pub fn inspect_detached(
        &self,
        handle: &DetachedSessionHandle,
    ) -> Result<DetachedSessionStatus> {
        self.detached_control("inspect_detached", "detached/inspect", handle)
    }

    pub fn terminate_detached(
        &self,
        handle: &DetachedSessionHandle,
    ) -> Result<DetachedSessionStatus> {
        self.detached_control("terminate_detached", "detached/terminate", handle)
    }

    fn detached_transport(&self) -> Result<BootstrapTransport<'_>> {
        self.validate()?;
        self.ssh_target()
            .map(|ssh| BootstrapTransport::new(ssh))
            .ok_or_else(|| Error::Execution {
                code: "unsupported_stream",
                detail: "此运行环境不支持分离会话".into(),
            })
    }

    fn validate_detached_handle(&self, handle: &DetachedSessionHandle) -> Result<()> {
        if !handle.matches_target(self) {
            return Err(session_error("stale", "分离会话的运行目标已变化"));
        }
        for identity in [
            &handle.id,
            &handle.session_id,
            &handle.generation,
            &handle.guest_id,
        ] {
            validate_identity(identity)?;
        }
        if let Some(path) = &handle.resource_dir {
            self.validate_path(path)?;
        }
        if matches!(self, Self::CloudflareSandbox(_)) && !valid_sandbox_id(&handle.id) {
            return Err(protocol_error());
        }
        Ok(())
    }

    fn detached_request(
        &self,
        operation: &str,
        handle: &DetachedSessionHandle,
        cursor: u64,
    ) -> Result<PreparedCommand> {
        self.validate_detached_handle(handle)?;
        self.detached_transport()?.prepare_request(&json!({
            "operation": operation,
            "id": handle.id,
            "generation": handle.generation,
            "session_id": handle.session_id,
            "guest_id": handle.guest_id,
            "resource_dir": handle.resource_dir,
            "cursor": cursor,
        }))
    }

    fn detached_control(
        &self,
        operation: &str,
        cloud_operation: &str,
        handle: &DetachedSessionHandle,
    ) -> Result<DetachedSessionStatus> {
        if let Self::CloudflareSandbox(cloud) = self {
            self.validate_detached_handle(handle)?;
            let status = cloud.detached_control(
                cloud_operation,
                DetachedIdentity::new(handle),
                &helper_budget(),
            )?;
            status.check_identity(handle)?;
            return Ok(status);
        }
        let prepared = self.detached_request(operation, handle, 0)?;
        let bytes = process_with_output_limits(
            prepared.command,
            Some(prepared.input_prefix),
            Some(FRAME_LIMIT),
            MAX_STDERR_BYTES,
            &helper_budget(),
        )
        .map_err(|error| Error::Execution {
            code: error.code(),
            detail: error.to_string(),
        })?;
        let status = serde_json::from_slice::<DetachedSessionStatus>(&bytes)
            .map_err(|_| protocol_error())?;
        status.check_identity(handle)?;
        Ok(status)
    }
}

fn validate_identity(value: &str) -> Result<()> {
    if value.is_empty() || value.chars().count() > 512 || value.chars().any(char::is_control) {
        return Err(session_error("protocol", "分离会话标识无效"));
    }
    Ok(())
}

fn session_error(code: &'static str, detail: &str) -> Error {
    Error::Execution {
        code,
        detail: detail.into(),
    }
}

fn protocol_error() -> Error {
    session_error("protocol", "远端分离会话返回无效确认")
}

impl DetachedSessionStatus {
    fn check_identity(&self, handle: &DetachedSessionHandle) -> Result<()> {
        if self.status == DetachedSessionState::Stale
            || self.owned
                && (self.guest_id.as_deref() != Some(&handle.guest_id)
                    || self.handle_id.as_deref() != Some(&handle.id)
                    || self.generation.as_deref() != Some(&handle.generation)
                    || self.session_id.as_deref() != Some(&handle.session_id))
        {
            return Err(session_error("stale", "远端分离会话身份已变化"));
        }
        if !self.owned
            && matches!(
                self.status,
                DetachedSessionState::Running | DetachedSessionState::Finished
            )
        {
            return Err(protocol_error());
        }
        Ok(())
    }

    fn check_stream(&self, cursor: u64) -> Result<()> {
        if self.status == DetachedSessionState::Gap {
            return Err(session_error("gap", "远端分离会话的回放记录不完整"));
        }
        if !self.owned
            || !matches!(
                self.status,
                DetachedSessionState::Running | DetachedSessionState::Finished
            )
            || self.cursor != cursor
            || self.head < cursor
        {
            return Err(protocol_error());
        }
        Ok(())
    }
}

struct PendingConnection {
    status: DetachedSessionStatus,
    child: ProcessTree,
    input: PipeWriter,
    reader: BufReader<ChildStdout>,
    stderr: Arc<Mutex<Vec<u8>>>,
}

impl PendingConnection {
    fn start(prepared: PreparedCommand) -> Result<Self> {
        let mut command = prepared.command;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let deadline = Instant::now() + CONTROL_TIMEOUT;
        let mut child = ProcessTree::spawn(&mut command).map_err(|error| Error::Execution {
            code: "spawn",
            detail: format!("远端分离会话连接无法启动：{error}"),
        })?;
        let input = PipeWriter::new(child.take_stdin().expect("connection stdin is piped"))?;
        let mut reader = BufReader::new(child.take_stdout().expect("connection stdout is piped"));
        let mut stderr_output = child.take_stderr().expect("connection stderr is piped");
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let capture = Arc::clone(&stderr);
        thread::Builder::new()
            .name("velune-detached-stderr".into())
            .spawn(move || {
                let mut chunk = [0; 8192];
                while let Ok(count @ 1..) = stderr_output.read(&mut chunk) {
                    retain_stderr(&capture, &chunk[..count]);
                }
            })?;
        let (send, ack) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("velune-detached-handshake".into())
            .spawn(move || {
                let status = read_line(&mut reader).and_then(|line| {
                    serde_json::from_slice::<DetachedSessionStatus>(&line).map_err(io::Error::other)
                });
                let _ = send.send(status.map(|status| (reader, status)));
            })?;
        input
            .write(prepared.input_prefix, deadline)
            .map_err(|error| {
                if error.kind() == io::ErrorKind::TimedOut {
                    session_error("timeout", "远端分离会话连接超时")
                } else {
                    session_error("transport", "无法发送远端分离会话请求")
                }
            })?;
        let (reader, status) = ack
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => session_error("timeout", "远端分离会话连接超时"),
                mpsc::RecvTimeoutError::Disconnected => {
                    session_error("transport", "远端分离会话连接已关闭")
                }
            })?
            .map_err(|error| {
                if error.kind() == io::ErrorKind::UnexpectedEof {
                    session_error("transport", "远端分离会话确认前连接已关闭")
                } else {
                    protocol_error()
                }
            })?;
        Ok(Self {
            status,
            child,
            input,
            reader,
            stderr,
        })
    }

    fn confirm(self, handle: DetachedSessionHandle, replay: bool) -> DetachedConnection {
        let output = DetachedOutput::new(
            DetachedFrames::Ssh(self.reader),
            &handle,
            &self.status,
            replay,
            &self.stderr,
        );
        DetachedConnection {
            handle,
            status: self.status,
            child: ProcessLifetime::Process(self.child),
            input: self.input,
            output,
            stderr: self.stderr,
        }
    }
}

fn cloudflare_connection(
    connection: Connection,
    handle: DetachedSessionHandle,
    replay: bool,
    status: DetachedSessionStatus,
) -> Result<DetachedConnection> {
    let output = DetachedOutput::new(
        DetachedFrames::Cloudflare(connection.frames),
        &handle,
        &status,
        replay,
        &connection.stderr,
    );
    Ok(DetachedConnection {
        handle,
        status,
        child: connection.process.into(),
        input: PipeWriter::new(connection.input)?,
        output,
        stderr: connection.stderr,
    })
}

fn read_line(reader: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    reader
        .take(FRAME_LIMIT as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.len() > FRAME_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized guest frame",
        ));
    }
    if line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "incomplete guest frame",
        ));
    }
    Ok(line)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum GuestFrame {
    Event {
        cursor: u64,
        stream: GuestStream,
        data: String,
    },
    Status(DetachedSessionStatus),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum GuestStream {
    Stdout,
    Stderr,
    Stdin,
}

enum DetachedFrames {
    Ssh(BufReader<ChildStdout>),
    Cloudflare(StreamFrames),
}

pub(crate) struct DetachedOutput {
    frames: DetachedFrames,
    cursor: u64,
    replay_head: Option<u64>,
    handle: DetachedSessionHandle,
    stderr: Arc<Mutex<Vec<u8>>>,
    stdout_partial: Vec<u8>,
    stdin_partial: Vec<u8>,
    ready: Cursor<Vec<u8>>,
    ended: bool,
}

impl DetachedOutput {
    fn new(
        frames: DetachedFrames,
        handle: &DetachedSessionHandle,
        status: &DetachedSessionStatus,
        replay: bool,
        stderr: &Arc<Mutex<Vec<u8>>>,
    ) -> Self {
        Self {
            frames,
            cursor: status.cursor,
            replay_head: replay.then_some(status.head),
            handle: handle.clone(),
            stderr: Arc::clone(stderr),
            stdout_partial: Vec::new(),
            stdin_partial: Vec::new(),
            ready: Cursor::default(),
            ended: false,
        }
    }

    fn replay_complete(&mut self) {
        self.replay_head = None;
        self.ready = Cursor::new(b"{\"type\":\"velune_detached_replay_complete\"}\n".to_vec());
    }

    fn read_frame(&mut self) -> io::Result<()> {
        let cloud = matches!(self.frames, DetachedFrames::Cloudflare(_));
        if !cloud && self.replay_head == Some(self.cursor) {
            self.replay_complete();
            return Ok(());
        }
        let frame = match &mut self.frames {
            DetachedFrames::Ssh(reader) => {
                serde_json::from_slice(&read_line(reader)?).map_err(io::Error::other)?
            }
            DetachedFrames::Cloudflare(frames) => match frames.next()? {
                ServerFrame::Event {
                    cursor,
                    stream,
                    data,
                } if self.replay_head != Some(self.cursor) => GuestFrame::Event {
                    cursor,
                    stream,
                    data,
                },
                ServerFrame::ReplayComplete { cursor }
                    if self.replay_head == Some(cursor) && cursor == self.cursor =>
                {
                    self.replay_complete();
                    return Ok(());
                }
                ServerFrame::Exit {
                    status: Some(status),
                    ..
                } => GuestFrame::Status(status),
                _ => return Err(cloudflare_stream::invalid_frame()),
            },
        };
        match frame {
            GuestFrame::Event {
                cursor,
                stream,
                data,
            } => {
                if self.cursor.checked_add(1) != Some(cursor) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "guest frame sequence gap",
                    ));
                }
                self.cursor = cursor;
                let data = if cloud {
                    cloudflare_stream::decode_chunk(&data)?
                } else {
                    base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .map_err(io::Error::other)?
                };
                match stream {
                    GuestStream::Stdout => {
                        self.ready =
                            Cursor::new(join_records(&mut self.stdout_partial, &data, false)?);
                    }
                    GuestStream::Stdin => {
                        self.ready =
                            Cursor::new(join_records(&mut self.stdin_partial, &data, true)?);
                    }
                    GuestStream::Stderr => retain_stderr(&self.stderr, &data),
                }
            }
            GuestFrame::Status(status) => {
                if status.status != DetachedSessionState::Finished
                    || !status.owned
                    || status.guest_id.as_deref() != Some(&self.handle.guest_id)
                    || cloud
                        && (status.check_identity(&self.handle).is_err()
                            || status.head != self.cursor)
                    || status.cursor != self.cursor
                    || self.replay_head.is_some()
                    || !self.stdout_partial.is_empty()
                    || !self.stdin_partial.is_empty()
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "invalid guest completion frame",
                    ));
                }
                let mut exit =
                    json!({"type": "velune_detached_exit", "exit_code": status.exit_code});
                if let Some(reason) = status.terminal_reason {
                    exit["terminal_reason"] = json!(reason);
                }
                self.ready = Cursor::new(format!("{exit}\n").into_bytes());
                self.ended = true;
            }
        }
        Ok(())
    }
}

pub(super) fn retain_stderr(stderr: &Mutex<Vec<u8>>, data: &[u8]) {
    if let Ok(mut stderr) = stderr.lock() {
        let take = data
            .len()
            .min((MAX_STDERR_BYTES + 1).saturating_sub(stderr.len()));
        stderr.extend_from_slice(&data[..take]);
    }
}

impl Read for DetachedOutput {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.ready.read(buffer)?;
            if count != 0 || self.ended || buffer.is_empty() {
                return Ok(count);
            }
            self.read_frame()?;
        }
    }
}

fn join_records(partial: &mut Vec<u8>, data: &[u8], input: bool) -> io::Result<Vec<u8>> {
    let mut records = Vec::new();
    for segment in data.split_inclusive(|&byte| byte == b'\n') {
        if segment.len() > RECORD_LIMIT.saturating_sub(partial.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized guest runtime record",
            ));
        }
        partial.extend_from_slice(segment);
        if segment.last() != Some(&b'\n') {
            break;
        }
        if input {
            records.extend_from_slice(b"{\"type\":\"velune_detached_input\",\"frame\":");
            records.extend_from_slice(&partial[..partial.len() - 1]);
            records.extend_from_slice(b"}\n");
        } else {
            records.extend_from_slice(partial);
        }
        *partial = Vec::new();
    }
    Ok(records)
}
