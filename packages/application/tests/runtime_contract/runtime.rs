use super::{Peer, RUNTIME_ID, Reply};
use serde_json::{Value, json};
use std::path::Path;
use velune_application::{
    AcpLaunch, Command, ModelSelection, RuntimeExecution, config::RuntimeInstance,
    conversation::RuntimeKind,
};
use velune_test_support::TempRoot;

pub(super) const THREAD: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
const FORK: &str = "abcdabcd-1abc-4abc-8abc-abcdabcdabcd";
pub(super) const OTHER_THREAD: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
pub(super) const FENCE: &str = "contract-fence";

#[derive(Clone, Copy)]
pub(super) enum Signal {
    Unrelated,
    Accepted,
    Echo,
    Rejected,
    Completed,
    NonSuccess,
    StopAccepted,
    Cancelled,
}

pub(super) struct ServerQueue {
    pub promote: fn(&mut Peer, &Value, &Value, Reply),
    pub submit: fn(&mut Peer, &str) -> (Value, Reply),
    pub enqueue: fn(&mut Peer, &str) -> String,
    pub steers: fn(&mut Peer),
    pub fifo: fn(Peer, &Value),
}

pub(super) struct Steer {
    pub effort: Option<&'static str>,
    pub prompts: usize,
    pub method: &'static str,
    pub check: fn(&Value, &Value),
    pub reply: fn(&mut Peer, &Value, bool),
    pub permission: Option<&'static str>,
    pub prepare: fn(&mut Peer),
}

pub(super) struct History {
    pub window: Option<super::history_window::Window>,
    pub seed: fn(&Peer) -> String,
    pub replacement: fn(&mut Peer, &str) -> Value,
    pub no_writes: fn(&Peer),
    pub fork: Option<fn(&mut Peer, &Reply)>,
    pub confirm: Option<fn(&mut Peer, &Reply)>,
}

pub(super) struct Runtime {
    pub restart: super::lifecycle::Restart,
    pub reconnect: super::reconnect::Reconnect,
    pub maintenance: Option<super::compaction::Maintenance>,
    pub background: Option<super::background::Work>,
    pub settings: super::settings::Settings,
    pub history: History,
    pub steer: Option<Steer>,
    pub next: fn() -> ModelSelection,
    pub gates: &'static [&'static str],
    pub creation: &'static str,
    pub identity: fn(&Peer, &Value) -> String,
    pub draft: Option<&'static str>,
    pub name: &'static str,
    pub kind: RuntimeKind,
    pub version: &'static str,
    pub prompt: &'static str,
    pub text: &'static str,
    pub stop: &'static [&'static str],
    pub can_cancel_while_stopping: bool,
    pub existing: Option<&'static str>,
    pub server_queue: Option<&'static ServerQueue>,
    pub inspect_pending: bool,
    pub reject_model: Option<&'static str>,
    pub register: fn(&TempRoot, RuntimeInstance, RuntimeExecution) -> Command,
    pub envelope: fn() -> Value,
    pub selection: fn() -> Option<ModelSelection>,
    pub fixture: fn(&Path) -> Value,
    pub fence: fn(&mut Peer),
    pub before_stop: fn(&mut Peer),
    pub finish: fn(&mut Peer),
    pub frames: fn(Signal, &Value) -> Vec<Value>,
}

pub(super) fn model(provider: Option<&str>, name: &str) -> ModelSelection {
    ModelSelection::Native {
        provider_id: provider.map(str::to_owned),
        model_id: name.into(),
    }
}

fn rpc_fence(peer: &mut Peer) {
    peer.native(json!({"id":FENCE,"method":"contract/fence","params":{}}));
}

fn hold_history(peer: &mut Peer, result: &Reply, request: &Value) {
    peer.signal(Signal::Unrelated, request);
    peer.native(json!({"marker":true,"id":FENCE}));
    assert_eq!(peer.read(FENCE)["id"], FENCE);
    super::input::pending(result);
}

#[path = "runtime/codex.rs"]
mod codex;
pub(super) use codex::CODEX;

fn catalog(model: &str) -> Value {
    json!([{"id":"opaque/model-id","name":"Model","type":"select","category":"model","currentValue":model,
        "options":[{"value":"model","name":"Initial"},{"value":"next-model","name":"Next"}]}])
}

