use super::{
    CloudflareSandboxTarget, Error, Result,
    bootstrap::RemoteCommand,
    cloudflare::{check_budget, runtime, wait_for_response},
    detached::{DetachedIdentity, DetachedSessionStatus, GuestStream, retain_stderr},
};
use crate::{native::rpc::CONTROL_TIMEOUT, probe::ProbeBudget};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use reqwest::{
    Url,
    header::{AUTHORIZATION, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io::{self, Cursor, Read, Write},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{Arc, Condvar, Mutex, mpsc},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    sync::{mpsc as async_mpsc, oneshot},
    time::timeout,
};
use tokio_websockets::{
    ClientBuilder, Connector, Limits, MaybeTlsStream, Message, WebSocketStream,
};

const FRAME_LIMIT: usize = 128 * 1024;
const CHUNK_LIMIT: usize = 64 * 1024;
const QUEUED_FRAMES: usize = 16;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Open<'a> {
    Spawn {
        #[serde(flatten)]
        command: RemoteCommand<'a>,
        #[serde(skip_serializing_if = "Option::is_none")]
        detach: Option<DetachedIdentity<'a>>,
    },
    Attach {
        #[serde(flatten)]
        identity: DetachedIdentity<'a>,
        cursor: u64,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum ServerFrame {
    PrefixAccepted,
    Ready {
        pid: Option<u32>,
        status: Option<DetachedSessionStatus>,
    },
    Stdout {
        data: String,
    },
    Stderr {
        data: String,
    },
    Event {
        cursor: u64,
        stream: GuestStream,
        data: String,
    },
    ReplayComplete {
        cursor: u64,
    },
    Exit {
        exit_code: Option<i32>,
        terminal_reason: Option<String>,
        status: Option<DetachedSessionStatus>,
    },
    Error {
        status: Option<DetachedSessionStatus>,
    },
}

pub(super) enum Handshake {
    Direct,
    Ready(DetachedSessionStatus),
    Rejected(DetachedSessionStatus),
}

pub(super) struct Connection {
    pub(super) process: StreamProcess,
    pub(super) input: StreamInput,
    pub(super) frames: StreamFrames,
    pub(super) stderr: Arc<Mutex<Vec<u8>>>,
    pub(super) handshake: Handshake,
}

impl Connection {
    pub(super) fn open(
        target: &CloudflareSandboxTarget,
        request: Open<'_>,
        budget: &ProbeBudget,
    ) -> Result<Self> {
        Self::open_with_input(target, request, Vec::new(), budget)
    }

    pub(super) fn open_with_input(
        target: &CloudflareSandboxTarget,
        request: Open<'_>,
        input_prefix: Vec<u8>,
        budget: &ProbeBudget,
    ) -> Result<Self> {
        let budget = budget.limited_to(CONTROL_TIMEOUT);
        check_budget(&budget)?;
        let mut url = target.url("stream")?;
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).map_err(|_| protocol_error())?;
        let auth = target.auth_header()?;
        let detached = !matches!(request, Open::Spawn { detach: None, .. });
        let request = serde_json::to_string(&request).map_err(|_| protocol_error())?;
        if request.len() > FRAME_LIMIT {
            return Err(failure(
                "body_limit",
                "Cloudflare Sandbox 启动请求超过大小上限",
            ));
        }

        let (send, ready) = mpsc::sync_channel(1);
        let (input, writes) = async_mpsc::channel(1);
        let (output, frames) = async_mpsc::channel(QUEUED_FRAMES);
        let (stop, shutdown) = oneshot::channel();
        let (finished, wait) = mpsc::sync_channel(1);
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&stderr);
        let exit = Arc::new(StreamExit::default());
        let result = Arc::clone(&exit);
        let task = runtime()?.spawn(async move {
            match open_socket(url, auth, request, detached, input_prefix).await {
                Ok((socket, handshake)) => {
                    let rejected = matches!(handshake, Handshake::Rejected(_));
                    if send.send(Ok(handshake)).is_ok() && !rejected {
                        bridge(
                            socket, writes, output, shutdown, detached, &captured, &result,
                        )
                        .await;
                    } else {
                        let mut socket = socket;
                        let _ = timeout(CLOSE_TIMEOUT, socket.close()).await;
                    }
                }
                Err(error) => {
                    let _ = send.send(Err(error));
                }
            }
            let _ = finished.send(());
        });
        let handshake = match wait_for_response(&ready, &budget).and_then(|ready| {
            check_budget(&budget)?;
            ready
        }) {
            Ok(handshake) => handshake,
            Err(error) => {
                task.abort();
                return Err(error);
            }
        };
        let process = StreamProcess {
            stop: Some(stop),
            finished: Some(wait),
            exit,
        };
        Ok(Self {
            process,
            input: StreamInput(input),
            frames: StreamFrames(frames),
            stderr,
            handshake,
        })
    }
}

