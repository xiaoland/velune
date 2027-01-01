use super::*;

#[cfg(unix)]
#[tokio::test]
async fn collaboration_mcp_is_prepared_by_default_for_local_cage() {
    use velune_agent_runtime::execution::LocalCageTarget;

    let root = TempRoot::new("local-cage-mcp");
    let target = ExecutionTarget::ClaudeCageLocal(LocalCageTarget {
        binary: root.executable(
            "cage",
            r#"#!/bin/sh
set -eu
[ "$1" = run ] && [ "$2" = --workdir ] && [ "$3" = / ] || exit 64
shift 3
exec "$@"
"#,
        ),
    });
    assert_collaboration_mcp(&root, &target).await;
}

#[cfg(unix)]
#[tokio::test]
async fn collaboration_mcp_is_prepared_by_default_for_cloudflare() {
    let root = TempRoot::new("cloudflare-mcp");
    let worker = velune_test_support::cloudflare::Worker::bridge();
    assert_collaboration_mcp(&root, &cloudflare_target(&worker)).await;
    worker.finish();
}

#[cfg(unix)]
#[test]
fn collaboration_mcp_skips_legacy_cloudflare_without_failing_preparation() {
    use std::time::Duration;
    use velune_agent_runtime::{mcp::Prepared, probe::ProbeBudget};

    let root = TempRoot::new("legacy-cloudflare-mcp");
    let worker = velune_test_support::cloudflare::Worker::legacy(None);
    let target = cloudflare_target(&worker);
    let report = target.probe_environment(None, &ProbeBudget::new(Duration::from_secs(5)));
    assert_eq!(
        report.connection,
        velune_agent_runtime::execution::RuntimeHealthCheck::Available
    );
    let mut app = open(&root);
    let servers = app.runtime.collaboration_servers(&target);
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].name, "velune");
    assert!(
        Prepared::new(&servers, &target, None)
            .unwrap()
            .servers
            .is_empty()
    );
    worker.finish();
}

#[cfg(unix)]
fn collaboration_rpc(
    endpoint: &str,
) -> impl Fn(i32, &str, serde_json::Value) -> reqwest::RequestBuilder + '_ {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap();
    move |id, method, params| {
        client
            .post(endpoint)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .body(
                serde_json::json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
                    .to_string(),
            )
    }
}

#[cfg(unix)]
#[tokio::test]
async fn collaboration_keeps_serving_when_journal_is_unavailable() {
    let root = TempRoot::new("mcp-no-log");
    let mut app = open(&root);
    let path = root.join("app/mcp-logs");
    std::fs::write(&path, "occupied").unwrap();
    let servers = app.runtime.collaboration_servers(&ExecutionTarget::Local);
    let server = &servers[0];
    let rpc = collaboration_rpc(&server.endpoint);
    for (method, params) in [
        ("tools/list", serde_json::json!({})),
        (
            "tools/call",
            serde_json::json!({"name":"velune_send_feedback","arguments":{"category":"bug","message":"test"}}),
        ),
    ] {
        let response = rpc(1, method, params)
            .bearer_auth(&server.token)
            .send()
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        if method == "tools/list" {
            assert!(body["result"]["tools"].is_array(), "{body}");
        } else {
            assert_eq!(
                body["result"]["structuredContent"]["error"]["code"], "unavailable",
                "{body}"
            );
        }
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "occupied");
    std::fs::remove_file(&path).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(2050)).await;
    for params in [
        serde_json::json!({"name":"velune_find","arguments":{"kind":"invalid"}}),
        serde_json::json!({"name":"velune_send_feedback","arguments":{"category":"bug","message":"new"}}),
    ] {
        let response = rpc(2, "tools/call", params.clone())
            .bearer_auth(&server.token)
            .send()
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        if params["name"] == "velune_send_feedback" {
            assert_eq!(
                body["result"]["structuredContent"]["result"]["recorded"],
                true
            );
        }
    }
    let rows = velune_test_support::jsonl_records(&path);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["error"]["stage"], "schema_validation");
    assert_eq!(rows[1]["feedback"]["message"], "new");
}

#[cfg(unix)]
async fn assert_collaboration_mcp(root: &TempRoot, target: &ExecutionTarget) {
    use velune_agent_runtime::mcp::Prepared;

    let mut app = open(root);
    let servers = app.runtime.collaboration_servers(target);
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].name, "velune");
    let prepared = Prepared::new(&servers, target, None).unwrap();
    assert_eq!(prepared.servers.len(), 1);
    let server = &prepared.servers[0];
    assert_ne!(server.endpoint, servers[0].endpoint);

    let rpc = collaboration_rpc(&server.endpoint);
    let initialize = serde_json::json!({
        "protocolVersion":"2025-11-25",
        "capabilities":{},
        "clientInfo":{"name":"loopback-tunnel-test","version":"1"}
    });
    let rejected = rpc(1, "initialize", initialize.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), reqwest::StatusCode::UNAUTHORIZED);
    let feedback = serde_json::json!({"name":"velune_send_feedback","arguments":{"category":"bug","message":"local-only"}});
    assert_eq!(
        rpc(3, "tools/call", feedback.clone())
            .bearer_auth("wrong")
            .send()
            .await
            .unwrap()
            .status(),
        reqwest::StatusCode::UNAUTHORIZED
    );
    assert!(velune_test_support::jsonl_records(&root.join("app/mcp-logs")).is_empty());
    let mut results = Vec::new();
    for (id, method, params) in [
        (1, "initialize", initialize),
        (2, "tools/list", serde_json::json!({})),
    ] {
        let response = rpc(id, method, params)
            .bearer_auth(&server.token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(body["id"], id);
        results.push(body);
    }
    assert_eq!(results[0]["result"]["serverInfo"]["name"], "velune");
    let tools = results[1]["result"]["tools"].as_array().unwrap();
    for name in [
        "velune_find",
        "velune_submit",
        "velune_track",
        "velune_read",
        "xurl_instructions",
        "velune_send_feedback",
    ] {
        assert!(tools.iter().any(|tool| tool["name"] == name), "{name}");
    }
    assert!(
        tools
            .iter()
            .all(|t| t["inputSchema"]["properties"]["intent"]["maxLength"] == 512)
    );
    // Attach telemetry after the HTTP listener and handler factory already exist.
    for label in ["first", "second"] {
        let home = root.dir(label);
        let owner = velune_telemetry::ClientTelemetry::open_service(
            &home,
            velune_telemetry::TelemetryIdentity::new("test", "fixture").unwrap(),
            None,
        )
        .unwrap();
        app.runtime.set_telemetry(owner.clone());
        let response = rpc(4, "tools/call", feedback.clone())
            .bearer_auth(&server.token)
            .send()
            .await
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
        assert_eq!(
            body["result"]["structuredContent"]["result"]["recorded"], true,
            "{body}"
        );
        owner.shutdown().unwrap();
        let logs = velune_test_support::jsonl_records(&home.join("logs"));
        assert_eq!(
            logs.iter()
                .filter(|r| r["fields"]["velune.mcp.feedback.category"] == "bug")
                .count(),
            1
        );
    }
    assert_eq!(
        velune_test_support::jsonl_records(&root.join("app/mcp-logs")).len(),
        2
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod cage;
