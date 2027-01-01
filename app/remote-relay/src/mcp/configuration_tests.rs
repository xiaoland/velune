use std::{
    fs, os::unix::fs::PermissionsExt, path::Path, process::Stdio, sync::Arc, time::Duration,
};

use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, ReadResourceRequestParams},
    service::RunningService,
};
use serde_json::{Value, json};
use velune_application::{ApplicationService, Options};
use velune_application_api::{
    ClientViewId, Command, ExecutionContext, Response, config::UsageDisplay,
};
use velune_mcp::{Code, Envelope};

use super::client_tests::{Client, Host, Network};

const KEY: &str = "fixture-provider-key-never-returned";
const TEST: &str = "mcp::configuration_tests::empty_host_configuration_over_stdio_and_relay";

enum Transport<'a> {
    Stdio(&'a RunningService<RoleClient, ()>),
    Relay(&'a Client),
}

impl Transport<'_> {
    async fn request(&self, name: &str, arguments: Value) -> velune_mcp::Result {
        match self {
            Self::Relay(client) => {
                let result = client.tool(name, arguments).await;
                assert!(
                    !serde_json::to_string(&Envelope::from(result.clone()))
                        .unwrap()
                        .contains(KEY)
                );
                result
            }
            Self::Stdio(client) => {
                let result = client
                    .call_tool(
                        CallToolRequestParams::new(name.to_owned())
                            .with_arguments(arguments.as_object().unwrap().clone()),
                    )
                    .await
                    .unwrap();
                let value = serde_json::to_value(result).unwrap();
                assert!(!value.to_string().contains(KEY));
                match serde_json::from_value(value["structuredContent"].clone()).unwrap() {
                    Envelope::Success { result } => Ok(result),
                    Envelope::Failure { error } => Err(error),
                }
            }
        }
    }

    async fn read(&self, reference: &str) -> Value {
        self.request("velune_read", json!({"ref":reference}))
            .await
            .unwrap()
    }
}