pub(super) struct DirectStream {
    pub(super) process: StreamProcess,
    pub(super) input: StreamInput,
    pub(super) stdout: DirectOutput,
    pub(super) stderr: Arc<Mutex<Vec<u8>>>,
}

pub(super) fn spawn_direct(
    target: &CloudflareSandboxTarget,
    command: &std::process::Command,
    settings: &super::RuntimeEnvironmentSettings,
    budget: &ProbeBudget,
) -> Result<DirectStream> {
    let connection = Connection::open(
        target,
        Open::Spawn {
            command: RemoteCommand::new(command, settings)?,
            detach: None,
        },
        budget,
    )?;
    Ok(DirectStream {
        process: connection.process,
        input: connection.input,
        stdout: DirectOutput {
            frames: connection.frames,
            bytes: Cursor::default(),
            ended: false,
        },
        stderr: connection.stderr,
    })
}

async fn open_socket(
    url: Url,
    auth: Option<HeaderValue>,
    request: String,
    detached: bool,
    input_prefix: Vec<u8>,
) -> Result<(Socket, Handshake)> {
    let mut builder = ClientBuilder::new()
        .uri(url.as_str())
        .map_err(|_| protocol_error())?
        .limits(Limits::default().max_payload_len(Some(FRAME_LIMIT)));
    if let Some(auth) = auth {
        builder = builder
            .add_header(AUTHORIZATION, auth)
            .map_err(|_| protocol_error())?;
    }
    let host = url
        .host_str()
        .ok_or_else(protocol_error)?
        .trim_matches(['[', ']']);
    let port = url
        .port()
        .unwrap_or(if url.scheme() == "wss" { 443 } else { 80 });
    let tcp = if host == "localhost" {
        TcpStream::connect(
            &[
                SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
                SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
            ][..],
        )
        .await
    } else {
        TcpStream::connect((host, port)).await
    }
    .map_err(|_| transport_error())?;
    let stream = if url.scheme() == "wss" {
        Connector::new()
            .map_err(|_| transport_error())?
            .wrap(host, tcp)
            .await
            .map_err(|_| transport_error())?
    } else {
        MaybeTlsStream::Plain(tcp)
    };
    let (mut socket, _) = builder
        .connect_on(stream)
        .await
        .map_err(|_| transport_error())?;
    // No process is committed until the entire private prelude arrives.
    // Keep each batch below the daemon's 1 MiB input queue, including base64.
    for batch in input_prefix.chunks(CHUNK_LIMIT * 8) {
        for part in batch.chunks(CHUNK_LIMIT) {
            let frame = json!({"op":"stdin_prefix","data":STANDARD.encode(part)});
            socket
                .send(Message::text(frame.to_string()))
                .await
                .map_err(|_| transport_error())?;
        }
        for _ in batch.chunks(CHUNK_LIMIT) {
            if !matches!(
                next_frame(&mut socket)
                    .await
                    .map_err(|_| transport_error())?,
                ServerFrame::PrefixAccepted
            ) {
                return Err(failure(
                    "spawn",
                    "Cloudflare Sandbox 不支持私有启动输入，请更新执行环境",
                ));
            }
        }
    }
    socket
        .send(Message::text(request))
        .await
        .map_err(|_| transport_error())?;
    let handshake = match next_frame(&mut socket)
        .await
        .map_err(|_| transport_error())?
    {
        ServerFrame::Ready {
            pid: Some(_),
            status: None,
        } if !detached => Handshake::Direct,
        ServerFrame::Ready {
            status: Some(status),
            ..
        } if detached => Handshake::Ready(status),
        ServerFrame::Error {
            status: Some(status),
        } if detached => Handshake::Rejected(status),
        ServerFrame::Error { .. } => {
            return Err(failure("spawn", "Cloudflare Sandbox 拒绝启动进程"));
        }
        _ => return Err(protocol_error()),
    };
    Ok((socket, handshake))
}

