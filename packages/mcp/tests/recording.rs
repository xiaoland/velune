#![cfg(feature = "server")]
use rmcp::{
    ClientHandler, RoleClient, RoleServer, ServerHandler,
    model::CallToolRequestParams,
    service::{RequestContext, serve_directly},
};
use serde_json::{Value, json};
#[cfg(feature = "observability")]
use velune_mcp::recording::*;
use velune_mcp::{
    Code, Error, Request, Result,
    server::{self, Backend, Dispatch, Handler},
};

#[derive(Default)]
struct Fixture {
    #[cfg(feature = "observability")]
    recorder: Option<Recorder>,
    denied: bool,
}
impl Backend for Fixture {
    #[cfg(feature = "observability")]
    fn recorder(&self) -> Option<&Recorder> {
        self.recorder.as_ref()
    }
    fn authorize(&self, _: &RequestContext<RoleServer>) -> Result<()> {
        if self.denied {
            Err(Error::new(Code::Unauthorized, "unauthorized"))
        } else {
            Ok(())
        }
    }
    async fn execute(&self, request: Request, _: &RequestContext<RoleServer>) -> Result {
        match request {
            Request::Read(ref r) if r.reference == "fail" => {
                Err(Error::new(Code::Forbidden, "blocked Bearer SECRET-CANARY")
                    .with_details(json!({"secret":"SECRET-CANARY"})))
            }
            Request::Watch(w) if w.turn_ref == "broken" => Ok(json!({"watching":"SECRET-CANARY"})),
            Request::Watch(w) => Ok(json!(velune_mcp::WatchResult {
                turn_ref: w.turn_ref,
                watching: w.enabled,
                auto_wake: w.auto_wake,
                delivery: velune_mcp::Delivery::Pull,
                cursor: "42".into()
            })),
            _ => Ok(json!(request)),
        }
    }
    fn router(&self) -> &'static server::ToolRouter<Self> {
        static ROUTES: std::sync::LazyLock<server::ToolRouter<Fixture>> =
            std::sync::LazyLock::new(|| {
                server::local::routes().with_route(server::gateway_upload())
            });
        &ROUTES
    }
    async fn extension(
        &self,
        op: server::Extension,
        _: &server::ToolCallContext<'_, Self>,
    ) -> Dispatch {
        match op {
            server::Extension::Instructions => {
                Dispatch::Raw(Ok(json!({"instructions":"PAYLOAD-CANARY"})))
            }
            server::Extension::ChatGpt(_) => Dispatch::Standard(Ok(json!({"size":7}))),
            _ => Dispatch::Standard(Ok(json!({}))),
        }
    }
}
async fn client(fixture: Fixture) -> rmcp::service::RunningService<RoleClient, ()> {
    let handler = Handler(fixture);
    let (s, c) = tokio::io::duplex(16 * 1024);
    let info = handler.get_info();
    let server = serve_directly::<RoleServer, _, _, _, _>(handler, s, Some(().get_info()));
    tokio::spawn(async move {
        let _ = server.waiting().await;
    });
    serve_directly::<RoleClient, _, _, _, _>((), c, Some(info.into()))
}
async fn call(
    client: &rmcp::service::RunningService<RoleClient, ()>,
    name: &'static str,
    args: Value,
) -> Value {
    let r = client
        .call_tool(
            CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    json!(r)["structuredContent"].take()
}
#[tokio::test]
async fn intent_preserves_all_business_requests_and_raw_dispatch() {
    let c = client(Fixture::default()).await;
    for (name, mut args) in [
        ("velune_find", json!({"kind":"devices"})),
        ("velune_read", json!({"ref":"r"})),
        (
            "velune_submit",
            json!({"target":{"conversation_ref":"c"},"input":{"text":"hi"}}),
        ),
        ("velune_answer", json!({"interaction_ref":"i","answers":{}})),
        ("velune_watch", json!({"turn_ref":"t","enabled":true})),
        ("velune_stop", json!({"ref":"r"})),
        ("velune_discover", json!({"kind":"harness"})),
        ("velune_configure", json!({"action":"validate","ref":"r"})),
        (
            "velune_conversation",
            json!({"action":"rename","conversation_ref":"r","title":"t"}),
        ),
        (
            "velune_schedule",
            json!({"action":"pause","schedule_ref":"s","if_revision":"1"}),
        ),
        ("velune_attach", json!({"name":"x","bytes":"AQ=="})),
    ] {
        let baseline = call(&c, name, args.clone()).await;
        if name != "velune_watch" {
            assert_eq!(
                baseline["result"]["type"],
                name.strip_prefix("velune_").unwrap(),
                "{baseline}"
            );
            let wire = serde_json::to_vec(&baseline["result"]).unwrap();
            assert!(serde_json::from_slice::<Request>(&wire).is_ok());
        } else {
            assert_eq!(baseline["result"]["watching"], true);
        }
        let wire = serde_json::to_vec(&baseline["result"]).unwrap();
        for value in [Value::Null, json!(" "), json!("🦀".repeat(512))] {
            args["intent"] = value;
            let result = call(&c, name, args.clone()).await;
            assert_eq!(serde_json::to_vec(&result["result"]).unwrap(), wire);
        }
    }
    for value in [
        json!(true),
        json!(1),
        json!({}),
        json!([]),
        json!("意".repeat(513)),
    ] {
        assert_eq!(
            call(&c, "velune_read", json!({"intent":value,"ref":"r"})).await["error"]["code"],
            "invalid_argument"
        );
    }
    assert_eq!(
        call(
            &c,
            "velune_submit",
            json!({"target":{"conversation_ref":"c","intent":"nested"},"input":{"text":"t"}})
        )
        .await["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(
        call(&c, "xurl_instructions", json!({"intent":"test"})).await,
        json!({"instructions":"PAYLOAD-CANARY"})
    );
}
#[tokio::test]
async fn feedback_validates_even_without_a_sink_and_requires_authorization() {
    let c = client(Fixture::default()).await;
    let good = json!({"category":"bug","message":"ok"});
    for (key, bad) in [
        ("category", json!("missing")),
        ("message", json!(" ")),
        ("message", json!("字".repeat(2001))),
        ("tool", json!("x".repeat(129))),
        ("tool", json!("?")),
        ("severity", json!("highest")),
        ("expected", json!("a".repeat(1001))),
        ("error_code", json!("a".repeat(65))),
        ("device", json!("id")),
    ] {
        let mut args = good.clone();
        args[key] = bad;
        assert_eq!(
            call(&c, "velune_send_feedback", args).await["error"]["code"],
            "invalid_argument",
            "{key}"
        );
    }
    assert_eq!(
        call(&c, "velune_send_feedback", good.clone()).await["error"]["code"],
        "unavailable"
    );
    let c = client(Fixture {
        denied: true,
        ..Default::default()
    })
    .await;
    assert_eq!(
        call(&c, "velune_send_feedback", good).await["error"]["code"],
        "unauthorized"
    );
}

#[cfg(feature = "observability")]
mod observed {
    use super::*;
    use std::{fs, path::Path};
    use velune_telemetry::{ClientTelemetry, TelemetryIdentity};
    fn lines(dir: &Path) -> String {
        let mut paths = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|v| v == "jsonl"))
            .collect::<Vec<_>>();
        paths.sort();
        paths
            .into_iter()
            .map(|p| fs::read_to_string(p).unwrap())
            .collect()
    }
    #[tokio::test]
    async fn free_text_and_feedback_identifiers_cannot_smuggle_credentials() {
        let root = tempfile::tempdir().unwrap();
        let journal = LocalJournal::open(root.path()).unwrap();
        let c = client(Fixture {
            recorder: Some(Recorder::new(
                McpEntrypoint::LocalIpc,
                Some(journal.clone()),
                None,
            )),
            denied: false,
        })
        .await;
        let reply = call(
            &c,
            "velune_send_feedback",
            json!({
                "category":"bug", "intent":"glpat-Canary987", "message":"glpat-Canary987",
                "expected":"ASIA12345Canary987", "tool":"glpat-Canary987",
                "error_code":"arbitraryCanary987"
            }),
        )
        .await;
        assert_eq!(reply["result"]["recorded"], true);
        journal.shutdown().unwrap();
        let log = lines(root.path());
        assert!(!log.contains("Canary"));
        let row: Value = serde_json::from_str(&log).unwrap();
        assert_eq!(row["feedback"]["tool"], "unknown");
        assert_eq!(row["feedback"]["error_code"], "unknown");
    }

    #[tokio::test]
    async fn journal_is_independent_private_and_correlated() {
        for mode in [None, Some(false), Some(true)] {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path().join("mcp-logs");
            let journal = LocalJournal::open(&dir).unwrap();
            let owner = mode.map(|local| {
                ClientTelemetry::open(
                    home.path(),
                    TelemetryIdentity::new("test", "test").unwrap(),
                    local,
                    None,
                )
                .unwrap()
            });
            let recorder = Recorder::new(
                McpEntrypoint::LocalIpc,
                Some(journal.clone()),
                owner.clone(),
            );
            let c = client(Fixture {
                recorder: Some(recorder),
                denied: false,
            })
            .await;
            call(&c,"velune_submit",json!({"input":{"text":"PAYLOAD-CANARY"},"target":{"conversation_ref":"c"},"submission_token":"SECRET-CANARY","intent":" 核对意图 https://example.com/?sig=SECRET-CANARY "})).await;
            call(&c,"velune_attach",json!({"file":{"file_id":"SECRET-CANARY","download_url":"https://example.com/?token=SECRET-CANARY"},"intent":null})).await;
            call(
                &c,
                "velune_attach",
                json!({"name":"private","bytes":"PAYLOAD-CANARY","intent":" "}),
            )
            .await;
            call(
                &c,
                "velune_configure",
                json!({"token_file":"SECRET-CANARY","action":"SECRET-CANARY"}),
            )
            .await;
            call(&c, "velune_find", json!({"kind":"SECRET-CANARY"})).await;
            call(&c, "velune_read", json!({"ref":"fail"})).await;
            call(
                &c,
                "velune_read",
                json!({"intent":{"token":"SECRET-CANARY"}}),
            )
            .await;
            call(&c, "velune_read", json!({"intent":"a".repeat(513)})).await;
            call(&c, "xurl_instructions", json!({})).await;
            assert!(
                c.call_tool(CallToolRequestParams::new("SECRET-CANARY"))
                    .await
                    .is_err()
            );
            let reply=call(&c,"velune_send_feedback",json!({"category":"schema","message":"反馈正文 token=SECRET-CANARY","expected":"改进说明","intent":"记录问题","tool":"velune_submit"})).await;
            assert_eq!(reply["result"]["recorded"], true);
            assert_eq!(reply["result"]["storage"], "local");
            let feedback = c
                .list_tools(None)
                .await
                .unwrap()
                .tools
                .into_iter()
                .find(|t| t.name == "velune_send_feedback")
                .unwrap();
            assert!(jsonschema::is_valid(
                &json!(feedback.output_schema.unwrap()),
                &reply
            ));
            let log = lines(&dir);
            assert!(!log.contains("CANARY"), "{log}");
            let rows = log
                .lines()
                .map(|s| {
                    assert!(s.len() < 32768);
                    serde_json::from_str::<Value>(s).unwrap()
                })
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 11);
            for (i, status) in [
                (0, "present"),
                (1, "null"),
                (2, "empty"),
                (3, "missing"),
                (6, "invalid_type"),
                (7, "too_long"),
            ] {
                assert_eq!(rows[i]["intent_status"], status);
            }
            assert!(log.contains("核对意图") && log.contains("反馈正文"));
            assert_eq!(rows[4]["error"]["stage"], "schema_validation");
            assert_eq!(rows[5]["error"]["code"], "forbidden");
            assert_eq!(rows[6]["error"]["stage"], "intent_validation");
            assert_eq!(rows[9]["error"]["rpc_code"], -32602);
            assert_eq!(
                rows[10]["result"],
                json!({"feedback_id":reply["result"]["feedback_id"]})
            );
            assert_eq!(rows[10]["outcome"], "received");
            assert_eq!(rows[10]["feedback"]["severity"], "friction");
            journal.shutdown().unwrap();
            assert_eq!(
                call(&c, "velune_read", json!({"ref":"r"})).await["result"]["type"],
                "read"
            );
            assert_eq!(
                call(
                    &c,
                    "velune_send_feedback",
                    json!({"message":"ok","category":"bug"})
                )
                .await["error"]["code"],
                "unavailable"
            );
            if let Some(owner) = owner {
                owner.shutdown().unwrap();
            }
            let logs = home.path().join("logs");
            if mode == Some(true) {
                let exported = lines(&logs);
                assert!(exported.contains(rows[10]["call_id"].as_str().unwrap()));
                assert!(exported.contains("velune.mcp.feedback.category"));
                for forbidden in ["CANARY", "反馈正文", "核对意图", "改进说明"] {
                    assert!(!exported.contains(forbidden));
                }
            } else {
                assert!(!logs.exists());
            }
        }
    }

    #[tokio::test]
    async fn feedback_confirmation_does_not_wait_for_an_otlp_receiver() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp-logs");
        let journal = LocalJournal::open(&dir).unwrap();
        // Bound but never accepted: there is no collector to acknowledge exports.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let owner = ClientTelemetry::open_service(
            home.path(),
            TelemetryIdentity::new("host", "fixture").unwrap(),
            Some(velune_telemetry::TelemetryProfile {
                endpoint: format!("http://{}", listener.local_addr().unwrap()),
                headers: Default::default(),
                sample_ratio: 1.0,
            }),
        )
        .unwrap();
        assert!(owner.active_revision().is_some());
        let c = client(Fixture {
            recorder: Some(Recorder::new(
                McpEntrypoint::RemoteRelay,
                Some(journal.clone()),
                Some(owner.clone()),
            )),
            denied: false,
        })
        .await;
        let reply = call(
            &c,
            "velune_send_feedback",
            json!({"category":"missing_capability","message":"local-only-canary"}),
        )
        .await;
        assert_eq!(reply["result"]["recorded"], true);
        assert!(lines(&dir).contains("local-only-canary"));
        drop(listener);
        journal.shutdown().unwrap();
        tokio::task::spawn_blocking(move || owner.shutdown())
            .await
            .unwrap()
            .unwrap();
        assert!(!lines(&home.path().join("logs")).contains("local-only-canary"));
    }

    #[tokio::test]
    async fn feedback_timeout_does_not_replay_and_full_queue_is_busy() {
        let home = tempfile::tempdir().unwrap();
        let journal = LocalJournal::open(home.path()).unwrap();
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(home.path().join(".velune-log.lock"))
            .unwrap();
        lock.lock().unwrap();
        let c = client(Fixture {
            recorder: Some(Recorder::new(
                McpEntrypoint::Collaboration,
                Some(journal.clone()),
                None,
            )),
            denied: false,
        })
        .await;
        let submit = || {
            call(
                &c,
                "velune_send_feedback",
                json!({"category":"blocked","message":"once"}),
            )
        };
        assert_eq!(submit().await["error"]["code"], "outcome_unknown");
        let filler = json!("a".repeat(8192));
        while journal.try_append(&filler).is_ok() {}
        // Fill remaining byte capacity with small records until the record limit.
        while journal.try_append(&json!(0)).is_ok() {}
        assert_eq!(submit().await["error"]["code"], "busy");
        drop(lock);
        journal.shutdown().unwrap();
        assert_eq!(lines(home.path()).matches("once").count(), 1);
    }

    #[tokio::test]
    async fn durable_feedback_rotates_a_full_shard() {
        let home = tempfile::tempdir().unwrap();
        let journal = LocalJournal::open(home.path()).unwrap();
        journal.persist_durable(&json!("anchor")).await.unwrap();
        let path = fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e == "jsonl"))
            .unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(8 * 1024 * 1024)
            .unwrap();
        let recorder = Recorder::new(McpEntrypoint::RemoteRelay, Some(journal.clone()), None);
        let c = client(Fixture {
            recorder: Some(recorder),
            denied: false,
        })
        .await;
        let reply = call(
            &c,
            "velune_send_feedback",
            json!({"category":"bug","message":"🦀".repeat(2000),"expected":"字".repeat(1000)}),
        )
        .await;
        assert_eq!(reply["result"]["recorded"], true);
        journal.shutdown().unwrap();
        let next = fs::read_dir(home.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p != &path && p.extension().is_some_and(|e| e == "jsonl"))
            .unwrap();
        let row = fs::read_to_string(next).unwrap();
        assert!(row.len() <= 32768);
        assert_eq!(
            serde_json::from_str::<Value>(&row).unwrap()["result"]["feedback_id"],
            reply["result"]["feedback_id"]
        );
    }
}

