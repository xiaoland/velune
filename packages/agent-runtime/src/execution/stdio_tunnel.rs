use super::{
    CloudflareSandboxTarget, Error, LocalCageTarget, PreparedCommand, ProbeBudget, ProcessLifetime,
    Result, StreamStderr, cloudflare_stream,
};
use crate::process_tree::ProcessTree;
use std::{
    collections::HashMap,
    io::{self, BufReader, Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_GRACE: Duration = Duration::from_millis(250);
const PIPE_POLL: Duration = Duration::from_millis(10);
const READY: &[u8] = b"VELUNE_LOOPBACK_READY ";
const STARTUP_LIMIT: usize = 16 * 1024;
const STDERR_LIMIT: usize = 32 * 1024;
const PAYLOAD_LIMIT: usize = 65536;
const CONNECTION_LIMIT: usize = 64;
const PIPE_QUEUE: usize = 32;
const SOCKET_QUEUE: usize = 2 * 1024 * 1024 / PAYLOAD_LIMIT;

const BRIDGE_FILE: &str = "loopback_bridge.py";
const BRIDGE: &str = include_str!("../../resources/loopback_bridge.py");

pub(super) struct StdioLoopbackTunnel {
    child: Option<ProcessLifetime>,
    connections: Arc<Connections>,
    threads: Vec<JoinHandle<()>>,
}

impl StdioLoopbackTunnel {
    pub(super) fn is_closed(&self) -> bool {
        self.connections.stopping.load(Ordering::Relaxed)
    }

    pub(super) fn open_cage(cage: &LocalCageTarget, host_port: u16) -> Result<(Self, u16)> {
        let PreparedCommand {
            mut command,
            input_prefix,
        } = cage.python_helper(BRIDGE_FILE, BRIDGE, &["-u"])?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = ProcessTree::spawn(&mut command)?;
        let stdin = child.take_stdin().expect("bridge stdin is piped");
        let stdout = child.take_stdout().expect("bridge stdout is piped");
        let stderr = child.take_stderr().expect("bridge stderr is piped");
        Self::open_with_io(
            ProcessLifetime::Process(child),
            stdin,
            stdout,
            StreamStderr::Pipe(stderr),
            input_prefix,
            host_port,
        )
    }

    pub(super) fn open_cloudflare(
        target: &CloudflareSandboxTarget,
        host_port: u16,
    ) -> Result<(Self, u16)> {
        let PreparedCommand {
            command,
            input_prefix,
        } = PreparedCommand::python(BRIDGE_FILE, BRIDGE, |loader| {
            let mut command = velune_process::command("python3");
            command.args(["-u", "-c", loader]);
            command
        });
        let stream = cloudflare_stream::spawn_direct(
            target,
            &command,
            &Default::default(),
            &ProbeBudget::new(TIMEOUT),
        )?;
        Self::open_with_io(
            stream.process.into(),
            stream.input,
            stream.stdout,
            StreamStderr::Captured(stream.stderr),
            input_prefix,
            host_port,
        )
    }

    fn open_with_io(
        child: ProcessLifetime,
        mut stdin: impl Write + Send + 'static,
        stdout: impl Read + Send + 'static,
        stderr: StreamStderr,
        input_prefix: Vec<u8>,
        host_port: u16,
    ) -> Result<(Self, u16)> {
        let host = SocketAddr::from(([127, 0, 0, 1], host_port));
        let connections = Arc::new(Connections::default());
        let mut tunnel = Self {
            child: Some(child),
            connections: connections.clone(),
            threads: Vec::new(),
        };
        let diagnostic = match stderr {
            StreamStderr::Captured(capture) => capture,
            StreamStderr::Pipe(stderr) => {
                let diagnostic = Arc::new(Mutex::new(Vec::new()));
                let capture = diagnostic.clone();
                tunnel.threads.push(thread::Builder::new().spawn(move || {
                    capture_stderr(stderr, &capture);
                })?);
                diagnostic
            }
        };

        let (output, frames) = mpsc::sync_channel(PIPE_QUEUE);
        let writer_connections = connections.clone();
        tunnel.threads.push(thread::Builder::new().spawn(move || {
            if stdin.write_all(&input_prefix).is_ok() {
                write_frames(stdin, &frames, &writer_connections);
            }
            drop(frames);
            writer_connections.stop();
        })?);

        let (ready, startup) = mpsc::sync_channel(1);
        tunnel.threads.push(thread::Builder::new().spawn(move || {
            let mut stdout = BufReader::new(stdout);
            let port = read_ready(&mut stdout);
            let started = port.is_ok();
            if ready.send(port).is_ok() && started {
                read_frames(stdout, host, &output, &connections);
                connections.stop();
            }
        })?);

        let (code, detail) = match startup.recv_timeout(TIMEOUT) {
            Ok(Ok(port)) => return Ok((tunnel, port)),
            Ok(Err(detail)) => ("protocol", detail),
            Err(mpsc::RecvTimeoutError::Timeout) => ("timeout", "等待客机监听地址超时"),
            Err(mpsc::RecvTimeoutError::Disconnected) => ("process_exit", "客机未报告监听地址"),
        };
        drop(tunnel);
        Err(startup_error(code, detail, &diagnostic.lock().unwrap()))
    }
}

impl Drop for StdioLoopbackTunnel {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let connections = self.connections.clone();
        let threads = std::mem::take(&mut self.threads);
        crate::reaping::defer(move || {
            connections.stop();
            let _ = child.wait_for_exit(STOP_GRACE);
            child.stop();
            for worker in threads {
                let _ = worker.join();
            }
            let entries = std::mem::take(&mut *connections.entries.lock().unwrap());
            for (_, connection) in entries {
                let _ = connection.worker.join();
            }
        });
    }
}

fn read_ready(stdout: &mut impl Read) -> std::result::Result<u16, &'static str> {
    let mut line = Vec::new();
    for _ in 0..STARTUP_LIMIT {
        let mut byte = [0];
        stdout
            .read_exact(&mut byte)
            .map_err(|_| "客机未报告监听地址")?;
        if byte[0] != b'\n' {
            line.push(byte[0]);
            continue;
        }
        if let Some(port) = line.strip_prefix(READY) {
            return std::str::from_utf8(port)
                .ok()
                .and_then(|port| port.parse().ok())
                .filter(|port| *port != 0)
                .ok_or("客机报告的监听端口无效");
        }
        line.clear();
    }
    Err("客机启动输出超过 16 KiB")
}

