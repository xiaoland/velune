use super::*;
use crate::{
    client,
    execution::{DetachedSessionHandle, DetachedSessionState, ExecutionTarget, StreamStderr},
    native::{rpc::RpcClient, spawn_claude_rpc},
};
use serde_json::Value;
use std::{net::TcpListener, path::Path, thread, time::Instant};
use tokio_websockets::ServerBuilder;
use velune_process::command;

const TOKEN: &str = "synthetic-stream-token";
type TestSocket = WebSocketStream<TcpStream>;

fn server(
    test: impl FnOnce(TcpListener) + Send + 'static,
) -> (ExecutionTarget, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = CloudflareSandboxTarget::new(
        format!("http://{}", listener.local_addr().unwrap()),
        "sandbox".into(),
    )
    .with_auth_token(Some(TOKEN.into()));
    (
        ExecutionTarget::CloudflareSandbox(target),
        thread::spawn(move || test(listener)),
    )
}

fn websocket(listener: &TcpListener, test: impl AsyncFnOnce(TestSocket)) {
    let stream = listener.accept().unwrap().0;
    stream.set_nonblocking(true).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        timeout(Duration::from_secs(8), async {
            let stream = TcpStream::from_std(stream).unwrap();
            let (request, socket) = ServerBuilder::new()
                .limits(Limits::default().max_payload_len(Some(FRAME_LIMIT)))
                .accept(stream)
                .await
                .unwrap();
            assert_eq!(request.method(), "GET");
            assert_eq!(request.uri().path(), "/v1/sandboxes/sandbox/stream");
            assert_eq!(request.headers()[AUTHORIZATION], format!("Bearer {TOKEN}"));
            test(socket).await;
        })
        .await
        .expect("loopback WebSocket fixture timed out");
    });
}

async fn recv(socket: &mut TestSocket) -> Value {
    let message = socket.next().await.unwrap().unwrap();
    serde_json::from_str(message.as_text().unwrap()).unwrap()
}

async fn send(socket: &mut TestSocket, value: Value) {
    socket.send(Message::text(value.to_string())).await.unwrap();
}

async fn stdout(socket: &mut TestSocket, record: Value) {
    send(
        socket,
        json!({"type": "stdout", "data": STANDARD.encode(format!("{record}\n"))}),
    )
    .await;
}

fn cloud(target: &ExecutionTarget) -> &CloudflareSandboxTarget {
    let ExecutionTarget::CloudflareSandbox(target) = target else {
        unreachable!()
    };
    target
}

