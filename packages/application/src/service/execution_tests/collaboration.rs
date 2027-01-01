use super::*;

use velune_mcp::{Code, Object, Reference, Request, Scope};

use serde_json::Value;
mod client;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod local;
use client::NativeCaller;

#[tokio::test]
async fn collaboration_mcp_reads_and_answers_the_original_native_turn() {
    let fixture = mcp_codex_fixture("mcp-read-answer");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let caller_id = created_codex(&app, &fixture, "synthetic", None);
    let native_id = caller_id.split_once(':').unwrap().1;
    let caller = NativeCaller::new(&fixture, native_id);
    let runtime = caller.check_discovery_and_drafts(&caller_id).await;
    let alias = format!("agents://codex/{native_id}");
    assert_eq!(
        caller.read(&alias).await["result"]["ref"],
        Reference::new("fixture-device", Object::Conversation(caller_id.clone())).to_string()
    );
    let caller_ref =
        Reference::new("fixture-device", Object::Conversation(caller_id.clone())).to_string();
    let busy_request = serde_json::json!({
        "type":"submit", "arguments":{
            "target":{"conversation_ref":caller_ref}, "input":{"text":"await caller release"},
            "notify":false,
        }
    });
    let busy = app
        .call_mcp(
            crate::McpCaller::remote("fixture-busy-turn".into(), Scope::Device),
            serde_json::from_value(busy_request).unwrap(),
        )
        .await
        .unwrap();
    let busy_ref = busy["turn_ref"].as_str().unwrap();
    let runtime_read = caller.read(&runtime).await;
    let submission_token = runtime_read["result"]["submission_token"].as_str().unwrap();
    let mut submit = serde_json::json!({
        "target":{"runtime_ref":runtime, "cwd":fixture.0.to_string_lossy()},
        "input":{"text":"await input"}, "submission_token":submission_token,
    });
    let first = caller.tool("velune_submit", submit.clone()).await;
    assert_eq!(first["result"]["delivery"], "local_wake", "{first}");
    assert_eq!(caller.tool("velune_submit", submit.clone()).await, first);
    submit["input"]["text"] = "changed".into();
    assert_eq!(
        caller.tool("velune_submit", submit).await["error"]["code"],
        "idempotency_conflict"
    );
    let turn = first["result"]["turn_ref"].as_str().unwrap();
    let conversation = first["result"]["conversation_ref"].as_str().unwrap();

    let impact = app.shutdown_impact().unwrap();
    let from_mcp = |item: &velune_application_api::ShutdownWork| {
        item.session.as_ref().and_then(|entry| entry.turn_source)
            == Some(velune_application_api::ShutdownTurnSource::Collaboration)
    };
    assert!(impact.affected_work.iter().any(from_mcp), "{impact:?}");
    let human_reference = caller
        .answer_original_question(&app, turn, conversation)
        .await;
    let Response::ReadConversationActivity(activity) = app
        .execute(
            ClientViewId("mcp-control".into()),
            Command::ReadConversationActivity { since: 0 },
        )
        .unwrap()
    else {
        panic!("activity")
    };
    assert!(
        activity
            .finished
            .iter()
            .any(|item| item.turn_id.as_deref() == first["result"]["turn_id"].as_str())
    );
    let completed_inbox = caller.inbox(None, 20).await;
    assert_eq!(
        completed_inbox["result"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["turn_ref"] == turn && item["terminal_state"] == "completed")
            .count(),
        1
    );
    assert_eq!(caller.read(busy_ref).await["result"]["state"], "accepted");
    assert_eq!(caller.wake_count(), 0);

    caller
        .check_expiration_and_stop(turn, conversation, &human_reference)
        .await;
    caller
        .check_wake_delivery(&app, &caller_id, turn, conversation)
        .await;
    let db = rusqlite::Connection::open(fixture.0.join("app/mcp-ledger.sqlite3")).unwrap();
    let subscription_count: usize = db
        .query_row(
            "SELECT count(*) FROM mcp_subscriptions WHERE turn = ?1 AND principal = ?2",
            rusqlite::params![
                first["result"]["turn_id"].as_str().unwrap(),
                format!("local:{caller_id}")
            ],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(subscription_count, 1);
    app.close(true).unwrap();
}

impl NativeCaller<'_> {
    async fn check_discovery_and_drafts(&self, caller_id: &str) -> String {
        let fixture = self.fixture;
        let catalog = self.rpc("tools/list", serde_json::json!({})).await;
        let tools = catalog["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("{catalog}"));
        assert!(tools.iter().any(|tool| tool["name"] == "velune_answer"));
        assert!(tools.iter().any(|tool| tool["name"] == "velune_watch"));
        assert!(tools.iter().any(|tool| tool["name"] == "velune_schedule"));
        assert!(tools.iter().all(|tool| tool["name"] != "scheduled_tasks"));
        assert!(tools.iter().any(|tool| tool["name"] == "xurl_instructions"));
        assert!(!tools.iter().any(|tool| tool["name"] == "wait_conversation"));

        let local_schedule = self.tool("velune_schedule", serde_json::json!({
        "action":"create","definition":{
            "name":"Injected follow-up","prompt":"Check later","rrule":"FREQ=DAILY","time_zone":"Asia/Shanghai","enabled":false,
        },
        "target":{"kind":"current_conversation"},
    })).await;
        assert_eq!(
            local_schedule["result"]["target"]["conversation_ref"],
            Reference::new("fixture-device", Object::Conversation(caller_id.to_owned()))
                .to_string()
        );

        let runtime =
            Reference::new("fixture-device", Object::Runtime("synthetic".into())).to_string();
        let create_draft = || {
            self.tool(
                "velune_conversation",
                serde_json::json!({
                    "action":"create_draft","runtime_ref":runtime,"cwd":fixture.0.to_string_lossy(),
                    "idempotency_key":"standalone-draft",
                }),
            )
        };
        let draft = create_draft().await;
        assert!(draft["result"]["conversation_ref"].is_string(), "{draft}");
        assert_eq!(create_draft().await, draft);
        let assert_agent_initiator = |reference: &str| {
            let reference = reference.parse::<Reference>().unwrap();
            let Reference::Device {
                object: Object::Conversation(id),
                ..
            } = reference
            else {
                panic!("expected conversation")
            };
            let organization: serde_json::Value = serde_json::from_slice(
                &fs::read(fixture.0.join("app/conversation-organization.json")).unwrap(),
            )
            .unwrap();
            assert!(
                organization["organization"]["conversations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|marks| marks["conversationID"] == id && marks["initiator"] == "agent")
            );
        };
        assert_agent_initiator(draft["result"]["conversation_ref"].as_str().unwrap());
        let source = fixture.0.dir("source/automations/task");
        fs::write(
            source.join("automation.toml"),
            r#"
id = "fixture"
name = "Imported preview"
prompt = "Preview only"
status = "PAUSED"
execution_environment = "local"
"#,
        )
        .unwrap();
        let preview = self.tool("velune_discover", serde_json::json!({
        "kind":"schedule","source":runtime,"source_directory":fixture.0.join("source"),"time_zone":"Asia/Shanghai",
    })).await;
        assert_eq!(
            preview["result"]["items"][0]["definition"]["name"], "Imported preview",
            "{preview}"
        );
        assert!(preview["result"]["items"][0]["fingerprint"].is_string());
        assert_eq!(preview["result"]["items"][0]["needs_handover"], true);
        let schedules = self
            .tool("velune_find", serde_json::json!({"kind":"schedules"}))
            .await;
        assert_eq!(schedules["result"]["items"].as_array().unwrap().len(), 1);
        let request = serde_json::json!({
            "target":{"runtime_ref":runtime, "cwd":fixture.0.to_string_lossy()},
            "input":{"text":"first dispatch rejected"},
            "idempotency_key":"partial", "notify":false,
        });
        let failed = self.tool("velune_submit", request).await;
        let cause = failed["error"]["details"]["cause"].to_string();
        assert!(
            cause.contains("fixture rejected first dispatch"),
            "{failed}"
        );
        let partial = failed["error"]["details"]["created_conversation_ref"]
            .as_str()
            .expect("created draft");
        assert_eq!(self.read(partial).await["result"]["ref"], partial);
        assert_agent_initiator(partial);

        runtime
    }

    async fn answer_original_question(
        &self,
        app: &ApplicationService,
        turn: &str,
        conversation: &str,
    ) -> Value {
        let fixture = self.fixture;
        let pending = match tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let read = self.read(turn).await;
                if read["result"]["interactions"]
                    .as_array()
                    .is_some_and(|items| items.len() == 3)
                {
                    break read["result"]["interactions"].as_array().unwrap().clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        {
            Ok(pending) => pending,
            Err(_) => panic!(
                "three original interactions: turn={}, inbox={}, native={:?}",
                self.read(turn).await,
                self.inbox(None, 20).await,
                self.native_starts()
            ),
        };
        let first_page = self.inbox(None, 1).await;
        assert!(first_page["result"]["has_more"].as_bool().unwrap());
        let next_page = self
            .inbox(first_page["result"]["next_cursor"].as_str(), 20)
            .await;
        let mut notices = first_page["result"]["events"].as_array().unwrap().clone();
        notices.extend(next_page["result"]["events"].as_array().unwrap().clone());
        notices.retain(|event| event["turn_ref"] == turn);
        assert_eq!(notices.len(), 3, "{notices:?}");
        assert_eq!(
            notices
                .iter()
                .filter(|event| event["recipient"] == "initiator")
                .count(),
            1
        );
        assert_eq!(
            notices
                .iter()
                .filter(|event| event["recipient"] == "human")
                .count(),
            2
        );
        assert!(
            !serde_json::to_string(&notices)
                .unwrap()
                .contains("Pick a color")
        );
        assert_eq!(self.wake_count(), 0);
        let question = pending
            .iter()
            .find(|interaction| interaction["recipient"] == "initiator")
            .unwrap();
        let question_ref = question["ref"].as_str().unwrap();
        let resource = self
            .rpc("resources/read", serde_json::json!({"uri":question_ref}))
            .await;
        let content = resource["result"]["contents"][0]["text"]
            .as_str()
            .expect("JSON resource");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(content).unwrap(),
            self.read(question_ref).await
        );

        let answer =
            serde_json::json!({"interaction_ref":question_ref,"answers":{"color":["Blue"]}});
        let denied = app
            .call_mcp(
                crate::McpCaller::remote("fixture-other-caller".into(), Scope::Device),
                Request::Answer(serde_json::from_value(answer.clone()).unwrap()),
            )
            .await
            .unwrap_err();
        assert_eq!(denied.code, Code::Unauthorized);
        let human: Vec<_> = pending
            .iter()
            .filter(|i| i["recipient"] == "human")
            .collect();
        for interaction in &human {
            let result = self.tool(
            "velune_answer",
            serde_json::json!({
                "interaction_ref":interaction["ref"],"answers":{"secret-value":["never sent"]},
            }),
        )
        .await;
            assert_eq!(result["error"]["code"], "unauthorized", "{result}");
            assert!(interaction["questions"].is_null());
        }
        let accepted = self.tool("velune_answer", answer.clone()).await;
        assert!(
            matches!(
                accepted["result"]["state"].as_str(),
                Some("answering" | "answered")
            ),
            "{accepted}"
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self.read(turn).await["result"]["state"] == "completed" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("native turn resumed and completed");
        let retry = self.tool("velune_answer", answer).await;
        assert_eq!(retry["result"]["state"], "answered", "{retry}");
        assert_eq!(retry["result"]["turn_ref"], turn);
        let conflict = self
            .tool(
                "velune_answer",
                serde_json::json!({
                    "interaction_ref":question_ref,"answers":{"color":["Red"]},
                }),
            )
            .await;
        assert_eq!(conflict["error"]["code"], "already_answered");
        let messages = self
            .tool(
                "velune_read",
                serde_json::json!({"ref":conversation,"view":"messages"}),
            )
            .await;
        assert!(
            messages["result"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| {
                    message["text"]
                        .as_str()
                        .unwrap()
                        .contains("Color confirmed: Blue")
                })
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("answer.jsonl"))
                .unwrap()
                .lines()
                .count(),
            1
        );

        human[0]["ref"].clone()
    }

    async fn check_expiration_and_stop(
        &self,
        turn: &str,
        conversation: &str,
        human_reference: &Value,
    ) {
        let fixture = self.fixture;
        let second = self
            .start(
                serde_json::json!({"conversation_ref":conversation}),
                "await stop",
                "next-round",
            )
            .await;
        assert_eq!(
            second,
            self.start(
                serde_json::json!({"conversation_ref":conversation}),
                "await stop",
                "next-round"
            )
            .await
        );
        assert_eq!(
            self.start(
                serde_json::json!({"conversation_ref":conversation}),
                "changed",
                "next-round"
            )
            .await["error"]["code"],
            "idempotency_conflict"
        );
        let next_turn = second["result"]["turn_ref"]
            .as_str()
            .unwrap_or_else(|| panic!("{second}"));
        assert_ne!(next_turn, turn);
        let awaiting = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let status = self.read(next_turn).await;
                if let Some(reference) = status["result"]["interactions"][0]["ref"].as_str() {
                    break reference.to_owned();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let watch = self
            .tool(
                "velune_watch",
                serde_json::json!({"turn_ref":next_turn,"enabled":false}),
            )
            .await;
        assert_eq!(watch["result"]["watching"], false);
        assert_eq!(watch["result"]["delivery"], "pull");
        fs::write(fixture.0.join("expire"), []).unwrap();
        let expired = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let result = self.read(&awaiting).await;
                if result["error"]["code"] == "closed" {
                    break result;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(expired["error"]["details"]["reason"], "interaction_expired");
        assert_eq!(
            self.tool(
                "velune_answer",
                serde_json::json!({
                    "interaction_ref":awaiting,"answers":{"color":["Blue"]},
                })
            )
            .await["error"]["code"],
            "closed"
        );
        assert_eq!(
            self.tool("velune_stop", serde_json::json!({"ref":turn}))
                .await["result"]["state"],
            "completed"
        );
        assert!(!fixture.0.join("stop.jsonl").exists());
        assert_eq!(
            self.tool(
                "velune_answer",
                serde_json::json!({
                    "interaction_ref":human_reference,"answers":{"secret-value":["late"]},
                })
            )
            .await["error"]["code"],
            "closed"
        );
        assert_eq!(
            self.tool("velune_stop", serde_json::json!({"ref":next_turn}))
                .await["result"]["state"],
            "stop_requested"
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if self.read(next_turn).await["result"]["state"] == "cancelled" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("native turn cancelled");
        assert_eq!(
            self.tool(
                "velune_answer",
                serde_json::json!({
                    "interaction_ref":awaiting,"answers":{"color":["Blue"]},
                })
            )
            .await["error"]["code"],
            "closed"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("stop.jsonl"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        let disabled_inbox = self.inbox(None, 20).await;
        assert!(
            !disabled_inbox["result"]["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["turn_ref"] == next_turn && item["type"] == "turn.finished")
        );
    }
    async fn check_wake_delivery(
        &self,
        app: &ApplicationService,
        caller_id: &str,
        turn: &str,
        conversation: &str,
    ) {
        let fixture = self.fixture;
        let native_id = self.native_id;
        let late = crate::McpCaller::remote("fixture-late".into(), Scope::Device);
        let late_watch = app
            .call_mcp(
                late,
                Request::Watch(velune_mcp::Watch {
                    turn_ref: turn.into(),
                    enabled: true,
                    auto_wake: true,
                }),
            )
            .await
            .unwrap();
        assert_eq!(late_watch["delivery"], "pull");
        let late = crate::McpCaller::remote("fixture-late".into(), Scope::Device);
        let late_events = app
            .call_mcp(
                late,
                Request::Read(velune_mcp::Read {
                    cursor: late_watch["cursor"].as_str().map(str::to_owned),
                    ..velune_mcp::Read::new(velune_mcp::INBOX_REF.into())
                }),
            )
            .await
            .unwrap();
        assert!(
            late_events["events"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["turn_ref"] == turn && item["terminal_state"] == "completed")
        );
        assert_eq!(self.wake_count(), 0);
        app.execute(
            ClientViewId("control-view".into()),
            Command::EditSendQueue {
                submission_id: None,
                runtime_id: "synthetic".into(),
                conversation_id: caller_id.to_owned(),
                operation: crate::SendQueueOperation::Add {
                    source_runtime_id: "synthetic".into(),
                    target_runtime_id: "synthetic".into(),
                    selection: None,
                    turn: control_turn("user's queued work"),
                },
            },
        )
        .unwrap();
        let fast = self
            .start(
                serde_json::json!({"conversation_ref":conversation}),
                "instant finish",
                "instant",
            )
            .await;
        let fast_ref = fast["result"]["turn_ref"].as_str().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.read(fast_ref).await["result"]["state"] != "completed" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(self.wake_count(), 0);
        fs::write(fixture.0.join("release-caller"), []).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.wake_count() == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("idle A is woken by the unread event");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(self.wake_count(), 1);
        let starts = self.native_starts();
        let queued = starts
            .iter()
            .position(|item| {
                item["thread"] == native_id
                    && item["text"]
                        .as_str()
                        .unwrap()
                        .contains("user's queued work")
            })
            .unwrap();
        let notification = starts
            .iter()
            .position(|item| {
                item["thread"] == native_id
                    && item["text"]
                        .as_str()
                        .unwrap()
                        .contains("【Velune 协作通知】")
            })
            .unwrap();
        assert!(queued < notification);
        assert!(!fixture.0.join("steer-called").exists());
        let wake_text = starts[notification]["text"].as_str().unwrap();
        assert!(wake_text.contains(fast_ref));
        assert!(!wake_text.contains("Color confirmed:"));
        assert_eq!(
            self.native_starts()
                .iter()
                .filter(|item| item["text"].as_str().unwrap().contains("await input"))
                .count(),
            1
        );
        let idle = self
            .start(
                serde_json::json!({"conversation_ref":conversation}),
                "finish while A idle",
                "idle",
            )
            .await;
        let idle_ref = idle["result"]["turn_ref"].as_str().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.wake_count() < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("idle A receives a new event immediately");
        assert!(
            self.native_starts()
                .iter()
                .any(|item| item["thread"] == native_id
                    && item["text"].as_str().unwrap().contains(idle_ref))
        );
    }
}

#[tokio::test]
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[ignore = "requires a supported installed Codex via VELUNE_MCP_CODEX_BINARY"]
async fn collaboration_mcp_real_codex_continues_after_native_answer() {
    use axum::{Router, body::Bytes, response::IntoResponse, routing::post};
    use serde_json::{Value, json};
    use velune_mcp::{Object, Read, Reference, Request, Scope};

    let binary = std::env::var("VELUNE_MCP_CODEX_BINARY").expect("supported Codex executable");
    let fixture = Fixture(TempRoot::new("mcp-real-codex"));
    let native = fixture.0.dir("native");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = listener.local_addr().unwrap();
    let observed = Arc::new(AtomicBool::new(false));
    let provider = Router::new().route("/v1/responses", post({
        let observed = observed.clone();
        move |bytes: Bytes| {
            let observed = observed.clone();
            async move {
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                let tools = body["tools"].as_array().map(Vec::as_slice).unwrap_or_default();
                let namespaced = tools.iter().any(|tool| tool["type"] == "namespace"
                    && tool["name"] == "message_user" && tool["tools"].as_array().is_some_and(|items|
                        items.iter().any(|item| item["name"] == "request_user_input")));
                let has_question_tool = namespaced || tools.iter().any(|tool| tool["name"] == "request_user_input");
                let answered = body["input"].as_array().is_some_and(|items| {
                    items.iter().any(|item| item["type"] == "function_call_output"
                        && item["call_id"] == "call_color"
                        && item["output"].as_str().is_some_and(|output| output.contains("Blue")))
                });
                if answered {
                    observed.store(true, Ordering::Release);
                }
                let asks = has_question_tool && !answered;
                let status = if asks { "question" } else { "completion" };
                let item = if asks {
                    let mut call = json!({"type":"function_call","id":"fc_color","call_id":"call_color",
                        "name":"request_user_input","status":"completed",
                        "arguments":json!({"questions":[{"id":"color","header":"Color",
                            "question":"Which color should I use?",
                            "options":[{"label":"Blue","description":"Ocean"},{"label":"Red","description":"Berry"}]
                        }]}).to_string()});
                    if namespaced {
                        call["namespace"] = json!("message_user");
                    }
                    call
                } else {
                    json!({"type":"message","id":"assistant-confirmation","role":"assistant",
                        "status":"completed","content":[{"type":"output_text",
                            "text":"Native answer observed","annotations":[]}]})
                };
                let mut response = json!({"id":format!("resp_{status}"),"object":"response","created_at":1,
                    "status":"in_progress","model":"gpt-5.4","output":[]});
                let mut stream = String::new();
                let mut event = |kind: &str, value: Value| {
                    stream.push_str(&format!("event: {kind}\ndata: {value}\n\n"));
                };
                event("response.created", json!({"type":"response.created","response":response}));
                for kind in ["response.output_item.added", "response.output_item.done"] {
                    event(kind, json!({"type":kind, "output_index":0, "item":item}));
                }
                response["status"] = json!("completed");
                response["output"] = json!([item]);
                response["usage"] = json!({"input_tokens":1,"output_tokens":1,"total_tokens":2,
                    "input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0}});
                event("response.completed", json!({"type":"response.completed","response":response}));
                ([("content-type", "text/event-stream")], stream).into_response()
            }
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });
    let duplicate = local::install_external_mcp_probe(&native, endpoint);
    let app = open_control_service(&fixture);
    app.bind_mcp_device("real-fixture".into()).unwrap();
    let mut runtime = codex_control_runtime(&fixture, "actual-codex");
    runtime.settings.insert("binary".into(), binary);
    app.execute(
        ClientViewId("mcp-real-test".into()),
        Command::UpsertRuntimeWithExecution {
            runtime,
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let call = |request| {
        app.call_mcp(
            crate::McpCaller::remote("real-test-initiator".into(), Scope::Device),
            request,
        )
    };
    let runtime =
        Reference::new("real-fixture", Object::Runtime("actual-codex".into())).to_string();
    let submit = serde_json::from_value(json!({
        "target":{"runtime_ref":runtime,"cwd":fixture.0.to_string_lossy()},
        "input":{"text":"Ask which color using a native blocking question."},
        "options":{"collaboration_mode":"plan"},
        "idempotency_key":"actual-codex-plan",
    }))
    .unwrap();
    let receipt = call(Request::Submit(submit)).await.unwrap();
    let turn = receipt["turn_ref"].as_str().unwrap().to_owned();
    let question = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = call(Request::Read(Read::new(turn.clone()))).await.unwrap();
            if let Some(question) = state["interactions"][0]["ref"].as_str() {
                assert_eq!(state["interactions"][0]["recipient"], "initiator");
                break question.to_owned();
            }
            assert_eq!(state["state"], "accepted", "{state}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("native Codex question");
    let answer =
        serde_json::from_value(json!({"interaction_ref":question,"answers":{"color":["Blue"]}}))
            .unwrap();
    call(Request::Answer(answer)).await.unwrap();
    let finished = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = call(Request::Read(Read::new(turn.clone()))).await.unwrap();
            if state["state"] != "accepted" {
                break state;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("original Codex turn terminal");
    assert_eq!(finished["state"], "completed", "{finished}");
    assert!(
        observed.load(Ordering::Acquire),
        "model endpoint received the native answer"
    );
    app.close(true).unwrap();
    server.abort();
    assert!(
        !duplicate.exists(),
        "injected Codex also started the external MCP helper"
    );
}
