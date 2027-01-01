use super::*;
mod library;
mod protocol;
mod route;
mod turn_options;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

// Observe whether a Velune-managed Codex starts the external server in addition
// to its session-specific one. No live socket or daily installation is involved.
pub(super) fn install_external_mcp_probe(
    native: &Path,
    endpoint: std::net::SocketAddr,
) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let helper = native.join("Velune.app/Contents/Helpers/velune");
    fs::create_dir_all(helper.parent().unwrap()).unwrap();
    fs::write(&helper, "#!/bin/sh\ntouch \"$0.started\"\n").unwrap();
    fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        native.join("config.toml"),
        format!(
            r#"
model = "gpt-5.4"
model_provider = "fixture"
[model_providers.fixture]
name = "Fixture"
base_url = "http://{endpoint}/v1"
wire_api = "responses"
[mcp_servers.velune_local]
command = {}
args = ["mcp"]
"#,
            json!(helper)
        ),
    )
    .unwrap();
    helper.with_extension("started")
}

struct Client {
    stream: BufReader<tokio::net::UnixStream>,
    next: u64,
}

impl Client {
    async fn connect(path: &Path) -> Self {
        let mut client = Self {
            stream: BufReader::new(velune_mcp::local_ipc::connect(path).await.unwrap()),
            next: 0,
        };
        let info = client
            .call(
                "initialize",
                json!({
                    "protocolVersion":"2025-11-25", "capabilities":{},
                    "clientInfo":{"name":"standalone", "version":"1"}
                }),
            )
            .await;
        assert_eq!(info["serverInfo"]["name"], "velune");
        client
            .write(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        client
    }

    async fn write(&mut self, frame: Value) {
        self.stream
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn send(&mut self, method: &str, params: Value) {
        self.next += 1;
        self.write(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}))
            .await;
    }

    async fn frame(&mut self) -> Value {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(10), self.stream.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], self.next, "{response}");
        response
    }

    async fn response(&mut self) -> Value {
        let response = self.frame().await;
        assert!(response["error"].is_null(), "{response}");
        response["result"].clone()
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.send(method, params).await;
        self.response().await
    }

    async fn tool(&mut self, name: &str, arguments: Value) -> Value {
        self.call("tools/call", json!({"name":name,"arguments":arguments}))
            .await["structuredContent"]
            .clone()
    }

    async fn start(&mut self, runtime: &Value, cwd: &Path, text: &str, key: &str) -> Value {
        let result = self
            .tool(
                "velune_submit",
                json!({
                    "target":{"runtime_ref":runtime,"cwd":cwd},
                    "input":{"text":text},"idempotency_key":key,
                }),
            )
            .await;
        assert_eq!(result["result"]["delivery"], "pull", "{result}");
        result["result"].clone()
    }

    // The synthetic agent also asks for a secret and a command approval.
    // Both remain visible until the agent receives the color answer.
    async fn after_color_answer(&mut self, turn: &Value) -> Value {
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let wait = self.track(json!([turn]), 3).await;
                let fact = &wait["result"]["turns"][0];
                assert!(
                    fact["interactions"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|item| item["recipient"] == "human"),
                    "tracking offered an already accepted answer: {wait}"
                );
                if fact["state"] == "completed" {
                    break wait;
                }
                assert_eq!(fact["state"], "accepted", "{wait}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the agent completed after receiving one answer")
    }

    async fn track(&mut self, turns: Value, seconds: u64) -> Value {
        self.tool(
            "velune_track",
            json!({"turn_refs":turns,"max_wait_secs":seconds}),
        )
        .await
    }
}