#[test]
#[ignore = "requires isolated loopback networking and VELUNE_MCP_CODEX_BINARY / VELUNE_MCP_CLI"]
fn empty_host_configuration_over_stdio_and_relay() {
    if std::env::var_os("VELUNE_MCP_TEST_ROOT").is_some() {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(acceptance());
        return;
    }
    let codex = std::env::var("VELUNE_MCP_CODEX_BINARY").expect("supported Codex CLI");
    let root = tempfile::Builder::new()
        .prefix("velune-mcp-accept-")
        .tempdir_in("/tmp")
        .unwrap();
    let home = root.path().join("home");
    let native = home.join(".codex");
    let bin = native.join("packages/standalone/releases/mcp-fixture/bin");
    fs::create_dir_all(&bin).unwrap();
    let script = bin.join("codex");
    fs::write(
        &script,
        r#"#!/bin/sh
if [ "${1:-}" = "--version" ]; then
    : > "$VELUNE_MCP_TEST_ROOT/probe-started"
    sleep 1
fi
exec "$VELUNE_MCP_CODEX_BINARY" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let status = velune_process::command(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--ignored", "--nocapture"])
        .env("VELUNE_MCP_TEST_ROOT", root.path())
        .env("VELUNE_MCP_CODEX_BINARY", fs::canonicalize(codex).unwrap())
        .env("HOME", home)
        .env("CODEX_HOME", native)
        .env("SHELL", "/bin/false")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("CODEX_API_KEY")
        .status()
        .unwrap();
    assert!(status.success());
}

async fn acceptance() {
    let root = std::path::PathBuf::from(std::env::var_os("VELUNE_MCP_TEST_ROOT").unwrap());
    let cli = std::env::var("VELUNE_MCP_CLI").expect("built velune CLI");
    let native = std::path::PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
    let _ = rustls::crypto::ring::default_provider().install_default();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model_endpoint = listener.local_addr().unwrap();
    let observed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let model_server = tokio::spawn(axum::serve(listener, axum::Router::new().route(
        "/v1/responses",
        axum::routing::post({
            let observed = observed.clone();
            move |headers: axum::http::HeaderMap| {
                let observed = observed.clone();
                async move {
                    assert_eq!(headers["authorization"], format!("Bearer {KEY}"));
                    observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let item = json!({"type":"message","id":"fixture-message","role":"assistant",
                        "status":"completed","content":[{"type":"output_text","text":"First turn completed","annotations":[]}]});
                    let mut response = json!({"id":"resp_first","object":"response","created_at":1,
                        "status":"in_progress","model":"gpt-5.4","output":[]});
                    let mut stream = format!("event: response.created\ndata: {}\n\n", json!({"type":"response.created","response":response}));
                    for kind in ["response.output_item.added", "response.output_item.done"] {
                        stream.push_str(&format!("event: {kind}\ndata: {}\n\n", json!({"type":kind,"output_index":0,"item":item})));
                    }
                    response["status"] = json!("completed");
                    response["output"] = json!([item]);
                    response["usage"] = json!({"input_tokens":1, "output_tokens":1, "total_tokens":2});
                    stream.push_str(&format!("event: response.completed\ndata: {}\n\n", json!({"type":"response.completed","response":response})));
                    ([("content-type", "text/event-stream")], stream)
                }
            }
        }),
    )).into_future());
    fs::write(
        native.join("config.toml"),
        format!(
            r#"
model = "gpt-5.4"
model_provider = "fixture"
[model_providers.fixture]
name = "Acceptance fixture"
base_url = "http://{model_endpoint}/v1"
wire_api = "responses"
experimental_bearer_token = "{KEY}"
"#
        ),
    )
    .unwrap();

    let private = root.join("ipc");
    let socket = private.join("stdio.sock");
    let command = || {
        let mut process = tokio::process::Command::from(velune_process::command(&cli));
        process.arg("mcp").arg("--socket").arg(&socket);
        process
    };
    let absent = command().output().await.unwrap();
    assert!(!absent.status.success() && absent.stdout.is_empty());
    assert!(String::from_utf8_lossy(&absent.stderr).contains("宿主未运行"));

    let app = open(&root, "stdio");
    app.bind_mcp_device("stdio-fixture".into()).unwrap();
    app.start_local_mcp(Some(socket.clone())).unwrap();
    assert_eq!(
        fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let second_app = open(&root, "second-owner");
    assert!(second_app.start_local_mcp(Some(socket.clone())).is_err());
    second_app.close(true).unwrap();
    let connect = || async {
        let mut process = command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let client = ()
            .serve((
                process.stdout.take().unwrap(),
                process.stdin.take().unwrap(),
            ))
            .await
            .unwrap();
        (process, client)
    };
    let (mut process, client) = connect().await;
    let first = journey(&root, &app, &Transport::Stdio(&client), "stdio-fixture").await;
    client.cancel().await.unwrap();
    assert!(process.wait().await.unwrap().success());

    let (mut process, client) = connect().await;
    finish_turn(&Transport::Stdio(&client), &first).await;
    let resource = client
        .read_resource(ReadResourceRequestParams::new(first.provider))
        .await
        .unwrap();
    assert!(
        !serde_json::to_value(resource)
            .unwrap()
            .to_string()
            .contains(KEY)
    );
    client.cancel().await.unwrap();
    assert!(process.wait().await.unwrap().success());
    assert_ledger_redacted(&root.join("stdio"));
    app.close(true).unwrap();

    let network = Network::start().await;
    let (host, device) = network.host(&root).await;
    let (handler, _) = network.handler(&root, &device).await;
    let gateway_id = handler.client.gateway_id();
    let app = open(&root, "relay");
    app.bind_mcp_device(device.clone()).unwrap();
    let backend = Arc::new(Host(app.clone()));
    host.grant_session_control(&gateway_id, backend.clone())
        .unwrap();
    let client = Client::connect(handler, "configuration").await;
    let transport = Transport::Relay(&client);
    let discover = json!({"kind":"harness","source":"codex"});
    let config_ref = format!("velune://devices/{device}/config/usage_display");
    for (tool, request) in [
        ("velune_discover", discover.clone()),
        (
            "velune_configure",
            json!({"action":"validate","ref": config_ref}),
        ),
        ("velune_read", json!({"ref": config_ref})),
    ] {
        assert_eq!(
            transport.request(tool, request).await.unwrap_err().code,
            Code::Unauthorized
        );
    }
    host.grant_device_configuration(&gateway_id, backend.clone())
        .unwrap();
    let status = host.mcp_gateway_authorization(&gateway_id).unwrap();
    assert!(status.session_control && status.device_configuration);
    let first = journey(&root, &app, &transport, &device).await;
    finish_turn(&transport, &first).await;
    host.revoke_device_configuration(&gateway_id).unwrap();
    assert!(
        host.mcp_gateway_authorization(&gateway_id)
            .unwrap()
            .session_control
    );
    assert_eq!(
        transport
            .request("velune_discover", discover)
            .await
            .unwrap_err()
            .code,
        Code::Unauthorized
    );
    assert!(
        transport
            .request("velune_find", json!({"kind":"conversations"}))
            .await
            .is_ok()
    );
    host.grant_device_configuration(&gateway_id, backend)
        .unwrap();
    host.revoke_gateway_access(&gateway_id).unwrap();
    let status = host.mcp_gateway_authorization(&gateway_id).unwrap();
    assert!(!status.session_control && !status.device_configuration && !status.session_share);
    assert_eq!(
        transport
            .request("velune_find", json!({"kind":"conversations"}))
            .await
            .unwrap_err()
            .code,
        Code::Unauthorized
    );
    assert_ledger_redacted(&root.join("relay"));
    app.close(true).unwrap();
    host.close().await.unwrap();
    network.shutdown().await;
    assert!(observed.load(std::sync::atomic::Ordering::Relaxed) >= 2);
    model_server.abort();
}

fn open(root: &Path, name: &str) -> ApplicationService {
    ApplicationService::open(Options {
        home_directory: root.join(name),
        resources_directory: root.to_owned(),
    })
    .unwrap()
}

fn assert_ledger_redacted(home: &Path) {
    let database = fs::read(home.join("mcp-ledger.sqlite3")).unwrap();
    assert!(
        !database
            .windows(KEY.len())
            .any(|part| part == KEY.as_bytes())
    );
}

struct FirstTurn {
    runtime: String,
    provider: String,
    turn: String,
}

async fn journey(
    root: &Path,
    app: &ApplicationService,
    transport: &Transport<'_>,
    device: &str,
) -> FirstTurn {
    let config_ref = format!("velune://devices/{device}/config/usage_display");
    let empty = transport
        .request("velune_find", json!({"kind":"runtimes"}))
        .await
        .unwrap();
    assert_eq!(empty["items"], json!([]));
    let before = transport.read(&config_ref).await;
    app.execute(
        ClientViewId("gui".into()),
        Command::SetUsageDisplay {
            display: UsageDisplay::Remaining,
        },
    )
    .unwrap();
    let rejected = transport
        .request(
            "velune_configure",
            json!({
                "action":"update","ref":config_ref,"if_revision":before["revision"],
                "value":{"kind":"section","value":{"section":"usage_display","value":"used"}}
            }),
        )
        .await
        .unwrap_err();
    let after = transport.read(&config_ref).await;
    assert_eq!(rejected.code, Code::RevisionConflict);
    assert_eq!(
        rejected.details.unwrap(),
        json!({"ref":config_ref,"revision":after["revision"]})
    );
    assert_eq!(after["value"], "remaining");

    let marker = root.join("probe-started");
    if marker.exists() {
        fs::remove_file(&marker).unwrap();
    }
    let scan = transport.request(
        "velune_discover",
        json!({"kind":"harness","source":"codex"}),
    );
    let while_scanning = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !marker.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("real version probe started");
        tokio::time::timeout(Duration::from_millis(650), transport.read(&config_ref))
            .await
            .expect("read progresses while the subprocess is asleep");
    };
    let (found, ()) = tokio::join!(scan, while_scanning);
    let found = found.unwrap();
    assert_eq!(found["status"], "scanned");
    let harness = found["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["supported"] == true)
        .unwrap();
    let saved = transport.request("velune_configure", json!({
        "action":"create_from_candidate","fingerprint":harness["fingerprint"],
        "candidate":{"kind":"harness","candidate_ref":harness["candidate_ref"],"environment":"local"}
    })).await.unwrap();
    let runtime = saved["ref"].as_str().unwrap();
    let preview = transport
        .request(
            "velune_discover",
            json!({"kind":"provider","source":runtime}),
        )
        .await
        .unwrap();
    let candidate = &preview["items"][0];
    assert_eq!(candidate["credential_status"], "present");
    let import = json!({
        "action":"create_from_candidate","fingerprint":candidate["fingerprint"],
        "candidate":{"kind":"provider","candidate_ref":candidate["candidate_ref"],"source":runtime,
            "gateway":"default","model_keys":[candidate["models"][0]["key"]]}
    });
    let provider = transport.request("velune_configure", import).await.unwrap();
    let provider = provider["ref"].as_str().unwrap();
    let prior = transport.read(provider).await;
    assert_eq!(prior["credential_status"], "present");
    let gui = ClientViewId("gui".into());
    let reply = app
        .execute_checked(
            gui.clone(),
            ExecutionContext::default(),
            Command::ReadConfiguration,
        )
        .unwrap();
    let Response::ReadConfiguration(config) = reply.response else {
        panic!("missing configuration")
    };
    let gateway = &config.gateways[0];
    let prior_model = &gateway.providers[0].models[0];
    assert_eq!(prior["models"][0]["record_key"], prior_model.record_key);
    let effective = transport
        .request("velune_read", json!({"ref":runtime,"view":"effective"}))
        .await
        .unwrap();
    assert_eq!(effective["execution_status"], "resolved");
    assert_eq!(effective["first_turn"]["state"], "unverified");
    let validated = transport
        .request(
            "velune_configure",
            json!({"action":"validate","ref":runtime}),
        )
        .await
        .unwrap();
    assert_eq!(
        validated["last_validation"]["result"], "model_catalog_listed",
        "{validated}"
    );
    let submitted = transport
        .request(
            "velune_submit",
            json!({
                "target":{"runtime_ref":runtime,"cwd":root},
                "input":{"text":"Reply with the first turn fixture confirmation."},
                "options":{"model":prior_model.record_key},
                "idempotency_key":"isolated-first-turn"
            }),
        )
        .await
        .unwrap();
    FirstTurn {
        runtime: runtime.into(),
        provider: provider.into(),
        turn: submitted["turn_ref"].as_str().unwrap().into(),
    }
}

async fn finish_turn(transport: &Transport<'_>, first: &FirstTurn) {
    let finished = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let item = transport.read(&first.turn).await;
            if item["state"] != "accepted" {
                break item;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("native first turn finished");
    assert_eq!(finished["state"], "completed", "{finished}");
    let effective = transport
        .request(
            "velune_read",
            json!({"ref":first.runtime,"view":"effective"}),
        )
        .await
        .unwrap();
    assert_eq!(effective["first_turn"]["state"], "completed");
    match transport {
        Transport::Stdio(_) => assert_eq!(effective["first_turn"]["turn_ref"], first.turn),
        Transport::Relay(..) => assert!(effective["first_turn"].get("turn_ref").is_none()),
    }
}

#[tokio::test]
async fn unified_attachment_relay_checks_delivery_and_recovers_the_host_receipt() {
    use super::*;
    use rmcp::{ServerHandler, service::serve_directly};

    let root = tempfile::tempdir().unwrap();
    let network = Network::start().await;
    let (host, device) = network.host(root.path()).await;
    let (mut handler, auth) = network.handler(root.path(), &device).await;
    let app = open(root.path(), "app");
    app.bind_mcp_device(device).unwrap();
    host.grant_session_control(&handler.client.gateway_id(), Arc::new(Host(app.clone())))
        .unwrap();
    let (a, b) = tokio::io::duplex(32 * 1024);
    let server = serve_directly::<RoleServer, _, _, _, _>(handler.clone(), a, Some(().get_info()));
    let client = serve_directly::<RoleClient, _, _, _, _>((), b, Some(handler.get_info().into()));
    use rmcp::ClientHandler as _;
    let context = |binding: &str| {
        let mut context =
            RequestContext::new(rmcp::model::RequestId::Number(1), server.peer().clone());
        let mut parts = axum::http::Request::new(()).into_parts().0;
        let token: Token =
            serde_json::from_value(json!({"active":true,"velune_delegation":binding})).unwrap();
        parts
            .extensions
            .insert(events::Caller::new(&auth, &token, "synthetic-account"));
        context.extensions.insert(parts);
        context
    };
    let owner = context("owner");
    let args = |file_id, download_url| {
        serde_json::from_value::<velune_mcp::ChatGptAttach>(json!({
        "device":"host","file":{"file_id":file_id,"file_name":"chat.txt","download_url":download_url},
    })).unwrap()
    };
    let invalid = handler
        .attach_chatgpt_file(
            args(
                "bad",
                "https://oaiusercontent.com.invalid/private?sig=secret",
            ),
            &owner,
        )
        .await
        .unwrap_err();
    assert_eq!(invalid.code, Code::InvalidArgument);
    assert!(!invalid.message.contains("secret"));

    let rpc = |name: &str, value: Value| {
        CallToolRequestParams::new(name.to_owned())
            .with_arguments(value.as_object().unwrap().clone())
    };
    // Use the real dispatch, receipt lookup and upload. Only HTTPS delivery is simulated.
    handler.fixture_download = Some(|url| {
        assert_eq!(
            url,
            "https://files.oaiusercontent.com/upload?sig=SIGNED-CANARY"
        );
        Ok(b"chat upload bytes".to_vec())
    });
    let upload = json!({
        "device":"host","file":{"file_id":"chat-123","file_name":"chat.txt","download_url":"https://files.oaiusercontent.com/upload?sig=SIGNED-CANARY"},
        "bytes":null,"name":null,"intent":"首次上传"
    });
    let first = handler
        .call_tool(rpc("velune_attach", upload), owner.clone())
        .await
        .unwrap();
    let CallToolResponse::Complete(first) = first else {
        panic!("missing receipt")
    };
    let file = first.structured_content.unwrap()["result"].clone();
    assert_eq!(file["size"], 17);
    handler.fixture_download = Some(|_| panic!("receipt hit must not download again"));
    let generic = handler
        .call_tool(
            rpc(
                "velune_attach",
                json!({"device":"host","name":"bytes.txt","bytes":"Ynl0ZXM=","file":null}),
            ),
            owner.clone(),
        )
        .await
        .unwrap();
    let CallToolResponse::Complete(generic) = generic else {
        panic!("expected attachment receipt")
    };
    assert_eq!(generic.structured_content.unwrap()["result"]["size"], 5);
    let retry = handler
        .call_tool(
            rpc(
                "velune_attach",
                json!({
                    "device":"host","file":{"file_id":"chat-123","download_url":"https://files.oaiusercontent.com/upload?sig=EXPIRED-CANARY"},"intent":"复用回执",
                }),
            ),
            owner.clone(),
        )
        .await
        .unwrap();
    let CallToolResponse::Complete(retry) = retry else {
        panic!("expected original receipt")
    };
    assert_eq!(retry.structured_content.unwrap()["result"], file);

    let uri = file["attachment_ref"].as_str().unwrap();
    let resource = handler
        .read_resource(ReadResourceRequestParams::new(uri), owner.clone())
        .await
        .unwrap();
    let ReadResourceResponse::Complete(resource) = resource else {
        panic!("expected attachment resource")
    };
    let resource = serde_json::to_value(resource).unwrap();
    let body: Value =
        serde_json::from_str(resource["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["result"]["bytes"], "Y2hhdCB1cGxvYWQgYnl0ZXM=");
    assert!(
        handler
            .read_resource(ReadResourceRequestParams::new(uri), context("other"))
            .await
            .is_err()
    );

    handler.recorder.shutdown().unwrap();
    let records = velune_test_support::jsonl_records(&root.path().join("mcp-logs"));
    assert_eq!(records.len(), 3);
    assert!(
        records
            .iter()
            .all(|r| r["tool"] == "velune_attach" && r["outcome"] == "success")
    );
    assert_eq!(records[0]["intent"], "首次上传");
    assert_eq!(records[2]["intent"], "复用回执");
    let text = json!(records).to_string();
    assert!(
        !text.contains("CANARY") && !text.contains("Ynl0ZXM=") && !text.contains("download_url")
    );
    client.cancel().await.unwrap();
    server.waiting().await.unwrap();
    app.close(true).unwrap();
    host.close().await.unwrap();
    network.shutdown().await;
}
