#![cfg(all(unix, feature = "stdio"))]

use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Lines},
    net::UnixListener,
    process::{Child, Command},
    time::timeout,
};
use velune_mcp::local_ipc::Socket;

fn listen(path: &Path) -> (Socket, UnixListener) {
    let (socket, listener) = Socket::bind(path.to_owned()).unwrap();
    (socket, UnixListener::from_std(listener).unwrap())
}

fn velune_command() -> Command {
    Command::from(velune_process::command(env!("CARGO_BIN_EXE_velune")))
}

fn bridge(path: &Path) -> Child {
    velune_command()
        .arg("mcp")
        .arg("--socket")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

async fn send(out: &mut (impl AsyncWrite + Unpin), message: Value) {
    out.write_all(format!("{message}\n").as_bytes())
        .await
        .unwrap();
}

async fn receive(input: &mut Lines<BufReader<impl AsyncRead + Unpin>>) -> Value {
    let line = timeout(Duration::from_secs(5), input.next_line())
        .await
        .expect("missing MCP response")
        .unwrap()
        .expect("stdio closed");
    serde_json::from_str(&line).unwrap()
}

fn request(id: Value, method: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method})
}

fn initialized() -> Value {
    json!({"jsonrpc":"2.0","method":"notifications/initialized"})
}

fn accepted(protocol: &str) -> Value {
    json!({"jsonrpc":"2.0","id":"hello","result":{"protocolVersion":protocol,
           "capabilities":{"tools":{}},"serverInfo":{"name":"test","version":"1"}}})
}