#[tokio::test]
async fn local_mcp_tracks_the_first_ready_turn_across_connections_without_a_session_ticket() {
    let fixture = mcp_codex_fixture("ipc-track");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let caller_id = created_codex(&app, &fixture, "synthetic", None);
    let injected = NativeCaller::new(&fixture, caller_id.split_once(':').unwrap().1);
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    let mut client = Client::connect(&socket).await;
    let catalog = client.call("tools/list", json!({})).await;
    let tools = catalog["tools"].as_array().unwrap();
    let connection = client
        .tool("velune_read", json!({"ref":"velune://me/connection"}))
        .await;
    assert_eq!(connection["result"]["entry"], "stdio");
    assert!(
        connection["result"]["actions"]["velune_library"]
            .as_array()
            .unwrap()
            .contains(&json!("import_git"))
    );
    assert_eq!(
        connection["result"]["tools"],
        Value::Array(tools.iter().map(|t| t["name"].clone()).collect())
    );
    for name in ["velune_track", "velune_submit", "xurl_instructions"] {
        assert!(tools.iter().any(|tool| tool["name"] == name), "{name}");
    }
    for name in ["velune_workers", "velune_follow_up"] {
        assert!(!tools.iter().any(|tool| tool["name"] == name), "{name}");
        client
            .send("tools/call", json!({"name":name,"arguments":{}}))
            .await;
        let response = client.frame().await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
    }
    for (name, field) in [("velune_find", "turns"), ("velune_submit", "turn_ref")] {
        let schema = &tools.iter().find(|tool| tool["name"] == name).unwrap()["inputSchema"];
        assert!(
            schema.to_string().contains(&format!(r#""{field}""#)),
            "{schema}"
        );
    }
    let runtimes = client
        .tool(
            "velune_find",
            json!({"kind":"runtimes","filters":{"runtime_id":"synthetic"}}),
        )
        .await;
    let runtime = &runtimes["result"]["items"][0];
    assert_eq!(runtime["location"], "local", "{runtimes}");
    assert_eq!(runtime["same_access_path"], true);
    let runtime = &runtime["ref"];
    let slow = client
        .start(runtime, &fixture.0, "await caller release", "slow")
        .await;
    let slow_ref = &slow["turn_ref"];
    let single = json!([slow_ref]);
    for bad in [
        json!([]),
        json!([slow_ref, slow_ref]),
        json!([slow["conversation_ref"]]),
    ] {
        assert_eq!(
            client.track(bad, 0).await["error"]["code"],
            "invalid_argument"
        );
    }
    assert_eq!(
        client.track(single.clone(), 601).await["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(
        client.track(single.clone(), 0).await["result"]["timed_out"],
        true
    );
    client
        .send(
            "tools/call",
            json!({"name":"velune_track","arguments":{"turn_refs":single}}),
        )
        .await;
    drop(client);
    let mut client = Client::connect(&socket).await;
    assert_eq!(
        client
            .start(runtime, &fixture.0, "await caller release", "slow")
            .await,
        slow
    );
    let lookup = json!({"idempotency_key":"slow","max_wait_secs":0});
    assert_eq!(
        client.tool("velune_track", lookup.clone()).await["result"]["turns"][0]["ref"],
        *slow_ref
    );
    assert_eq!(
        injected.tool("velune_track", lookup).await["error"]["code"],
        "not_found"
    );
    let fast = client
        .start(runtime, &fixture.0, "await input", "question")
        .await;
    let fast_ref = &fast["turn_ref"];
    let page = client
        .tool("velune_find", json!({"kind":"turns","limit":1}))
        .await;
    assert_eq!(page["result"]["items"][0]["turn_ref"], *fast_ref, "{page}");
    let cursor = &page["result"]["next_cursor"];
    assert!(cursor.is_string());
    let older = client
        .tool("velune_find", json!({"kind":"turns","cursor":cursor}))
        .await;
    assert_eq!(older["result"]["items"][0]["turn_ref"], *slow_ref);
    assert!(older["result"]["next_cursor"].is_null());
    let own = injected.tool("velune_find", json!({"kind":"turns"})).await;
    assert_eq!(own["result"]["items"], json!([]));
    assert_eq!(
        injected
            .tool("velune_find", json!({"kind":"turns","cursor":cursor}))
            .await["error"]["code"],
        "invalid_argument"
    );
    let wait = client.track(json!([slow_ref, fast_ref]), 5).await;
    assert_eq!(wait["result"]["ready"], json!([fast_ref]), "{wait}");
    assert_eq!(wait["result"]["turns"][0]["state"], "accepted");
    let questions = wait["result"]["turns"][1]["interactions"]
        .as_array()
        .unwrap();
    let question = questions
        .iter()
        .find(|q| q["recipient"] == "initiator")
        .unwrap();
    let answer = json!({"interaction_ref":question["ref"],"answers":{"color":["Blue"]}});
    assert_eq!(
        injected.tool("velune_answer", answer.clone()).await["error"]["code"],
        "unauthorized"
    );
    let response = client.tool("velune_answer", answer).await;
    assert!(response["result"]["state"].is_string(), "{response}");
    let complete = client.after_color_answer(fast_ref).await;
    assert_eq!(
        complete["result"]["turns"][0]["latest_assistant_message"]["text"],
        "Color confirmed: Blue\n",
        "{complete}"
    );
    let from_session = injected
        .tool(
            "velune_track",
            json!({"turn_refs":[fast_ref],"max_wait_secs":0}),
        )
        .await;
    assert_eq!(from_session["result"]["ready"], json!([fast_ref]));
    client
        .send(
            "tools/call",
            json!({"name":"velune_track","arguments":{"turn_refs":single,"max_wait_secs":5}}),
        )
        .await;
    assert!(
        tokio::time::timeout(Duration::from_millis(80), client.stream.fill_buf())
            .await
            .is_err()
    );
    fs::write(fixture.0.join("release-caller"), "").unwrap();
    let finished = client.response().await;
    assert_eq!(
        finished["structuredContent"]["result"]["turns"][0]["state"], "completed",
        "{finished}"
    );
    assert_eq!(
        client.tool("velune_find", json!({"kind":"turns"})).await["result"]["items"],
        json!([])
    );
    let history = client
        .tool(
            "velune_find",
            json!({"kind":"turns","filters":{"history":true}}),
        )
        .await;
    assert_eq!(history["result"]["items"][0]["turn_ref"], *fast_ref);
    assert_eq!(history["result"]["items"][1]["turn_ref"], *slow_ref);
    assert_eq!(injected.native_starts().len(), 2);
    drop(client);
    app.close(true).unwrap();
}

#[tokio::test]
async fn local_mcp_steers_exactly_once_and_follows_each_queued_turn_separately() {
    let fixture = mcp_codex_fixture("ipc-queue");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let _ = created_codex(&app, &fixture, "synthetic", None);
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    let mut client = Client::connect(&socket).await;
    let worker = client
        .start(
            &json!("velune://devices/fixture-device/runtimes/synthetic"),
            &fixture.0,
            "await caller release",
            "active",
        )
        .await;
    let active = &worker["turn_ref"];
    let snapshot = client.track(json!([active]), 1).await;
    assert_eq!(snapshot["result"]["timed_out"], true, "{snapshot}");
    let steer = json!({"target":{"turn_ref":active,"policy":"steer"},"input":{"text":"check this too"},"idempotency_key":"interrupt"});
    let mut unsupported = steer.clone();
    unsupported["options"] = json!({});
    assert_eq!(
        client.tool("velune_submit", unsupported).await["error"]["code"],
        "invalid_argument"
    );
    let steered = client.tool("velune_submit", steer.clone()).await;
    assert_eq!(steered["result"]["state"], "steered", "{steered}");
    assert_eq!(client.tool("velune_submit", steer.clone()).await, steered);
    assert_eq!(
        fs::read_to_string(fixture.0.join("steers.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let queue = json!({"target":{"turn_ref":active,"policy":"queued"},"input":{"text":"await input"},"idempotency_key":"later"});
    let queued = client.tool("velune_submit", queue.clone()).await;
    assert_eq!(queued["result"]["state"], "queued", "{queued}");
    assert_eq!(queued["result"]["position"], 1);
    let next = &queued["result"]["turn_ref"];
    assert_ne!(next, active);
    let mut extra = queue.clone();
    extra["input"]["text"] = json!("must not run");
    assert_eq!(
        client.tool("velune_submit", extra.clone()).await["error"]["code"],
        "idempotency_conflict"
    );
    extra["idempotency_key"] = json!("withdraw");
    let extra = client.tool("velune_submit", extra).await;
    assert_eq!(extra["result"]["position"], 2);
    let cancel = client
        .tool("velune_stop", json!({"ref":extra["result"]["turn_ref"]}))
        .await;
    assert_eq!(cancel["result"]["state"], "cancelled", "{cancel}");
    let withdrawn = client
        .tool(
            "velune_track",
            json!({"idempotency_key":"withdraw","max_wait_secs":0}),
        )
        .await;
    assert_eq!(
        withdrawn["result"]["ready"],
        json!([extra["result"]["turn_ref"]])
    );
    assert_eq!(withdrawn["result"]["turns"][0]["state"], "cancelled");
    assert_eq!(
        client.track(json!([next]), 0).await["result"]["turns"][0]["state"],
        "queued"
    );
    fs::write(fixture.0.join("release-caller"), "").unwrap();
    let ready = client.track(json!([next]), 5).await;
    assert_eq!(ready["result"]["ready"], json!([next]), "{ready}");
    assert_eq!(ready["result"]["turns"][0]["state"], "accepted", "{ready}");
    assert!(
        ready["result"]["turns"][0]["interactions"]
            .as_array()
            .is_some_and(|q| !q.is_empty()),
        "{ready}"
    );
    assert_eq!(client.tool("velune_submit", queue).await, queued);
    let mut stale = steer;
    stale["idempotency_key"] = json!("wrong-turn");
    assert_eq!(
        client.tool("velune_submit", stale).await["error"]["code"],
        "closed"
    );
    let done = client.track(json!([active]), 0).await;
    assert_eq!(done["result"]["turns"][0]["state"], "completed");
    assert_eq!(
        fs::read_to_string(fixture.0.join("steers.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join("mcp-turns.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2
    );
    let stopped = client.tool("velune_stop", json!({"ref":next})).await;
    assert_eq!(stopped["result"]["state"], "stop_requested", "{stopped}");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let current = client.track(json!([next]), 1).await;
            let state = &current["result"]["turns"][0]["state"];
            if state == "cancelled" {
                break;
            }
            assert_eq!(state, "stop_requested", "{current}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("waiting for the native interrupt receipt");
    drop(client);
    app.close(true).unwrap();
}

#[tokio::test]
async fn local_mcp_devin_tracks_the_original_turn_after_a_confirmed_steer() {
    let (fixture, app, socket) = devin_service();
    let mut client = Client::connect(&socket).await;
    let task = client
        .start(
            &json!("velune://devices/fixture-device/runtimes/target"),
            &fixture.0,
            "start",
            "create",
        )
        .await;
    let turn = &task["turn_ref"];
    let steer = json!({"target":{"turn_ref":turn,"policy":"steer"},
        "input":{"text":"adjust"}, "idempotency_key":"insert"});
    let receipt = client.tool("velune_submit", steer.clone()).await;
    assert_eq!(receipt["result"]["state"], "steered", "{receipt}");
    assert_eq!(receipt["result"]["turn_ref"], *turn);
    assert_eq!(client.tool("velune_submit", steer).await, receipt);
    let tracking = client.track(json!([turn]), 5).await;
    let observed = &tracking["result"]["turns"][0];
    assert_eq!(observed["state"], "failed", "{tracking}");
    assert!(
        observed["diagnostics"].to_string().contains("13:24"),
        "{tracking}"
    );
    assert_eq!(observed["auto_resume"]["status"], "scheduled", "{tracking}");
    assert_eq!(
        observed["rate_limit_reset_unix_ms"]
            .as_i64()
            .map(|t| t % 86_400_000),
        Some((13 * 60 + 24) * 60_000),
        "{tracking}"
    );
    assert_eq!(
        fixture.0.read("submissions"),
        "configured full\nconfigured full\n"
    );
    // A rejection before any output has no accepted turn. Return its own time
    // on the failed receipt, not the time of the previous execution.
    let retry = json!({"target":{"conversation_ref":task["conversation_ref"]},
        "input":{"text":"decline immediately"}, "idempotency_key":"manual"});
    let failed = client.tool("velune_submit", retry.clone()).await;
    assert_eq!(failed["error"]["code"], "unavailable", "{failed}");
    assert_eq!(
        failed["error"]["details"]["cause"]["code"], "rate_limited",
        "{failed}"
    );
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("13:55"),
        "{failed}"
    );
    assert_eq!(
        failed["error"]["details"]["rate_limit_reset_unix_ms"]
            .as_i64()
            .map(|t| t % 86_400_000),
        Some((13 * 60 + 55) * 60_000),
        "{failed}"
    );
    assert_eq!(client.tool("velune_submit", retry).await, failed);
    assert_eq!(fixture.0.read("submissions").lines().count(), 3);
    let status = client.track(json!([turn]), 0).await;
    assert_eq!(
        status["result"]["turns"][0]["auto_resume"]["status"], "superseded",
        "{status}"
    );
    drop(client);
    app.close(false).unwrap();
}

fn devin_service() -> (Fixture, ApplicationService, std::path::PathBuf) {
    devin_service_with_permission(None)
}

fn devin_service_with_permission(
    mode: Option<&str>,
) -> (Fixture, ApplicationService, std::path::PathBuf) {
    use crate::config::{NewConversationChoice, RuntimeInstance, TurnChoice};
    let fixture = Fixture(TempRoot::new("ipc-devin"));
    let binary = fixture
        .0
        .executable("peer", include_str!("../fixtures/devin_mcp.py"));
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let mut runtime = RuntimeInstance {
        id: "target".into(),
        name: "Configured agent".into(),
        enabled: true,
        type_id: crate::conversation::RuntimeKind::Devin,
        gateway_id: "default".into(),
        settings: [("binary".into(), binary.display().to_string())].into(),
    };
    let model = TurnChoice {
        model: Some(crate::ModelSelection::Native {
            provider_id: None,
            model_id: "configured".into(),
        }),
        effort: Some("full".into()),
        permission_mode: None,
    };
    if let Some(mode) = mode {
        runtime
            .set_default_permission(velune_application_api::AgentPermissionDefault::Fixed {
                mode: mode.to_owned(),
            })
            .unwrap();
    } else {
        runtime
            .set_new_conversation_choice(NewConversationChoice::Chosen {
                choice: model.clone(),
            })
            .unwrap();
    }
    app.execute(
        ClientViewId("settings".into()),
        Command::UpsertRuntimeWithExecution {
            runtime,
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    )
    .unwrap();
    if mode.is_some() {
        app.execute(
            ClientViewId("settings".into()),
            Command::SetRuntimeComposerChoices {
                choices: crate::config::RuntimeComposerChoices {
                    runtime_id: "target".into(),
                    runtime_type: crate::conversation::RuntimeKind::Devin,
                    last_chosen: TurnChoice {
                        permission_mode: Some("plan".into()),
                        ..model
                    },
                },
            },
        )
        .unwrap();
    }
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    (fixture, app, socket)
}

#[tokio::test]
async fn local_mcp_devin_resumes_once_after_restart_and_respects_stop_and_external_changes() {
    for scenario in ["resume", "cancel", "external", "disabled"] {
        let (fixture, app, socket) = devin_service();
        let mut client = Client::connect(&socket).await;
        let task = client
            .start(
                &json!("velune://devices/fixture-device/runtimes/target"),
                &fixture.0,
                "interrupt",
                "first",
            )
            .await;
        let turn = &task["turn_ref"];
        let status = client.track(json!([turn]), 5).await;
        assert_eq!(
            status["result"]["turns"][0]["auto_resume"]["status"], "scheduled",
            "{status}"
        );
        let active = client.tool("velune_find", json!({"kind":"turns"})).await;
        assert_eq!(active["result"]["items"][0]["turn_ref"], *turn, "{active}");
        if scenario == "cancel" {
            let stopped = client.tool("velune_stop", json!({"ref":turn})).await;
            assert_eq!(
                stopped["result"]["auto_resume"]["status"], "cancelled",
                "{stopped}"
            );
        }
        if scenario == "disabled" {
            let view = ClientViewId("settings".into());
            let Response::ReadConfiguration(config) = app
                .execute(view.clone(), Command::ReadConfiguration)
                .unwrap()
            else {
                panic!("configuration");
            };
            let mut runtime = config
                .runtime_instances
                .iter()
                .find(|r| r.id == "target")
                .unwrap()
                .clone();
            runtime.enabled = false;
            app.execute(view, Command::UpsertRuntime { runtime })
                .unwrap();
        }
        drop(client);
        app.close(false).unwrap();
        if scenario == "external" {
            fs::write(fixture.0.join("external"), "new user turn").unwrap();
        }
        // Advance the isolated plan without depending on the real UTC clock.
        let db = rusqlite::Connection::open(fixture.0.join("app/mcp-ledger.sqlite3")).unwrap();
        assert_eq!(db.execute("UPDATE mcp_resumes SET due=1", []).unwrap(), 1);
        drop(db);
        for _ in 0..2 {
            let app = open_control_service(&fixture);
            app.bind_mcp_device("fixture-device".into()).unwrap();
            app.start_local_mcp(Some(socket.clone())).unwrap();
            let mut client = Client::connect(&socket).await;
            let plan = tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    let status = client.track(json!([turn]), 0).await;
                    let observed = &status["result"]["turns"][0];
                    assert!(
                        observed["diagnostics"].to_string().contains("13:24"),
                        "{observed}"
                    );
                    let plan = &observed["auto_resume"];
                    if plan["status"] != "scheduled" {
                        break plan.clone();
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            })
            .await
            .unwrap();
            match scenario {
                "cancel" => assert_eq!(plan["status"], "cancelled", "{plan}"),
                "external" | "disabled" => {
                    assert_eq!(plan["status"], "skipped", "{plan}");
                    let details = &plan["error"]["details"];
                    if scenario == "external" {
                        assert_eq!(details["reason"], "history_changed", "{plan}");
                    } else {
                        assert_eq!(details["cause"]["code"], "runtime_disabled", "{plan}");
                    }
                }
                _ => {
                    assert_eq!(plan["status"], "dispatched", "{plan}");
                    let next = client.track(json!([plan["turn_ref"]]), 5).await;
                    let fact = &next["result"]["turns"][0];
                    assert_eq!(fact["conversation_ref"], task["conversation_ref"], "{next}");
                    assert_eq!(fact["state"], "completed", "{next}");
                }
            }
            drop(client);
            app.close(false).unwrap();
        }
        assert_eq!(
            fixture.0.read("prompts"),
            if scenario == "resume" {
                "interrupt\ncontinue\n"
            } else {
                "interrupt\n"
            }
        );
    }
}
