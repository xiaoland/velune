use super::*;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn mcp_listeners_share_journal_and_export_only_dimensions() {
    use serde_json::{Value, json};
    use velune_telemetry::{ClientTelemetry, TelemetryIdentity, test_receiver::Server};
    use velune_test_support::jsonl_records;
    let fixture = mcp_codex_fixture("mcp-log");
    let home = fixture.0.join("app");
    let receiver = Server::open(false);
    let owner = ClientTelemetry::open_service(
        &home,
        TelemetryIdentity::new("test", "fixture").unwrap(),
        Some(receiver.profile()),
    )
    .unwrap();
    let app = ApplicationService::open_with_telemetry(
        Options {
            home_directory: home.clone(),
            resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../agent-runtime/resources"),
        },
        owner.clone(),
    )
    .unwrap();
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let caller_id = created_codex(&app, &fixture, "synthetic", None);
    let native_id = caller_id.split_once(':').unwrap().1;
    let ingress: Value =
        serde_json::from_slice(&fs::read(fixture.0.join(format!("mcp-{native_id}"))).unwrap())
            .unwrap();
    let endpoint = ingress["url"].as_str().unwrap();
    let ticket = ingress["token"].as_str().unwrap();
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let request = |name: &str, arguments: Value| {
        http.post(endpoint).header("Content-Type","application/json")
            .header("Accept","application/json, text/event-stream")
            .header("MCP-Protocol-Version","2025-11-25")
            .body(json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}).to_string())
    };
    let tool = |name: &str, args: Value| {
        let req = request(name, args).bearer_auth(ticket);
        async move {
            let body = req
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()["result"]["structuredContent"].clone()
        }
    };
    let feedback = json!({"message":"FEEDBACK-CANARY","category":"bug","intent":"INTENT-CANARY"});
    assert_eq!(
        request("velune_send_feedback", feedback.clone())
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let xurl = tool("xurl_instructions", json!({"intent":"INTENT-CANARY"})).await;
    assert!(
        xurl["instructions"].is_string() && xurl.get("result").is_none(),
        "{xurl}"
    );
    assert!(
        tool(
            "velune_find",
            json!({"kind":"devices","intent":"INTENT-CANARY"})
        )
        .await["result"]["items"]
            .is_array()
    );
    assert_eq!(
        tool("velune_find", json!({"kind":"BAD-CANARY"})).await["error"]["code"],
        "invalid_argument"
    );
    assert!(tool("velune_read", json!({"ref":"bad"})).await["error"]["code"].is_string());
    assert_eq!(
        tool("velune_send_feedback", feedback.clone()).await["result"]["recorded"],
        true
    );

    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut stream =
        tokio::io::BufReader::new(tokio::net::UnixStream::connect(socket).await.unwrap());
    for msg in [
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"velune_send_feedback","arguments":feedback}}),
    ] {
        stream
            .write_all(format!("{msg}\n").as_bytes())
            .await
            .unwrap();
        if msg.get("id").is_some() {
            let mut reply = String::new();
            tokio::time::timeout(Duration::from_secs(5), stream.read_line(&mut reply))
                .await
                .unwrap()
                .unwrap();
            if msg["id"] == 1 {
                assert_eq!(
                    serde_json::from_str::<Value>(&reply).unwrap()["result"]["structuredContent"]["result"]
                        ["recorded"],
                    true
                );
            }
        }
    }
    drop(stream);
    app.close(true).unwrap();
    tokio::task::spawn_blocking(move || owner.shutdown())
        .await
        .unwrap()
        .unwrap();
    let rows = jsonl_records(&home.join("mcp-logs"));
    assert_eq!(rows.len(), 6);
    assert_eq!(rows[0]["intent"], "INTENT-CANARY");
    assert_eq!(rows[2]["error"]["stage"], "schema_validation");
    assert_eq!(rows[3]["error"]["stage"], "execution");
    assert_eq!(rows[4]["entrypoint"], "collaboration");
    assert_eq!(rows[5]["entrypoint"], "local_ipc");
    let [traces, logs, metrics] = receiver.signals();
    for signal in [&traces, &logs, &metrics] {
        assert!(signal.contains("collaboration") && signal.contains("local_ipc"));
        assert!(!signal.contains("CANARY") && !signal.contains(ticket));
    }
    assert!(logs.contains("velune.mcp.feedback") && metrics.contains("velune.mcp.intent"));
    assert_eq!(
        receiver
            .operations()
            .iter()
            .filter(|op| *op == "mcp.tool.call")
            .count(),
        6
    );
    let local = json!(jsonl_records(&home.join("logs"))).to_string();
    assert!(local.contains("local_ipc") && local.contains("collaboration"));
    assert!(!local.contains("CANARY") && !local.contains(ticket));
}

#[test]
fn unknown_delivery_keeps_error_type_on_native_turn() {
    use velune_telemetry::{ClientTelemetry, TelemetryIdentity, test_receiver::Server};
    let fixture = Fixture::codex_control("send-disconnect");
    let home = fixture.0.join("app");
    let receiver = Server::open(false);
    let telemetry = ClientTelemetry::open_service(
        &home,
        TelemetryIdentity::new("test", "fixture").unwrap(),
        Some(receiver.profile()),
    )
    .unwrap();
    let app = ApplicationService::open_with_telemetry(
        Options {
            home_directory: home,
            resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../agent-runtime/resources"),
        },
        telemetry.clone(),
    )
    .unwrap();
    let id = running_codex(&app, &fixture, "synthetic");
    let result = request_later(&app, "control-view", next_codex_send(&id));
    fixture.wait("send-entered");
    let error = result
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(error.class(), FailureClass::OutcomeUnknown);
    assert!(telemetry.flush());
    let outcomes = receiver.operation_outcomes("execution.turn");
    let unknown: Vec<_> = outcomes
        .iter()
        .filter(|(outcome, _)| outcome == "unknown")
        .cloned()
        .collect();
    assert_eq!(
        unknown,
        [("unknown".into(), Some("outcome_unknown".into()))],
        "{outcomes:?}"
    );
    app.close(true).unwrap();
}