async fn next_frame(
    stream: &mut (
             impl futures_util::Stream<Item = std::result::Result<Message, tokio_websockets::Error>>
             + Unpin
         ),
) -> io::Result<ServerFrame> {
    while let Some(frame) = stream.next().await {
        let frame = frame.map_err(|_| disconnected())?;
        if frame.is_close() {
            break;
        }
        if frame.is_ping() || frame.is_pong() {
            continue;
        }
        if let Some(text) = frame.as_text() {
            return serde_json::from_str(text).map_err(|_| invalid_frame());
        }
        return Err(invalid_frame());
    }
    Err(disconnected())
}

async fn bridge(
    socket: Socket,
    writes: async_mpsc::Receiver<WriteChunk>,
    output: async_mpsc::Sender<io::Result<ServerFrame>>,
    mut shutdown: oneshot::Receiver<()>,
    detached: bool,
    stderr: &Mutex<Vec<u8>>,
    exit: &StreamExit,
) {
    let (mut sink, mut stream) = socket.split();
    let mut signal = false;
    let result = tokio::select! {
        biased;
        _ = &mut shutdown => {
            signal = !detached;
            Ok(())
        }
        result = read_frames(&mut stream, &output, stderr, exit, detached) => result,
        result = write_frames(&mut sink, writes) => result,
    };
    if let Err(error) = result {
        let _ = output.try_send(Err(error));
    }
    drop(output);
    let _ = timeout(CLOSE_TIMEOUT, async {
        if signal {
            sink.send(Message::text(r#"{"type":"signal","signal":"SIGTERM"}"#))
                .await?;
        }
        sink.close().await
    })
    .await;
}

async fn read_frames(
    stream: &mut SplitStream<Socket>,
    output: &async_mpsc::Sender<io::Result<ServerFrame>>,
    stderr: &Mutex<Vec<u8>>,
    exit: &StreamExit,
    detached: bool,
) -> io::Result<()> {
    loop {
        let frame = next_frame(stream).await?;
        let terminal = match &frame {
            ServerFrame::Exit {
                exit_code,
                terminal_reason,
                status: None,
            } if !detached => {
                let status = terminal_reason.clone().unwrap_or_else(|| {
                    exit_code.map_or_else(|| "已退出".into(), |code| format!("exit status: {code}"))
                });
                exit.record(status);
                true
            }
            ServerFrame::Exit {
                status: Some(_), ..
            } if detached => {
                exit.record("已退出".into());
                true
            }
            ServerFrame::Stderr { data } if !detached => {
                retain_stderr(stderr, &decode_chunk(data)?);
                continue;
            }
            _ => false,
        };
        output.send(Ok(frame)).await.map_err(|_| disconnected())?;
        if terminal {
            return Ok(());
        }
    }
}

struct WriteChunk {
    frame: Message,
    flushed: mpsc::SyncSender<io::Result<()>>,
}

async fn write_frames(
    sink: &mut SplitSink<Socket, Message>,
    mut writes: async_mpsc::Receiver<WriteChunk>,
) -> io::Result<()> {
    while let Some(WriteChunk { frame, flushed }) = writes.recv().await {
        let result = sink.send(frame).await.map_err(|_| disconnected());
        let failed = result.is_err();
        let _ = flushed.send(result);
        if failed {
            return Err(disconnected());
        }
    }
    sink.send(Message::text(r#"{"type":"stdin_eof"}"#))
        .await
        .map_err(|_| disconnected())?;
    std::future::pending().await
}

pub(super) struct StreamInput(async_mpsc::Sender<WriteChunk>);

impl Write for StreamInput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let size = bytes.len().min(CHUNK_LIMIT);
        if size == 0 {
            return Ok(0);
        }
        let (flushed, written) = mpsc::sync_channel(1);
        let frame = Message::text(
            json!({"type": "stdin", "data": STANDARD.encode(&bytes[..size])}).to_string(),
        );
        self.0
            .blocking_send(WriteChunk { frame, flushed })
            .map_err(|_| disconnected())?;
        written.recv().map_err(|_| disconnected())??;
        Ok(size)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
struct StreamExit {
    status: Mutex<Option<String>>,
    changed: Condvar,
}

impl StreamExit {
    fn record(&self, status: String) {
        *self.status.lock().expect("stream exit status") = Some(status);
        self.changed.notify_all();
    }
}

pub(crate) struct StreamProcess {
    stop: Option<oneshot::Sender<()>>,
    finished: Option<mpsc::Receiver<()>>,
    exit: Arc<StreamExit>,
}

impl StreamProcess {
    pub(super) fn try_wait(&self) -> Option<String> {
        self.exit.status.lock().expect("stream exit status").clone()
    }

    pub(super) fn wait_for_exit(&mut self, grace: Duration) {
        let exited = {
            let status = self.exit.status.lock().expect("stream exit status");
            let (status, _) = self
                .exit
                .changed
                .wait_timeout_while(status, grace, |status| status.is_none())
                .expect("stream exit status");
            status.is_some()
        };
        if !exited {
            self.stop();
        }
    }

    pub(super) fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let finished = self.finished.take();
            crate::reaping::defer(move || {
                let _ = stop.send(());
                if let Some(finished) = finished {
                    let _ = finished.recv_timeout(CLOSE_TIMEOUT * 2);
                }
            });
        }
    }
}

impl Drop for StreamProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) struct StreamFrames(async_mpsc::Receiver<io::Result<ServerFrame>>);

impl StreamFrames {
    pub(super) fn next(&mut self) -> io::Result<ServerFrame> {
        self.0.blocking_recv().ok_or_else(disconnected)?
    }
}

pub(super) struct DirectOutput {
    frames: StreamFrames,
    bytes: Cursor<Vec<u8>>,
    ended: bool,
}

impl Read for DirectOutput {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.bytes.read(buffer)?;
            if n != 0 || self.ended || buffer.is_empty() {
                return Ok(n);
            }
            match self.frames.next()? {
                ServerFrame::Stdout { data } => self.bytes = Cursor::new(decode_chunk(&data)?),
                ServerFrame::Exit { status: None, .. } => self.ended = true,
                _ => return Err(invalid_frame()),
            }
        }
    }
}

pub(super) fn decode_chunk(data: &str) -> io::Result<Vec<u8>> {
    let bytes = STANDARD.decode(data).map_err(|_| invalid_frame())?;
    if bytes.len() > CHUNK_LIMIT {
        return Err(invalid_frame());
    }
    Ok(bytes)
}

pub(super) fn invalid_frame() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Cloudflare Sandbox 返回无效 WebSocket 帧",
    )
}

fn disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::BrokenPipe,
        "Cloudflare Sandbox WebSocket 已关闭",
    )
}

fn protocol_error() -> Error {
    failure("protocol", "Cloudflare Sandbox 返回无效 WebSocket 启动确认")
}

fn transport_error() -> Error {
    failure("transport", "Cloudflare Sandbox WebSocket 连接失败")
}

fn failure(code: &'static str, detail: &str) -> Error {
    Error::Execution {
        code,
        detail: detail.into(),
    }
}

#[cfg(test)]
#[path = "cloudflare_stream_tests.rs"]
mod tests;

#[cfg(all(test, target_os = "macos"))]
#[path = "cloudflare_stream_live.rs"]
mod live;