#[test]
fn direct_stdio_chunks_binary_data_caps_stderr_and_delivers_eof() {
    let bytes: Vec<_> = (0..CHUNK_LIMIT * 2 + 7).map(|index| index as u8).collect();
    let expected = bytes.clone();
    let (target, worker) = server(move |listener| {
        websocket(&listener, async |mut socket| {
            assert_eq!(
                recv(&mut socket).await,
                json!({
                    "op": "spawn", "argv": ["/tool", "arg ' quoted"], "cwd": "/workspace/demo",
                    "environment": {"HOME": "/home/guest", "ADD": "line\nvalue", "REMOVE": null, "TZ": "UTC"}
                })
            );
            socket.send(Message::ping("heartbeat")).await.unwrap();
            assert!(socket.next().await.unwrap().unwrap().is_pong());
            send(&mut socket, json!({"type": "ready", "pid": 42})).await;
            let mut delivered = Vec::new();
            for length in [CHUNK_LIMIT, CHUNK_LIMIT, 7] {
                let frame = recv(&mut socket).await;
                assert_eq!(frame["type"], "stdin");
                let chunk = decode_chunk(frame["data"].as_str().unwrap()).unwrap();
                assert_eq!(chunk.len(), length);
                delivered.extend_from_slice(&chunk);
                send(
                    &mut socket,
                    json!({"type": "stdout", "data": frame["data"]}),
                )
                .await;
            }
            assert_eq!(delivered, expected);
            for _ in 0..17 {
                send(
                    &mut socket,
                    json!({"type": "stderr", "data": STANDARD.encode(vec![b'e'; CHUNK_LIMIT])}),
                )
                .await;
            }
            assert_eq!(recv(&mut socket).await, json!({"type": "stdin_eof"}));
            send(&mut socket, json!({"type": "exit", "exit_code": 7})).await;
            assert!(socket.next().await.unwrap().unwrap().is_close());
            socket.close().await.unwrap();
        });
    });
    let mut cmd = command("/tool");
    cmd.arg("arg ' quoted")
        .current_dir("/workspace/demo")
        .env("ADD", "line\nvalue")
        .env_remove("REMOVE");
    let mut stream = target
        .prepare_interactive(
            cmd,
            Some(Path::new("/home/guest")),
            &crate::execution::RuntimeEnvironmentSettings {
                timezone: Some("UTC".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .spawn(Duration::from_secs(8))
        .unwrap();
    stream
        .input
        .write(bytes.clone(), Instant::now() + Duration::from_secs(5))
        .unwrap();
    drop(stream.input);
    let mut output = Vec::new();
    stream.stdout.read_to_end(&mut output).unwrap();
    assert_eq!(output, bytes);
    let StreamStderr::Captured(stderr) = stream.stderr else {
        panic!("expected remote stderr");
    };
    assert_eq!(
        stderr.lock().unwrap().len(),
        crate::native::rpc::MAX_STDERR_BYTES + 1
    );
    assert_eq!(
        stream.child.try_wait().unwrap().as_deref(),
        Some("exit status: 7")
    );
    worker.join().unwrap();
}

#[test]
fn direct_shutdown_signals_then_closes() {
    let (target, worker) = server(move |listener| {
        websocket(&listener, async |mut socket| {
            assert_eq!(recv(&mut socket).await["op"], "spawn");
            send(&mut socket, json!({"type": "ready", "pid": 42})).await;
            assert_eq!(
                recv(&mut socket).await,
                json!({"type": "signal", "signal": "SIGTERM"})
            );
            assert!(socket.next().await.unwrap().unwrap().is_close());
            socket.close().await.unwrap();
        });
    });
    let mut stream = target
        .prepare_interactive(command("/tool"), None, &Default::default())
        .unwrap()
        .spawn(Duration::from_secs(5))
        .unwrap();
    stream.child.stop();
    worker.join().unwrap();
}

#[test]
fn handshake_cancellation_closes_socket_before_ready() {
    let (started, request_seen) = mpsc::channel();
    let (target, worker) = server(move |listener| {
        websocket(&listener, async |mut socket| {
            assert_eq!(recv(&mut socket).await["op"], "spawn");
            started.send(()).unwrap();
            assert!(!matches!(socket.next().await, Some(Ok(message)) if message.is_text()));
        });
    });
    let budget = ProbeBudget::new(Duration::from_secs(5));
    let cancel = budget.clone();
    let canceller = thread::spawn(move || {
        request_seen.recv_timeout(Duration::from_secs(5)).unwrap();
        cancel.cancel();
    });
    let cmd = command("/tool");
    let settings = Default::default();
    let request = Open::Spawn {
        command: RemoteCommand::new(&cmd, &settings).unwrap(),
        detach: None,
    };
    let error = Connection::open(cloud(&target), request, &budget)
        .err()
        .unwrap();
    assert_eq!(error.code(), "cancelled");
    canceller.join().unwrap();
    worker.join().unwrap();
}

#[test]
fn native_rpc_claude_and_pi_reach_the_same_cloudflare_transport() {
    let (target, worker) = server(move |listener| {
        websocket(&listener, async |mut socket| {
            let spawn = recv(&mut socket).await;
            assert_eq!(spawn["argv"], json!(["/codex", "app-server"]));
            send(&mut socket, json!({"type": "ready", "pid": 42})).await;
            let command = native_request(&mut socket).await;
            assert_eq!(command["method"], "thread/list");
            stdout(
                &mut socket,
                json!({"jsonrpc": "2.0", "id": command["id"], "result": {"source": "codex"}}),
            )
            .await;
            assert_eq!(recv(&mut socket).await["signal"], "SIGTERM");
            socket.close().await.unwrap();
        });
        websocket(&listener, async |mut socket| {
            let spawn = recv(&mut socket).await;
            assert_eq!(
                spawn["argv"],
                json!(["/claude", "--input-format", "stream-json"])
            );
            assert_eq!(
                spawn["environment"]["CLAUDE_CONFIG_DIR"],
                "/home/guest/.claude"
            );
            send(&mut socket, json!({"type": "ready", "pid": 42})).await;
            let command = native_request(&mut socket).await;
            assert_eq!(command["request"]["subtype"], "initialize");
            stdout(&mut socket, json!({"type": "control_response", "response": {
                "request_id": command["request_id"], "subtype": "success", "response": {"source": "claude"}
            }})).await;
            assert_eq!(recv(&mut socket).await["signal"], "SIGTERM");
            socket.close().await.unwrap();
        });
        websocket(&listener, async |mut socket| {
            let spawn = recv(&mut socket).await;
            assert_eq!(
                spawn["argv"],
                json!([
                    "/node",
                    "/pi-rpc.mjs",
                    "--cli",
                    "/pi",
                    "--runtime-type",
                    "pi-1.0"
                ])
            );
            assert_eq!(spawn["cwd"], "/workspace");
            send(&mut socket, json!({"type": "ready", "pid": 42})).await;
            let command = native_request(&mut socket).await;
            assert_eq!(command["type"], "get_state");
            stdout(&mut socket, json!({"type": "response", "id": command["id"], "command": "get_state", "success": true, "data": {"source": "pi"}})).await;
            assert_eq!(recv(&mut socket).await, json!({"type":"stdin_eof"}));
            send(&mut socket, json!({"type": "exit", "exit_code": 0})).await;
            socket.close().await.unwrap();
        });
    });

    let mut cmd = command("/codex");
    cmd.arg("app-server");
    let mut rpc = RpcClient::spawn_at(cmd, &target, None).unwrap();
    assert_eq!(
        rpc.request("thread/list", &json!({})).unwrap()["source"],
        "codex"
    );
    rpc.shutdown();

    let mut cmd = command("/claude");
    cmd.args(["--input-format", "stream-json"]);
    let mut claude = spawn_claude_rpc(
        cmd,
        &target,
        Path::new("/home/guest/.claude"),
        None,
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        claude
            .claude_control(json!({"subtype": "initialize"}))
            .unwrap()["source"],
        "claude"
    );
    claude.shutdown();

    let mut config: client::Config = serde_json::from_value(json!({
        "execution": {"kind": "local"}, "binary": "/pi", "node_binary": "/node",
        "rpc_entry": "/pi-rpc.mjs", "working_dir": "/workspace"
    }))
    .unwrap();
    config.execution = target;
    let mut pi = client::Client::spawn(config).unwrap();
    assert_eq!(
        pi.request(json!({"type": "get_state"})).unwrap()["data"]["source"],
        "pi"
    );
    pi.shutdown().unwrap();
    worker.join().unwrap();
}

async fn native_request(socket: &mut TestSocket) -> Value {
    let frame = recv(socket).await;
    assert_eq!(frame["type"], "stdin");
    serde_json::from_slice(&decode_chunk(frame["data"].as_str().unwrap()).unwrap()).unwrap()
}

fn control(listener: &TcpListener, operation: &str, identity: &Value, response: &Value) {
    use super::super::cloudflare::tests::{read_request, reply};
    let (mut stream, _) = listener.accept().unwrap();
    let request = read_request(&stream);
    assert_eq!(
        request.line,
        format!("POST /v1/sandboxes/sandbox/detached/{operation} HTTP/1.1\r\n")
    );
    assert_eq!(request.authorization.unwrap(), format!("Bearer {TOKEN}"));
    assert_eq!(
        serde_json::from_slice::<Value>(&request.body).unwrap(),
        *identity
    );
    reply(&mut stream, "200 OK", response.to_string().as_bytes());
}

fn status(identity: &Value, state: &str, cursor: u64, head: u64) -> Value {
    let mut status = identity.clone();
    status.as_object_mut().unwrap().extend(
        json!({
            "owned": true, "status": state, "cursor": cursor, "head": head, "exit_code": null,
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    status
}

async fn event(socket: &mut TestSocket, cursor: u64, stream: &str, data: &[u8]) {
    send(
        socket,
        json!({"type": "event", "cursor": cursor, "stream": stream, "data": STANDARD.encode(data)}),
    )
    .await;
}

fn next_line(reader: &mut impl io::BufRead) -> Value {
    let mut line = String::new();
    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
    serde_json::from_str(&line).unwrap()
}

#[test]
fn detached_restart_of_client_uses_fresh_bearer_and_preserves_replay_boundary() {
    let (target, worker) = server(move |listener| {
        let mut identity = Value::Null;
        websocket(&listener, async |mut socket| {
            for size in [CHUNK_LIMIT, 1] {
                let prefix = recv(&mut socket).await;
                assert_eq!(prefix["op"], "stdin_prefix");
                assert_eq!(prefix["data"], STANDARD.encode(vec![42; size]));
                send(&mut socket, json!({"type":"prefix_accepted"})).await;
            }
            let spawn = recv(&mut socket).await;
            assert_eq!(spawn["op"], "spawn");
            assert_eq!(spawn["argv"], json!(["/claude"]));
            let mut detached = spawn["detach"].clone();
            assert_eq!(detached["generation"], "generation");
            assert_eq!(detached["session_id"], "session");
            assert!(detached.get("guest_id").is_none());
            detached["guest_id"] = json!("container-guest");
            send(
                &mut socket,
                json!({"type": "ready", "status": status(&detached, "running", 0, 0)}),
            )
            .await;
            event(&mut socket, 1, "stdout", b"{\"type\":\"before\"}\n").await;
            assert!(socket.next().await.unwrap().unwrap().is_close());
            socket.close().await.unwrap();
            identity = detached;
        });
        control(
            &listener,
            "inspect",
            &identity,
            &status(&identity, "running", 4, 4),
        );
        websocket(&listener, async |mut socket| {
            let mut attach = identity.clone();
            attach["op"] = json!("attach");
            attach["cursor"] = json!(1);
            assert_eq!(recv(&mut socket).await, attach);
            send(
                &mut socket,
                json!({"type":"ready", "status":status(&identity, "running", 1, 4)}),
            )
            .await;
            event(&mut socket, 2, "stdin", b"{\"type\":").await;
            event(&mut socket, 3, "stderr", b"container diagnostic").await;
            event(&mut socket, 4, "stdin", b"\"user\"}\n").await;
            send(&mut socket, json!({"type":"replay_complete", "cursor":4})).await;
            assert_eq!(native_request(&mut socket).await, json!({"type":"next"}));
            event(&mut socket, 5, "stdout", b"{\"type\":\"live\"}\n").await;
            control(
                &listener,
                "terminate",
                &identity,
                &status(&identity, "terminated", 5, 5),
            );
            let mut finished = status(&identity, "finished", 5, 5);
            finished["terminal_reason"] = json!("SIGTERM");
            send(&mut socket, json!({"type": "exit", "status": finished})).await;
            socket.close().await.unwrap();
        });
    });

    assert!(target.supports_detached_sessions());
    let mut connection = target
        .launch_detached(
            crate::execution::PreparedCommand {
                command: command("/claude"),
                input_prefix: vec![42; CHUNK_LIMIT + 1],
            },
            None,
            &Default::default(),
            "session",
            "generation",
            None,
        )
        .unwrap();
    assert_eq!(
        next_line(&mut io::BufReader::new(&mut connection.output)),
        json!({"type": "before"})
    );
    let handle: DetachedSessionHandle =
        serde_json::from_slice(&serde_json::to_vec(&connection.handle).unwrap()).unwrap();
    assert!(!handle.target.has_auth_token());
    assert!(target.has_auth_token());
    assert!(handle.matches_target(&target));
    assert!(!handle.matches_target(&ExecutionTarget::CloudflareSandbox(
        CloudflareSandboxTarget::new(cloud(&target).endpoint_url.clone(), "other".into())
    )));
    drop(connection);

    assert_eq!(
        target.inspect_detached(&handle).unwrap().status,
        DetachedSessionState::Running
    );
    let mut connection = target.attach_detached(&handle, 1).unwrap().unwrap();
    assert_eq!(connection.status.cursor, 1);
    assert_eq!(connection.status.head, 4);
    let mut reader = io::BufReader::new(&mut connection.output);
    assert_eq!(
        next_line(&mut reader),
        json!({"type": "velune_detached_input", "frame": {"type": "user"}})
    );
    assert_eq!(
        next_line(&mut reader),
        json!({"type": "velune_detached_replay_complete"})
    );
    assert_eq!(*connection.stderr.lock().unwrap(), b"container diagnostic");
    connection
        .input
        .write(
            b"{\"type\":\"next\"}\n".to_vec(),
            Instant::now() + Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(next_line(&mut reader), json!({"type": "live"}));
    assert_eq!(
        target.terminate_detached(&handle).unwrap().status,
        DetachedSessionState::Terminated
    );
    assert_eq!(
        next_line(&mut reader),
        json!({"type": "velune_detached_exit", "exit_code": null, "terminal_reason": "SIGTERM"})
    );
    assert_eq!(reader.read(&mut [0; 16]).unwrap(), 0);
    worker.join().unwrap();
}

#[test]
fn websocket_rejects_redirects_and_unsafe_urls() {
    let (target, worker) = server(move |listener| {
        use super::super::cloudflare::tests::read_request;
        let (mut stream, _) = listener.accept().unwrap();
        let request = read_request(&stream);
        assert_eq!(request.authorization.unwrap(), format!("Bearer {TOKEN}"));
        write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", listener.local_addr().unwrap()).unwrap();
        listener.set_nonblocking(true).unwrap();
        thread::sleep(Duration::from_millis(80));
        assert!(
            matches!(listener.accept(), Err(error) if error.kind() == io::ErrorKind::WouldBlock)
        );
    });
    let cmd = command("/tool");
    let default = Default::default();
    let spawn = || Open::Spawn {
        command: RemoteCommand::new(&cmd, &default).unwrap(),
        detach: None,
    };
    let budget = ProbeBudget::new(Duration::from_secs(3));
    let unsafe_target = CloudflareSandboxTarget::new("http://example.com".into(), "sandbox".into());
    assert_eq!(
        Connection::open(&unsafe_target, spawn(), &budget)
            .err()
            .unwrap()
            .code(),
        "invalid_target"
    );
    assert!(Connection::open(cloud(&target), spawn(), &budget).is_err());
    worker.join().unwrap();
}
