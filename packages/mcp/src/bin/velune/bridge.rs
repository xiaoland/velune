//! The client owns stdio. A host socket only lives until Velune quits.
use rmcp::model::RequestId;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, io, path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines},
    net::UnixStream,
    time::timeout,
};
use velune_mcp::local_ipc;

// The local socket is bound only after the application has opened its state.
// Retry connection establishment only, never an operation that may have been received.
pub(super) async fn connect(path: &Path) -> io::Result<UnixStream> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(35);
    let mut delay = Duration::from_millis(100);
    loop {
        match local_ipc::connect(path).await {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                if tokio::time::Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "等待宿主 35 秒后仍无法连接。请检查 Velune 是否运行及本机 MCP 启动日志",
                    ));
                }
                if delay == Duration::from_millis(100) {
                    eprintln!("Velune 本机 MCP 尚未就绪，正在等待宿主（最多 35 秒）…");
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_millis(500));
            }
            result => return result,
        }
    }
}

pub(super) async fn check(stream: UnixStream) -> io::Result<Value> {
    let mut host = Host::new(stream);
    timeout(Duration::from_secs(10), async {
        host.send(
            &json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"velune-check","version":velune_mcp::server::VERSION}
            }})
            .to_string(),
        )
        .await?;
        let line = host
            .0
            .next_line()
            .await?
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        let reply: Value = serde_json::from_str(&line)?;
        if reply["id"] != 1
            || !reply["result"]["protocolVersion"].is_string()
            || !reply["result"]["capabilities"]["tools"].is_object()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "宿主未报告 MCP 工具能力",
            ));
        }
        let version = reply["result"]["serverInfo"]["version"]
            .as_str()
            .unwrap_or("unknown");
        let protocol = reply["result"]["protocolVersion"].clone();
        host.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .await?;
        host.send(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#)
            .await?;
        while let Some(line) = host.0.next_line().await? {
            let reply: Value = serde_json::from_str(&line)?;
            if reply.get("id").is_none() && reply["method"].is_string() {
                continue;
            }
            if reply["id"] == 2
                && let Some(tools) = reply["result"]["tools"].as_array()
                && tools.iter().any(|tool| tool["name"] == "velune_read")
            {
                return Ok(velune_mcp::server::connection_report(
                    "stdio", version, protocol, tools,
                ));
            }
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "宿主未返回 Velune 工具列表",
            ));
        }
        Err(io::ErrorKind::UnexpectedEof.into())
    })
    .await
    .map_err(|_| io::ErrorKind::TimedOut)?
}

struct Host(Lines<BufReader<UnixStream>>);

impl Host {
    fn new(stream: UnixStream) -> Self {
        Self(BufReader::new(stream).lines())
    }

    async fn send(&mut self, line: &str) -> io::Result<()> {
        send(self.0.get_mut().get_mut(), line).await
    }
}

#[derive(Deserialize)]
struct Header {
    id: Option<RequestId>,
    method: Option<String>,
}

struct Handshake {
    id: RequestId,
    request: String,
    protocol: Option<String>,
    tools: bool,
}

async fn send(out: &mut (impl AsyncWrite + Unpin), line: &str) -> io::Result<()> {
    out.write_all(line.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await
}

async fn reply_error(
    out: &mut (impl AsyncWrite + Unpin),
    id: RequestId,
    code: i32,
    message: &str,
) -> io::Result<()> {
    let reply = json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}});
    send(out, &reply.to_string()).await
}

impl Handshake {
    fn accept(&mut self, line: &mut String) -> io::Result<()> {
        let mut reply: Value = serde_json::from_str(line)?;
        let Some(version) = reply["result"]["protocolVersion"].as_str() else {
            return Ok(()); // Pass through initialization errors as received.
        };
        self.protocol = Some(version.to_owned());
        if let Some(tools) = reply["result"]["capabilities"]["tools"].as_object_mut() {
            // A replacement host can advertise a different tool schema.
            self.tools = true;
            tools.insert("listChanged".into(), true.into());
            *line = reply.to_string();
        }
        Ok(())
    }
}