pub(super) const ACP: Runtime = Runtime {
    restart: super::lifecycle::Restart::Unsupported,
    name: "acp",
    reconnect: super::reconnect::ACP_RESUME,
    maintenance: None,
    background: None,
    settings: super::settings::Settings {
        relaunch: None,
        effort: None,
        permission: None,
        background: None,
        configure: Some(|peer, accept| {
            let setting = peer.read("model");
            assert_eq!(setting["method"], "session/set_config_option");
            assert_eq!(setting["params"]["configId"], "opaque/model-id");
            assert_eq!(setting["params"]["sessionId"], "session");
            assert_eq!(setting["params"]["value"], "next-model");
            peer.native(json!({"id":setting["id"],"result":{"configOptions":catalog(if accept {"next-model"}else{"model"})}}));
        }),
        check: |request| assert_eq!(request["params"]["sessionId"], "session"),
        late_echo: |peer, first| peer.signal(Signal::Completed, first),
    },
    history: History {
        window: None,
        fork: None,
        replacement: |peer, text| {
            let request = peer.read(text);
            assert_eq!(request["method"], "session/prompt");
            assert_eq!(request["params"]["sessionId"], "rebuilt");
            let raw = request["params"]["prompt"][0]["text"].as_str().unwrap();
            let payload: Value = serde_json::from_str(raw.lines().nth(1).unwrap()).unwrap();
            assert_eq!(payload["request"], text);
            assert_eq!(payload["history"].as_array().unwrap().len(), 2);
            assert_eq!(payload["history"][0]["blocks"][0]["text"], "first");
            request
        },
        seed: |peer| {
            let root = &peer.root;
            root.write("history", json!(["first", "selected", "later"]).to_string());
            "session".into()
        },
        no_writes: |peer| {
            assert!(
                peer.requests("session/new").is_empty()
                    && peer.requests("session/prompt").is_empty()
            )
        },
        confirm: Some(|peer, result| {
            let request = peer.read("session/new");
            assert_eq!(request["method"], "session/new");
            hold_history(peer, result, &request);
            if peer.root.exists("observe-held-edit") {
                super::response(peer.begin_as("separate-view", Command::ReadComposerOwner))
                    .expect("another client can read while the ACP rebuild is held");
                super::input::pending(result);
            }
            peer.native(
                json!({"id":request["id"],"result":{"sessionId":"rebuilt","configOptions":[]}}),
            );
        }),
    },
    next: || model(None, "next-model"),
    steer: None,
    gates: &["session/set_config_option"],
    draft: None,
    creation: "session/new",
    identity: |_, request| {
        assert_eq!(request["params"]["sessionId"], "session");
        "session".into()
    },
    kind: RuntimeKind::Acp,
    version: "synthetic-acp",
    prompt: "session/prompt",
    text: "/params/prompt/0/text",
    stop: &["session/cancel"],
    existing: None,
    server_queue: None,
    inspect_pending: true,
    can_cancel_while_stopping: true,
    reject_model: None,
    register: |_, runtime, execution| Command::UpsertAcpRuntime {
        runtime,
        execution,
        launch: AcpLaunch::default(),
    },
    envelope: || json!({"jsonrpc":"2.0"}),
    selection: || None,
    fixture: |cwd| {
        json!({"history":"acp","onRequest":"acp","bootstrap":{
            "initialize":{"protocolVersion":1,"agentCapabilities":{
                "loadSession":true,"sessionCapabilities":{"list":{},"resume":{}},"mcpCapabilities":{"http":true}}},
            "session/list":{"sessions":[{"sessionId":"session","cwd":cwd,"title":"Session"}]},
            "session/new":{"sessionId":"session","configOptions":catalog("model")},
            "session/resume":{"sessionId":"session","configOptions":catalog("model")},
        }})
    },
    fence: rpc_fence,
    before_stop: |_| {},
    finish: |_| {},
    frames: |signal, request| {
        let id = &request["id"];
        let update = |session| {
            json!({"method":"session/update","params":{"sessionId":session,"update":{
                "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"partial output"}}}})
        };
        let terminal = |reason| json!({"id":id,"result":{"stopReason":reason}});
        match signal {
            Signal::Unrelated => vec![
                json!({"id":10_000 + id.as_u64().unwrap(),
                    "error":{"code":-32602,"message":"unrelated request"}}),
                update("other-session"),
            ],
            Signal::Accepted => vec![update(request["params"]["sessionId"].as_str().unwrap())],
            Signal::Echo => vec![],
            Signal::Rejected => vec![reject(id)],
            Signal::Completed => vec![terminal("end_turn")],
            Signal::NonSuccess => vec![terminal("max_tokens")],
            Signal::Cancelled => vec![terminal("cancelled")],
            Signal::StopAccepted => vec![],
        }
    },
};

fn reject(id: &Value) -> Value {
    json!({"id":id,"error":{"code":-32602,"message":"input explicitly rejected"}})
}

pub(super) const CLAUDE: Runtime = Runtime {
    restart: super::lifecycle::Restart::Native {
        handler: "claude",
        continue_text: "",
        setup: |_| {},
    },
    name: "claude",
    reconnect: super::reconnect::CLAUDE_RECOVERY,
    maintenance: Some(super::compaction::CLAUDE_PLAN),
    background: Some(super::background::TASKS),
    settings: super::settings::Settings {
        relaunch: Some(|peer| {
            // None follows the current model. Change a genuine launch setting.
            let selection = (CLAUDE.next)();
            peer.execute(Command::SetRuntimeModelAutoCompaction {
                runtime_id: RUNTIME_ID.into(),
                model: selection.clone(),
                setting: Some(velune_conversation::AutoCompactionSetting::Claude {
                    window_tokens: 700_000,
                }),
            })
            .unwrap();
            peer.add("launch settings change", "default", Some(selection))
        }),
        effort: Some("high"),
        permission: Some("acceptEdits"),
        background: Some(|peer, start| {
            if start {
                (CLAUDE.before_stop)(peer)
            } else {
                peer.native(json!({"type":"system","subtype":"task_updated","task_id":"shell","run_id":"run","patch":{"status":"completed"}}));
            }
        }),
        configure: Some(|peer, accept| {
            let setting = peer.read("model");
            assert_eq!(setting["request"]["model"], "haiku");
            if !accept {
                return peer.signal(Signal::Rejected, &setting);
            }
            let ack = |request: &Value, data: Value| json!({"type":"control_response","response":{"subtype":"success","request_id":request["request_id"],"response":data}});
            peer.native(ack(&setting, json!({"model":"haiku"})));
            let apply = peer.read("apply_flag_settings");
            assert_eq!(apply["request"]["settings"]["effortLevel"], "high");
            peer.native(ack(&apply, json!({})));
            let get = peer.read("get_settings");
            assert_eq!(get["method"], "get_settings");
            peer.native(ack(
                &get,
                json!({"effective":{"effortLevel":"high"},"applied":{"effort":"high"}}),
            ));
            let mode = peer.read("set_permission_mode");
            assert_eq!(mode["request"]["mode"], "acceptEdits");
            peer.native(ack(&mode, json!({"mode":"acceptEdits"})));
        }),
        check: |_| {},
        late_echo: |peer, first| peer.native((CLAUDE.frames)(Signal::Completed, first).remove(0)),
    },
    history: History {
        window: None,
        fork: None,
        replacement: |peer, text| peer.prompt(text),
        seed: |peer| {
            let root = &peer.root;
            let mut parent = None;
            let mut records = String::new();
            for (i, text) in ["first", "reply", "selected", "discard", "later", "end"]
                .iter()
                .enumerate()
            {
                let role = if i % 2 == 0 { "user" } else { "assistant" };
                let id = format!("00000000-0000-4000-8000-{i:012}");
                let entry = json!({"type":role,"uuid":id,"parentUuid":parent,"sessionId":THREAD,"cwd":root.path(),"timestamp":"2026-11-01T00:00:00Z",
                    "message":{"role":role,"id":format!("api-{i}"),"stop_reason":"end_turn","content":[{"type":"text","text":text}]}});
                records.push_str(&format!("{entry}\n"));
                parent = Some(id);
            }
            let velune_application::Response::ReadRuntimeHomeDirectory(Some(home)) = peer
                .execute(Command::ReadRuntimeHomeDirectory {
                    runtime_id: RUNTIME_ID.into(),
                })
                .unwrap()
            else {
                panic!("managed HOME")
            };
            assert!(Path::new(&home).starts_with(root.path()));
            root.write(
                format!("{home}/.claude/projects/synthetic/{THREAD}.jsonl"),
                records,
            );
            THREAD.into()
        },
        no_writes: |peer| {
            assert!(peer.requests("user").is_empty() && peer.requests("--session-id").is_empty())
        },
        confirm: Some(|peer, result| {
            let init = peer.read("resume");
            assert!(
                init["argv"]
                    .as_array()
                    .unwrap()
                    .windows(2)
                    .any(|args| args[0] == "--resume-session-at"
                        && args[1] == "00000000-0000-4000-8000-000000000001")
            );
            super::input::pending(result);
            peer.signal(Signal::StopAccepted, &init);
        }),
    },
    next: || model(None, "haiku"),
    steer: Some(Steer {
        effort: Some("high"),
        prompts: 2,
        method: "set_permission_mode",
        permission: Some("bypassPermissions"),
        prepare: |peer| {
            peer.native(
                json!({"type":"control_request","request_id":"permission","request":{
                "subtype":"can_use_tool","tool_name":"Bash","input":{"command":"synthetic"}}}),
            );
            peer.snapshot_when("tool approval", |s| !s.pending_interactions.is_empty());
        },
        check: |_, request| assert_eq!(request["request"]["mode"], "bypassPermissions"),
        reply: |peer, request, accept| {
            peer.signal(
                if accept {
                    Signal::StopAccepted
                } else {
                    Signal::Rejected
                },
                request,
            );
            if accept {
                let insert = peer.prompt("insert");
                assert_eq!(insert["session_id"], peer.requests("user")[0]["session_id"]);
            }
        },
    }),
    gates: &[
        "set_model",
        "apply_flag_settings",
        "get_settings",
        "set_permission_mode",
    ],
    draft: None,
    creation: "--session-id",
    identity: |_, request| {
        let session = request["session_id"].as_str().unwrap();
        assert!(
            request["argv"]
                .as_array()
                .unwrap()
                .windows(2)
                .any(|args| args[0] == "--session-id" && args[1] == session)
        );
        session.into()
    },
    kind: RuntimeKind::ClaudeCode,
    version: "2.1.327 (Claude Code)",
    prompt: "user",
    text: "/message/content/0/text",
    stop: &["interrupt", "stop_task"],
    existing: None,
    server_queue: None,
    inspect_pending: true,
    can_cancel_while_stopping: false,
    // stream-json has no rejection receipt for a written user frame.
    reject_model: Some("haiku"),
    register: |_, runtime, execution| Command::UpsertRuntimeWithExecution { runtime, execution },
    envelope: || json!({}),
    selection: || None,
    fixture: |_| json!({"handler":"claude","onRequest":"claude","onFrame":"record_claude"}),
    fence: |peer| {
        peer.native(json!({
            "type":"control_request","request_id":FENCE,"request":{"subtype":"contract/fence"}
        }))
    },
    before_stop: |peer| {
        peer.native(json!({"type":"system","subtype":"task_started",
                "task_id":"shell","run_id":"run","task_type":"local_bash","description":"shell"}));
        peer.fence();
    },
    finish: |peer| {
        if peer.wire.is_some() {
            // Keep the live process until the last foreground result has been observed.
            peer.native(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
            peer.expect_eof();
        }
    },
    frames: |signal, request| {
        let id = &request["uuid"];
        let session = &request["session_id"];
        let lifecycle = |uuid: &Value, state| {
            json!({"type":"command_lifecycle","state":state,
            "session_id":session,"command_uuid":uuid})
        };
        let result = json!({"type":"result","subtype":"success","session_id":session,
            "is_error":false,"user_message_uuid":id});

        match signal {
            Signal::Unrelated if request["type"] == "control_request" => vec![
                json!({"type":"control_response","response":{"subtype":"success","request_id":THREAD}}),
            ],
            // Claude's own `queued` receipt for the request settles the send; frames for
            // other commands never do.
            Signal::Unrelated => vec![
                lifecycle(&json!(THREAD), "queued"),
                lifecycle(&json!(THREAD), "started"),
            ],
            Signal::Accepted => vec![
                lifecycle(id, "queued"),
                json!({"type":"system","subtype":"session_state_changed","state":"running"}),
                lifecycle(id, "started"),
            ],
            Signal::Echo => vec![],
            Signal::Rejected => vec![json!({"type":"control_response","response":{
                "subtype":"error","request_id":request["request_id"],"error":"model rejected"}})],
            Signal::Completed => vec![result, lifecycle(id, "completed")],
            Signal::NonSuccess => vec![
                json!({"type":"result","subtype":"success","session_id":session,"user_message_uuid":THREAD}),
                lifecycle(id, "completed"),
                json!({"type":"result","subtype":"error_during_execution","session_id":session,
                    "user_message_uuids":[THREAD,id],"is_error":true,"result":"model failed"}),
            ],
            Signal::StopAccepted => {
                if request["method"] == "stop_task" {
                    assert_eq!(request["request"]["task_id"], "shell");
                }
                vec![json!({"type":"control_response","response":{
                    "subtype":"success","request_id":request["request_id"],"response":{}}})]
            }
            Signal::Cancelled => {
                let mut cancelled = result;
                cancelled["terminal_reason"] = json!("aborted_streaming");
                vec![
                    json!({"type":"system","subtype":"task_updated","task_id":"shell","run_id":"run","patch":{"status":"killed"}}),
                    cancelled,
                    lifecycle(id, "completed"),
                ]
            }
        }
    },
};

pub(super) const PI: Runtime = Runtime {
    restart: super::lifecycle::Restart::Native {
        handler: "pi_rpc",
        continue_text: "continue",
        setup: |root| {
            std::fs::copy(root.join("native.py"), root.join("pi_sessions.mjs")).unwrap();
        },
    },
    name: "pi",
    reconnect: super::reconnect::PI_RECOVERY,
    maintenance: Some(super::compaction::PI_PLAN),
    background: Some(super::background::HOST),
    settings: super::settings::Settings {
        relaunch: None,
        effort: Some("low"),
        permission: None,
        background: Some(|peer, start| {
            let tasks = if start {
                json!([{"id":"one","kind":"shell","description":"shell","status":"running","canStop":true,"canReadOutput":true}])
            } else {
                json!([])
            };
            let data = json!({"version":1,"kind":"snapshot","tasks":tasks,"parentSessionFile":peer.root.join("pi-session.jsonl"),
                "stopTargets":{"taskIds":if start {vec!["one"]} else {vec![]},"childRunIds":[]}});
            peer.root.write("background", data.to_string());
            peer.native(json!({"type":"extension_ui_request","method":"setStatus","statusKey":"velune.background-work-v1","statusText":data.to_string()}));
        }),
        configure: Some(|peer, accept| {
            let setting = peer.read("model");
            assert_eq!(setting["method"], "set_model");
            assert_eq!(setting["provider"], "synthetic");
            assert_eq!(setting["modelId"], "beta");
            peer.native(
                json!({"type":"response","id":setting["id"],"command":"set_model","success":true,
                "data":{"provider":"synthetic","id":if accept {"beta"} else {"alpha"}}}),
            );
            if accept {
                let effort = peer.read("thinking level");
                assert_eq!(effort["method"], "set_thinking_level");
                assert_eq!(effort["level"], "low");
                peer.native(json!({"type":"response","id":effort["id"],"command":"set_thinking_level","success":true,"data":{}}));
            }
        }),
        check: |_| {},
        late_echo: |peer, first| peer.signal(Signal::Accepted, first),
    },
    history: History {
        window: None,
        fork: None,
        replacement: |peer, text| peer.prompt(text),
        seed: |peer| {
            let root = &peer.root;
            let mut records = root.read("edit.jsonl");
            let mut history: Value = serde_json::from_str(&root.read("edit-history.json")).unwrap();
            history["messages"]
                .as_array_mut()
                .unwrap()
                .push(json!({"id":"pi:synthetic:later:0","role":"user","content":"later"}));
            for message in history["messages"].as_array().unwrap() {
                records.push_str(&format!(
                    "{}\n",
                    json!({"type":"message","message":message})
                ));
            }
            root.write("edit-history.json", history.to_string());
            root.write("edit.jsonl", records).display().to_string()
        },
        no_writes: |peer| {
            assert!(peer.requests("prompt").is_empty() && !peer.root.exists("fork-count"))
        },
        confirm: Some(|peer, result| {
            let request = peer.read("rewind");
            assert_eq!(request["message"], "/velune-rewind edited-user");
            hold_history(peer, result, &request);
            peer.native(json!({"type":"extension_ui_request","method":"setStatus","statusKey":"velune.rewind","statusText":json!({"entryId":"edited-user"}).to_string()}));
            peer.native(json!({"type":"response","id":request["id"],"command":"prompt","success":true,"data":{"disposition":"handled"}}));
        }),
    },
    next: || model(Some("synthetic"), "beta"),
    steer: Some(Steer {
        effort: None,
        prompts: 1,
        method: "steer",
        permission: None,
        prepare: |_| {},
        check: |_, request| {
            assert_eq!(request["message"], "insert");
            assert!(request["thinkingLevel"].is_null() && request["modelId"].is_null());
        },
        reply: |peer, request, accept| {
            peer.native(json!({"type":"response","id":request["id"],"command":"steer","success":accept,"error":(!accept).then_some("steer rejected")}))
        },
    }),
    gates: &[
        "compact",
        "new_session",
        "steer",
        "set_model",
        "set_thinking_level",
    ],
    draft: None,
    creation: "get_state",
    identity: |peer, request| {
        let path = peer.root.join("pi-session.jsonl");
        assert_eq!(peer.requests("get_state")[0]["pid"], request["pid"]);
        assert!(
            !path.exists(),
            "Pi must reserve the identity before persistence"
        );
        path.display().to_string()
    },
    kind: RuntimeKind::Pi,
    version: "1.4.0",
    prompt: "prompt",
    text: "/message",
    stop: &["clear_queue", "abort"],
    existing: None,
    server_queue: None,
    inspect_pending: true,
    can_cancel_while_stopping: false,
    reject_model: None,
    register: |root, mut runtime, execution| {
        velune_test_support::write_pi_fixture(root, "none", false);
        std::fs::copy(root.join("peer.py"), root.join("pi_rpc.mjs")).unwrap();
        for (key, path) in [("binary", "pi"), ("nodeBinary", "node"), ("sessionDir", "")] {
            runtime
                .settings
                .insert(key.into(), root.join(path).display().to_string());
        }
        Command::UpsertRuntimeWithExecution { runtime, execution }
    },
    envelope: || json!({}),
    selection: || None,
    fixture: |_| {
        json!({"handler":"pi_rpc","onFrame":"record_pi_message",
        "onRequest":"pi"})
    },
    fence: |peer| {
        peer.native(json!({"type":"extension_ui_request","method":"confirm","id":FENCE}));
        peer.snapshot_when("Pi received the marker dialog", |snapshot| {
            snapshot
                .pending_interactions
                .iter()
                .any(|item| item.id == FENCE)
        });
        peer.execute(Command::ReplyRuntimeInteraction {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: peer.id.clone(),
            interaction_id: FENCE.into(),
            reply: velune_conversation::RuntimeInteractionReply::Cancel,
        })
        .unwrap();
    },
    before_stop: |_| {},
    finish: |peer| {
        // agent_settled starts one last background-work query.
        peer.snapshot_when("Pi finished refreshing background work", |_| {
            peer.app.shutdown_impact().unwrap().stopping_work_count == 0
        });
    },
    frames: |signal, request| {
        let id = &request["id"];
        let response = json!({"type":"response","id":id,"command":request["type"],"success":true});
        let message = |role, content: &Value| json!({"id":format!("{role}-{id}"),"role":role,"content":content});
        match signal {
            Signal::Unrelated => vec![
                json!({"type":"response","id":"unrelated","command":"prompt",
                "success":true,"data":{"disposition":"started"}}),
            ],
            Signal::Accepted => {
                let mut accepted = response;
                accepted["data"] = json!({"disposition":"started"});
                vec![accepted]
            }
            Signal::Echo => {
                let user = message("user", &request["message"]);
                vec![
                    json!({"type":"agent_start"}),
                    json!({"type":"message_start","message":user}),
                    json!({"type":"message_end","message":user}),
                ]
            }
            Signal::Rejected => vec![json!({"type":"response","id":id,"command":"prompt",
                "success":false,"error":"prompt rejected"})],
            Signal::Completed => {
                let mut reply = message("assistant", &json!("synthetic answer"));
                reply["stopReason"] = json!("stop");
                vec![
                    json!({"type":"message_start","message":reply}),
                    json!({"type":"message_end","message":reply}),
                    json!({"type":"agent_settled"}),
                ]
            }
            Signal::NonSuccess => vec![json!({"type":"agent_settled"})],
            Signal::StopAccepted => vec![response],
            Signal::Cancelled => vec![json!({"type":"agent_settled","aborted":true})],
        }
    },
};