#[tokio::test]
async fn published_alternatives_and_actual_calls_agree() {
    let c = client(Fixture::default()).await;
    let tools = c.list_tools(None).await.unwrap().tools;
    let schemas: std::collections::HashMap<_, _> = tools
        .iter()
        .map(|tool| {
            let schema = json!(tool.input_schema);
            (
                tool.name.as_ref(),
                jsonschema::validator_for(&schema).unwrap(),
            )
        })
        .collect();
    for (name, mut args, accept) in [
        (
            "velune_find",
            json!({"kind":"turns","filters":{"history":true}}),
            true,
        ),
        (
            "velune_find",
            json!({"kind":"turns","filters":{"text":"abc"}}),
            false,
        ),
        ("velune_find", json!({"kind":"turns","parent":"x"}), false),
        (
            "velune_find",
            json!({"kind":"environments","device":"a"}),
            true,
        ),
        (
            "velune_find",
            json!({"kind":"environments","filters":{"cwd":"/x"}}),
            false,
        ),
        (
            "velune_find",
            json!({"kind":"runtimes","filters":{"cwd":"/x"}}),
            true,
        ),
        (
            "velune_find",
            json!({"kind":"runtimes","filters":{"history":true}}),
            false,
        ),
        (
            "velune_submit",
            json!({"target":{"turn_ref":"t","policy":"queued"},"input":{"text":"next"}}),
            false,
        ),
        (
            "velune_submit",
            json!({"target":{"turn_ref":"t","policy":"queued"},"input":{"text":"next"},"idempotency_key":"k"}),
            true,
        ),
        (
            "velune_submit",
            json!({"target":{"turn_ref":"t","policy":"steer"},"input":{"text":"next","attachments":["a"]},"idempotency_key":"k"}),
            false,
        ),
        (
            "velune_submit",
            json!({"target":{"runtime_ref":"r"},"input":{"text":"start","attachments":["a"]}}),
            true,
        ),
        ("velune_track", json!({}), false),
        ("velune_track", json!({"turn_refs":[]}), false),
        ("velune_track", json!({"turn_refs":vec!["t";33]}), false),
        (
            "velune_track",
            json!({"turn_refs":["t"],"idempotency_key":"k"}),
            false,
        ),
        (
            "velune_track",
            json!({"turn_refs":["t"],"background":true,"max_wait_secs":1}),
            false,
        ),
        (
            "velune_track",
            json!({"turn_refs":["t","u"],"background":true}),
            false,
        ),
        (
            "velune_track",
            json!({"turn_refs":["t"],"background":true}),
            true,
        ),
        (
            "velune_track",
            json!({"turn_refs":["t","u"],"max_wait_secs":600}),
            true,
        ),
        (
            "velune_track",
            json!({"turn_refs":["t"],"max_wait_secs":601}),
            false,
        ),
        (
            "velune_track",
            json!({"idempotency_key":"k","max_wait_secs":0}),
            true,
        ),
        (
            "velune_track",
            json!({"idempotency_key":"k","background":true}),
            false,
        ),
        (
            "velune_attach",
            json!({"file":{"download_url":"https://example.test/a","file_id":"1"}}),
            true,
        ),
        (
            "velune_attach",
            json!({"file":{"download_url":"https://example.test/a","file_id":"1"},"bytes":"AQ==","name":"a"}),
            false,
        ),
        ("velune_attach", json!({"name":"a"}), false),
        ("velune_attach", json!({"name":"a","bytes":"AQ=="}), true),
    ] {
        args["intent"] = json!("contract");
        assert_eq!(
            schemas[name].is_valid(&args),
            accept,
            "schema: {name} {args}"
        );
        let reply = call(&c, name, args.clone()).await;
        assert_eq!(
            reply.get("result").is_some(),
            accept,
            "call: {name} {args}: {reply}"
        );
        if !accept {
            assert_eq!(reply["error"]["code"], "invalid_argument");
        }
    }
    let output = tools
        .iter()
        .find(|t| t.name == "velune_watch")
        .unwrap()
        .output_schema
        .as_ref()
        .unwrap();
    let validator = jsonschema::validator_for(&json!(output)).unwrap();
    let mut receipt = call(&c, "velune_watch", json!({"turn_ref":"t","enabled":true})).await;
    assert!(validator.is_valid(&receipt), "{receipt}");
    receipt["result"]["watching"] = json!("true");
    assert!(!validator.is_valid(&receipt));
    let error = call(&c, "velune_watch", json!({"turn_ref":"t"})).await;
    assert!(validator.is_valid(&error) && error["error"]["code"] == "invalid_argument");
    let bad = call(
        &c,
        "velune_watch",
        json!({"turn_ref":"broken","enabled":true}),
    )
    .await;
    assert!(validator.is_valid(&bad) && bad["error"]["code"] == "unavailable");
    assert!(!bad.to_string().contains("SECRET-CANARY"));
}