fn capture_stderr(mut stderr: impl Read, capture: &Mutex<Vec<u8>>) {
    let mut chunk = [0; 4096];
    while let Ok(count @ 1..) = stderr.read(&mut chunk) {
        let mut retained = capture.lock().unwrap();
        let room = STDERR_LIMIT - retained.len();
        retained.extend_from_slice(&chunk[..count.min(room)]);
    }
}

fn startup_error(code: &'static str, detail: &str, stderr: &[u8]) -> Error {
    let stderr_detail = if stderr.split(|byte| *byte == b'\n').any(|line| {
        line.strip_suffix(b"\r").unwrap_or(line) == b"VELUNE_LOOPBACK_ERROR socket_or_pipe"
    }) {
        "，客机无法监听回环或设置管道".into()
    } else if stderr.is_empty() {
        String::new()
    } else {
        format!("，已捕获标准错误（{} 字节）", stderr.len())
    };
    Error::Execution {
        code,
        detail: format!("宿主回环桥接启动失败：{detail}{stderr_detail}"),
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
enum Kind {
    Open = 1,
    Data = 2,
    Eof = 3,
    Close = 4,
}

struct Frame {
    kind: Kind,
    id: u32,
    payload: Vec<u8>,
}

impl Frame {
    fn control(kind: Kind, id: u32) -> Self {
        Self {
            kind,
            id,
            payload: Vec::new(),
        }
    }

    fn read(input: &mut impl Read) -> io::Result<Self> {
        let mut header = [0; 9];
        input.read_exact(&mut header)?;
        let id = u32::from_be_bytes(header[1..5].try_into().unwrap());
        let size = u32::from_be_bytes(header[5..9].try_into().unwrap()) as usize;
        let kind = match (header[0], size) {
            (1, 0) => Kind::Open,
            (2, 1..=PAYLOAD_LIMIT) => Kind::Data,
            (3, 0) => Kind::Eof,
            (4, 0) => Kind::Close,
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        let mut payload = vec![0; size];
        input.read_exact(&mut payload)?;
        Ok(Self { kind, id, payload })
    }

    fn write(self, output: &mut impl Write) -> io::Result<()> {
        let mut header = [0; 9];
        header[0] = self.kind as u8;
        header[1..5].copy_from_slice(&self.id.to_be_bytes());
        header[5..9].copy_from_slice(&(self.payload.len() as u32).to_be_bytes());
        output.write_all(&header)?;
        output.write_all(&self.payload)?;
        output.flush()
    }
}

fn write_frames(mut stdin: impl Write, frames: &Receiver<Frame>, connections: &Connections) {
    while !connections.stopping.load(Ordering::Relaxed) {
        match frames.recv_timeout(PIPE_POLL) {
            Ok(frame) => {
                if frame.write(&mut stdin).is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[derive(Default)]
struct Connections {
    stopping: AtomicBool,
    entries: Mutex<HashMap<u32, Connection>>,
}

impl Connections {
    fn stop(&self) {
        self.stopping.store(true, Ordering::Relaxed);
        for connection in self.entries.lock().unwrap().values_mut() {
            connection.close();
        }
    }

    fn dispatch(&self, frame: Frame, host: SocketAddr, output: &SyncSender<Frame>) -> bool {
        let mut entries = self.entries.lock().unwrap();
        if self.stopping.load(Ordering::Relaxed) {
            return false;
        }
        match frame.kind {
            Kind::Open => {
                entries.retain(|_, connection| !connection.worker.is_finished());
                if let Some(connection) = entries.get_mut(&frame.id) {
                    return connection.close();
                }
                if entries.len() >= CONNECTION_LIMIT {
                    return true;
                }
                match Connection::start(frame.id, host, output.clone()) {
                    Ok(connection) => {
                        entries.insert(frame.id, connection);
                        false
                    }
                    Err(_) => true,
                }
            }
            Kind::Data | Kind::Eof => entries
                .get_mut(&frame.id)
                .is_some_and(|connection| connection.deliver(frame)),
            Kind::Close => {
                if let Some(connection) = entries.get_mut(&frame.id) {
                    connection.close();
                }
                false
            }
        }
    }
}

fn read_frames(
    mut stdout: impl Read,
    host: SocketAddr,
    output: &SyncSender<Frame>,
    connections: &Connections,
) {
    while let Ok(frame) = Frame::read(&mut stdout) {
        let id = frame.id;
        if connections.dispatch(frame, host, output)
            && output.send(Frame::control(Kind::Close, id)).is_err()
        {
            break;
        }
    }
}

struct Connection {
    state: Arc<Mutex<ConnectionState>>,
    worker: JoinHandle<()>,
}

impl Connection {
    fn start(id: u32, host: SocketAddr, output: SyncSender<Frame>) -> io::Result<Self> {
        let (input, frames) = mpsc::sync_channel(SOCKET_QUEUE);
        let state = Arc::new(Mutex::new(ConnectionState {
            input: Some(input),
            stream: None,
        }));
        let worker_state = state.clone();
        let worker = thread::Builder::new().spawn(move || {
            let status = run_connection(id, host, &worker_state, frames, &output);
            let closed = worker_state.lock().unwrap().close();
            if closed && status.is_err() {
                let _ = output.send(Frame::control(Kind::Close, id));
            }
        })?;
        Ok(Self { state, worker })
    }

    fn close(&mut self) -> bool {
        self.state.lock().unwrap().close()
    }

    fn deliver(&mut self, frame: Frame) -> bool {
        let mut state = self.state.lock().unwrap();
        if let Some(input) = &state.input
            && matches!(input.try_send(frame), Err(mpsc::TrySendError::Full(_)))
        {
            return state.close();
        }
        false
    }
}

struct ConnectionState {
    input: Option<SyncSender<Frame>>,
    stream: Option<TcpStream>,
}

impl ConnectionState {
    fn close(&mut self) -> bool {
        let was_open = self.input.take().is_some();
        if let Some(stream) = self.stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        was_open
    }
}

fn run_connection(
    id: u32,
    host: SocketAddr,
    state: &Mutex<ConnectionState>,
    frames: Receiver<Frame>,
    output: &SyncSender<Frame>,
) -> io::Result<()> {
    let stream = TcpStream::connect_timeout(&host, CONNECT_TIMEOUT)?;
    stream.set_nodelay(true)?;
    {
        let mut state = state.lock().unwrap();
        if state.input.is_none() {
            return Ok(());
        }
        state.stream = Some(stream.try_clone()?);
    }
    thread::scope(|scope| {
        let mut writer_stream = &stream;
        let writer = thread::Builder::new().spawn_scoped(scope, move || {
            if write_socket(&mut writer_stream, frames).is_err() {
                abort_connection(id, state, output);
            }
        })?;
        if read_socket(&stream, id, output).is_err() {
            abort_connection(id, state, output);
        }
        let _ = writer.join();
        Ok(())
    })
}

fn abort_connection(id: u32, state: &Mutex<ConnectionState>, output: &SyncSender<Frame>) {
    let closed = state.lock().unwrap().close();
    if closed {
        let _ = output.send(Frame::control(Kind::Close, id));
    }
}

fn write_socket(stream: &mut &TcpStream, frames: Receiver<Frame>) -> io::Result<()> {
    for frame in frames {
        match frame.kind {
            Kind::Data => stream.write_all(&frame.payload)?,
            Kind::Eof => return stream.shutdown(Shutdown::Write),
            Kind::Open | Kind::Close => unreachable!("only data and EOF enter the socket queue"),
        }
    }
    Ok(())
}

fn read_socket(mut stream: impl Read, id: u32, output: &SyncSender<Frame>) -> io::Result<()> {
    loop {
        let mut payload = vec![0; PAYLOAD_LIMIT];
        let count = match stream.read(&mut payload) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            let _ = output.send(Frame::control(Kind::Eof, id));
            return Ok(());
        }
        payload.truncate(count);
        if output
            .send(Frame {
                kind: Kind::Data,
                id,
                payload,
            })
            .is_err()
        {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
    }
}

#[cfg(all(test, unix))]
#[path = "stdio_tunnel_tests.rs"]
mod tests;