async fn reconnect(path: &Path, handshake: Option<&Handshake>) -> io::Result<Host> {
    let mut host = Host::new(local_ipc::connect(path).await?);
    // Clients with inline metadata do not use initialize.
    if let Some(init) = handshake {
        host.send(&init.request).await?;
        let line = host
            .0
            .next_line()
            .await?
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        let reply: Value = serde_json::from_str(&line)?;
        if reply["id"] != init.id.clone().into_json_value()
            || reply["result"]["protocolVersion"].as_str() != init.protocol.as_deref()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "宿主未接受原 MCP 协议版本，请重新连接客户端",
            ));
        }
        host.send(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .await?;
    }
    Ok(host)
}

#[derive(Default)]
struct Session {
    handshake: Option<Handshake>,
    pending: HashSet<RequestId>,
}

impl Session {
    fn record(&mut self, line: &str, id: RequestId, method: &str) {
        if method == "initialize" && self.handshake.is_none() {
            self.handshake = Some(Handshake {
                id: id.clone(),
                request: line.to_owned(),
                protocol: None,
                tools: false,
            });
        }
        self.pending.insert(id);
    }

    fn response(&mut self, mut line: String) -> io::Result<String> {
        // A partial line at EOF must not reach the client's JSON decoder.
        let header: Header = serde_json::from_str(&line)?;
        if let Header {
            id: Some(id),
            method: None,
        } = header
        {
            self.pending.remove(&id);
            if let Some(init) = &mut self.handshake
                && init.id == id
                && init.protocol.is_none()
            {
                init.accept(&mut line)?;
            }
        }
        Ok(line)
    }

    async fn disconnected(&mut self, output: &mut (impl AsyncWrite + Unpin)) -> io::Result<()> {
        if self
            .handshake
            .as_ref()
            .is_some_and(|init| init.protocol.is_none())
        {
            self.handshake = None;
        }
        // Even a failed write may have reached the host. Never replay a tool call.
        for id in self.pending.drain() {
            reply_error(
                output,
                id,
                -32002,
                "Velune 宿主连接中断，操作结果未知。请先核对执行状态，勿重复提交。",
            )
            .await?;
        }
        Ok(())
    }

    async fn resume(
        &self,
        path: &Path,
        id: &RequestId,
        output: &mut (impl AsyncWrite + Unpin),
    ) -> io::Result<Option<Host>> {
        let attempt = reconnect(path, self.handshake.as_ref());
        match timeout(Duration::from_secs(5), attempt)
            .await
            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
        {
            Ok(host) => {
                if self.handshake.as_ref().is_some_and(|init| init.tools) {
                    send(
                        output,
                        r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#,
                    )
                    .await?;
                }
                Ok(Some(host))
            }
            Err(error) => {
                reply_error(
                    output,
                    id.clone(),
                    -32001,
                    &format!("Velune 宿主暂不可用，本次请求未发送。请确认宿主运行后重试。{error}"),
                )
                .await?;
                Ok(None)
            }
        }
    }
}

pub(super) async fn run(path: &Path, stream: UnixStream) -> io::Result<()> {
    let (input, mut output) = rmcp::transport::io::stdio();
    let mut client = BufReader::new(input).lines();
    let mut host = Some(Host::new(stream));
    let mut session = Session::default();
    loop {
        let line = if let Some(socket) = &mut host {
            tokio::select! {
                // Observe a queued EOF before sending a new request to a dead socket.
                biased;
                response = socket.0.next_line() => {
                    if let Ok(Some(line)) = response && let Ok(reply) = session.response(line) {
                        send(&mut output, &reply).await?;
                    } else {
                        host = None;
                        session.disconnected(&mut output).await?;
                    }
                    continue;
                }
                line = client.next_line() => line?,
            }
        } else {
            client.next_line().await?
        };
        let Some(line) = line else { return Ok(()) };
        if let Ok(Header {
            id: Some(id),
            method: Some(method),
        }) = serde_json::from_str(&line)
        {
            if host.is_none() {
                host = session.resume(path, &id, &mut output).await?;
                if host.is_none() {
                    continue;
                }
            }
            session.record(&line, id, &method);
        }
        // Do not reopen the socket for stale cancellations or client responses.
        if let Some(socket) = &mut host
            && socket.send(&line).await.is_err()
        {
            host = None;
            session.disconnected(&mut output).await?;
        }
    }
}
