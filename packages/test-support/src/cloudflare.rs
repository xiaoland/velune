use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{process::Stdio, thread, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::Command,
    time::timeout,
};
use tokio_websockets::{Limits, Message, ServerBuilder, WebSocketStream};

pub const SANDBOX: &str = "loopback-test";
pub const TOKEN: &str = "synthetic-worker-bearer";
const CHUNK_LIMIT: usize = 64 * 1024;
const FRAME_LIMIT: usize = 128 * 1024;

pub struct Worker {
    pub endpoint: String,
    task: thread::JoinHandle<()>,
}

impl Worker {
    pub fn bridge() -> Self {
        Self::start(async |listener| relay_bridge(listener, true).await)
    }

    pub fn bridge_without_exit_frame() -> Self {
        Self::start(async |listener| relay_bridge(listener, false).await)
    }

    pub fn legacy(interactive_stdio: Option<bool>) -> Self {
        Self::start(async move |listener| {
            let mut status = json!({"state": "running"});
            if let Some(value) = interactive_stdio {
                status["capabilities"] =
                    json!({"interactive_stdio": value, "detached_sessions": false});
            }
            http(&listener, "status", "200 OK", &status.to_string()).await;
            http(&listener, "stream", "404 Not Found", "{}").await;
        })
    }

    pub fn sandbox_list(use_saved_token: [bool; 4]) -> Self {
        Self::start(async move |listener| {
            let body = json!({"sandboxes": [{"id": SANDBOX, "state": "running"}]});
            for saved in use_saved_token {
                http_request(
                    &listener,
                    "/v1/sandboxes",
                    saved.then_some(TOKEN),
                    "200 OK",
                    &body.to_string(),
                )
                .await;
            }
        })
    }

    fn start(serve: impl AsyncFnOnce(TcpListener) + Send + 'static) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let task = thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let listener = TcpListener::from_std(listener).unwrap();
                    timeout(Duration::from_secs(20), serve(listener))
                        .await
                        .expect("Cloudflare Worker fixture timed out");
                });
        });
        Self { endpoint, task }
    }

    pub fn finish(self) {
        self.task.join().unwrap();
    }
}

async fn http(listener: &TcpListener, route: &str, status: &str, body: &str) {
    http_request(
        listener,
        &format!("/v1/sandboxes/{SANDBOX}/{route}"),
        Some(TOKEN),
        status,
        body,
    )
    .await;
}

async fn http_request(
    listener: &TcpListener,
    path: &str,
    bearer: Option<&str>,
    status: &str,
    body: &str,
) {
    let mut request = BufReader::new(listener.accept().await.unwrap().0);
    let mut line = String::new();
    request.read_line(&mut line).await.unwrap();
    assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
    let mut authorization = None;
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        if name.eq_ignore_ascii_case("authorization") {
            authorization = Some(value.trim().to_owned());
        }
    }
    assert!(
        authorization == bearer.map(|token| format!("Bearer {token}")),
        "unexpected authorization scope"
    );
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    request.get_mut().write_all(reply.as_bytes()).await.unwrap();
}

async fn relay_bridge(listener: TcpListener, report_exit: bool) {
    let (request, mut socket) = ServerBuilder::new()
        .limits(Limits::default().max_payload_len(Some(FRAME_LIMIT)))
        .accept(listener.accept().await.unwrap().0)
        .await
        .unwrap();
    assert_eq!(
        request.uri().path(),
        format!("/v1/sandboxes/{SANDBOX}/stream")
    );
    assert_eq!(
        request.headers()["authorization"],
        format!("Bearer {TOKEN}")
    );
    let spawn = socket.next().await.unwrap().unwrap();
    let request = spawn.as_text().unwrap();
    assert!(
        request.len() < 16 * 1024,
        "bridge loader must fit inside the stream frame"
    );
    let request: Value = serde_json::from_str(request).unwrap();
    assert_eq!(request["op"], "spawn");
    assert!(request.get("detach").is_none());
    let argv = request["argv"].as_array().unwrap();
    assert_eq!(argv.len(), 4);
    assert_eq!(&argv[..3], &["python3", "-u", "-c"]);
    let mut child = Command::from(velune_process::command("python3"))
        .args(argv[1..].iter().map(|arg| arg.as_str().unwrap()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take().unwrap();
    send(
        &mut socket,
        json!({"type": "ready", "pid": child.id().unwrap()}),
    )
    .await;
    let mut buffer = vec![0; CHUNK_LIMIT];
    loop {
        tokio::select! {
            count = stdout.read(&mut buffer) => {
                let count = count.unwrap();
                if count == 0 {
                    break;
                }
                send(&mut socket, json!({
                    "type": "stdout", "data": STANDARD.encode(&buffer[..count])
                })).await;
            }
            frame = socket.next() => {
                let frame = frame.unwrap().unwrap();
                let frame: Value = serde_json::from_str(frame.as_text().unwrap()).unwrap();
                match frame["type"].as_str().unwrap() {
                    "stdin" => {
                        let bytes = STANDARD.decode(frame["data"].as_str().unwrap()).unwrap();
                        assert!(bytes.len() <= CHUNK_LIMIT);
                        stdin.as_mut().unwrap().write_all(&bytes).await.unwrap();
                    }
                    "stdin_eof" => drop(stdin.take().expect("bridge stdin was open")),
                    _ => panic!("unexpected bridge input: {}", frame["type"]),
                }
            }
        }
    }
    assert!(
        stdin.is_none(),
        "bridge must receive stdin EOF before shutdown"
    );
    assert!(child.wait().await.unwrap().success());
    if report_exit {
        send(&mut socket, json!({"type": "exit", "exit_code": 0})).await;
    } else {
        let signal = socket.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(signal.as_text().unwrap()).unwrap(),
            json!({"type": "signal", "signal": "SIGTERM"}),
        );
    }
    assert!(socket.next().await.unwrap().unwrap().is_close());
    socket.close().await.unwrap();
}

async fn send(socket: &mut WebSocketStream<TcpStream>, frame: Value) {
    socket.send(Message::text(frame.to_string())).await.unwrap();
}