#[tokio::test]
async fn replacement_host_only_receives_handshake_and_new_work() {
    timeout(Duration::from_secs(15), async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ipc/m");
        let (socket, listener) = listen(&path);
        let mut child = bridge(&path);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut host = BufReader::new(listener.accept().await.unwrap().0).lines();
        let init = json!({"jsonrpc":"2.0","id":"hello","method":"initialize","params":{
            "protocolVersion":"2025-11-25","capabilities":{"elicitation":{"form":{}}},
            "clientInfo":{"name":"codex","version":"1"}}});
        send(&mut stdin, init.clone()).await;
        assert_eq!(receive(&mut host).await, init);
        send(host.get_mut().get_mut(), accepted("2025-11-25")).await;
        assert_eq!(
            receive(&mut stdout).await["result"]["capabilities"]["tools"]["listChanged"],
            true
        );
        send(&mut stdin, initialized()).await;
        assert_eq!(receive(&mut host).await, initialized());

        // One processed request, two in flight (different ID types).
        for id in [json!(1), json!("2"), json!(2)] {
            let call = request(id, "tools/call");
            send(&mut stdin, call.clone()).await;
            assert_eq!(receive(&mut host).await, call);
        }
        send(
            host.get_mut().get_mut(),
            json!({"jsonrpc":"2.0","id":1,"result":{}}),
        )
        .await;
        assert_eq!(receive(&mut stdout).await["id"], 1);
        host.get_mut()
            .get_mut()
            .write_all(br#"{"jsonrpc":"2.0","id":2,"result":"#)
            .await
            .unwrap();
        drop((host, listener, socket));
        let first = receive(&mut stdout).await;
        let second = receive(&mut stdout).await;
        let ids = [first["id"].clone(), second["id"].clone()];
        assert!(ids.contains(&json!(2)) && ids.contains(&json!("2")));
        assert_eq!(first["error"]["code"], -32002);
        assert_eq!(second["error"]["code"], -32002);

        send(&mut stdin, request(json!(3), "tools/list")).await;
        let unavailable = receive(&mut stdout).await;
        assert_eq!(unavailable["id"], 3);
        assert_eq!(unavailable["error"]["code"], -32001);

        let (_socket, listener) = listen(&path);
        // A replacement that cannot resume this protocol must never see the action.
        send(&mut stdin, request(json!("write"), "tools/call")).await;
        let mut rejected = BufReader::new(listener.accept().await.unwrap().0).lines();
        assert_eq!(receive(&mut rejected).await, init);
        send(rejected.get_mut().get_mut(), accepted("2024-11-05")).await;
        let incompatible = receive(&mut stdout).await;
        assert_eq!(incompatible["id"], "write");
        assert_eq!(incompatible["error"]["code"], -32001);
        assert!(rejected.next_line().await.unwrap().is_none());

        let call = request(json!(4), "tools/list");
        send(&mut stdin, call.clone()).await;
        let mut host = BufReader::new(listener.accept().await.unwrap().0).lines();
        assert_eq!(receive(&mut host).await, init);
        send(host.get_mut().get_mut(), accepted("2025-11-25")).await;
        assert_eq!(receive(&mut host).await, initialized());
        assert_eq!(receive(&mut host).await, call);
        assert_eq!(
            receive(&mut stdout).await["method"],
            "notifications/tools/list_changed"
        );
        send(
            host.get_mut().get_mut(),
            json!({"jsonrpc":"2.0","id":4,"result":{"tools":[]}}),
        )
        .await;
        assert_eq!(receive(&mut stdout).await["id"], 4);
        drop(stdin);
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn inline_metadata_reconnects_without_synthetic_initialize() {
    timeout(Duration::from_secs(10), async {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ipc/m");
        let (socket, listener) = listen(&path);
        let mut child = bridge(&path);
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut host = BufReader::new(listener.accept().await.unwrap().0).lines();
        send(&mut stdin, request(json!(1), "ping")).await;
        assert_eq!(receive(&mut host).await["id"], 1);
        drop((host, listener, socket));
        assert_eq!(receive(&mut stdout).await["error"]["code"], -32002);
        let (_socket, listener) = listen(&path);
        let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{"_meta":{
            "io.modelcontextprotocol/protocolVersion":"2026-07-28",
            "io.modelcontextprotocol/clientInfo":{"name":"test","version":"1"},
            "io.modelcontextprotocol/clientCapabilities":{}}}});
        send(&mut stdin, call.clone()).await;
        let mut host = BufReader::new(listener.accept().await.unwrap().0).lines();
        assert_eq!(receive(&mut host).await, call);
        send(
            host.get_mut().get_mut(),
            json!({"jsonrpc":"2.0","id":2,"result":{"tools":[]}}),
        )
        .await;
        assert_eq!(receive(&mut stdout).await["id"], 2);
        drop(stdin);
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_new_client_waits_for_the_starting_host_and_delivers_initialize_once() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("mcp/ipc.sock");
    let mut child = velune_command()
        .arg("mcp")
        .arg("--socket")
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    send(
        child.stdin.as_mut().unwrap(),
        request(json!("hello"), "initialize"),
    )
    .await;
    let mut log = BufReader::new(child.stderr.take().unwrap()).lines();
    let msg = timeout(Duration::from_secs(4), log.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(msg.contains("等待"), "{msg}");
    let (_socket, listener) = listen(&path);
    let mut host = BufReader::new(
        timeout(Duration::from_secs(4), listener.accept())
            .await
            .unwrap()
            .unwrap()
            .0,
    )
    .lines();
    assert_eq!(receive(&mut host).await["method"], "initialize");
    send(host.get_mut().get_mut(), accepted("2025-11-25")).await;
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(receive(&mut stdout).await["id"], "hello");
    send(child.stdin.as_mut().unwrap(), initialized()).await;
    assert_eq!(receive(&mut host).await, initialized());
}

#[tokio::test]
async fn readiness_waits_for_a_real_handshake() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("mcp/check.sock");
    let (_socket, listener) = listen(&path);
    for (handshake, ok) in [(false, false), (true, false), (true, true)] {
        let child = velune_command()
            .arg("mcp")
            .arg("--socket")
            .arg(&path)
            .arg("--check")
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut host = BufReader::new(
            timeout(Duration::from_secs(4), listener.accept())
                .await
                .unwrap()
                .unwrap()
                .0,
        )
        .lines();
        let init = receive(&mut host).await;
        let mut reply = if handshake {
            accepted("2025-11-25")
        } else {
            json!({"error":{"code":-32001}})
        };
        reply["id"] = init["id"].clone();
        send(host.get_mut().get_mut(), reply).await;
        if handshake {
            assert_eq!(receive(&mut host).await, initialized());
            let request = receive(&mut host).await;
            assert_eq!(request["method"], "tools/list");
            let tools = if ok {
                json!([{"name":"velune_read"}])
            } else {
                json!([])
            };
            send(
                host.get_mut().get_mut(),
                json!({"jsonrpc":"2.0","id":request["id"],"result":{"tools":tools}}),
            )
            .await;
        }
        let output = timeout(Duration::from_secs(4), child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(output.status.success(), ok);
        if ok {
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["entry"], "stdio");
            assert_eq!(report["server_version"], "1");
            assert_eq!(report["protocol_version"], "2025-11-25");
            assert_eq!(report["tools"], json!(["velune_read"]));
        } else {
            assert!(output.stdout.is_empty());
        }
    }
}
