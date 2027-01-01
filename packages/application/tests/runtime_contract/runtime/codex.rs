use super::*;

fn codex_fork(peer: &mut Peer, result: &Reply) {
    let fork = peer.read("thread/fork");
    assert_eq!(fork["method"], "thread/fork");
    assert_eq!(fork["params"]["threadId"], THREAD);
    assert_eq!(fork["params"]["lastTurnId"], "resumed");
    assert!(fork["params"].get("beforeTurnId").is_none());
    peer.root.write(
        "fork-cutoff",
        fork["params"]["lastTurnId"].as_str().unwrap(),
    );
    hold_history(peer, result, &fork);
    let child = FORK;
    peer.native(json!({"id":fork["id"],"result":{"thread":{"id":child}}}));
    peer.expect_eof();
    assert!(peer.requests("thread/revert").is_empty());
    peer.id = format!("{RUNTIME_ID}:{child}");
}

pub(crate) const CODEX: Runtime = Runtime {
    restart: super::super::lifecycle::Restart::Native {
        handler: "codex",
        continue_text: "",
        setup: |_| {},
    },
    name: "codex",
    reconnect: super::super::reconnect::CODEX_RECOVERY,
    maintenance: Some(super::super::compaction::CODEX_PLAN),
    background: Some(super::super::background::CHILDREN),
    settings: super::super::settings::Settings {
        relaunch: None,
        effort: Some("high"),
        permission: Some("read-only"),
        background: Some(|peer, start| {
            if start {
                peer.native(json!({"method":"thread/started","params":{"thread":{"id":"child-a","parentThreadId":THREAD}}}));
                peer.native(json!({"method":"thread/status/changed","params":{"threadId":"child-a","status":{"type":"active","activeFlags":[]}}}));
                peer.native(json!({"method":"turn/started","params":{"threadId":"child-a","turn":{"id":"child-turn"}}}));
            } else {
                peer.native(json!({"method":"turn/completed","params":{"threadId":"child-a","turn":{"id":"child-turn","status":"completed"}}}));
            }
        }),
        configure: None,
        check: |request| {
            let params = &request["params"];
            assert_eq!(params["threadId"], THREAD);
            assert_eq!(params["model"], "next-model");
            assert_eq!(params["effort"], "high");
            assert_eq!(params["sandboxPolicy"]["type"], "readOnly");
        },
        late_echo: |peer, first| peer.native((CODEX.frames)(Signal::Echo, first).pop().unwrap()),
    },
    history: History {
        window: Some(super::super::history_window::Window {
            native: THREAD,
            configure: |config| {
                let fixture = &mut config["fixture"];
                fixture["window"] = json!(true);
                fixture["onRequest"] = json!("codex");
                fixture["bootstrap"]["thread/read"]["thread"]["historyMode"] = json!("paginated");
                fixture["bootstrap"]["thread/resume"]["thread"]["historyMode"] = json!("paginated");
                fixture["bootstrap"]["thread/list"]["data"] =
                    json!([fixture["bootstrap"]["thread/read"]["thread"].clone()]);
            },
            cold_reply: |peer| {
                let request = peer.read("held native history read");
                assert_eq!(request["method"], "thread/read");
                assert_eq!(request["params"]["threadId"], THREAD);
                let config: Value = serde_json::from_str(&peer.root.read("peer.json")).unwrap();
                json!({"id":request["id"],"result": config["fixture"]["bootstrap"]["thread/read"]})
            },
            echo: |request| format!("user-{}", request["id"]),
            fixture_turn: |index, text| {
                json!({"id":format!("old-turn-{index}"),"status":"completed","items":[
                    {"id":format!("old-user-{index}"),"type":"userMessage",
                     "content":[{"type":"text","text":text}]}]})
            },
            late_echo: |peer, text| {
                peer.native(json!({"method":"item/completed","params":{
                "threadId":THREAD,"turnId":"old-turn-0","item":{"id":"old-user-0","type":"userMessage",
                "content":[{"type":"text","text":text}]}}}))
            },
        }),
        fork: Some(codex_fork),
        replacement: |peer, text| peer.prompt(text),
        seed: |peer| {
            let root = &peer.root;
            let mut turns: Vec<_> = ["first", "selected", "later"].iter().enumerate()
                .map(|(i, text)| {
                    json!({"id":text,"status":"completed","items":[
                        {"id":format!("u{i}"),"type":"userMessage","content":[{"type":"text","text":text}]},
                        {"id":format!("a{i}"),"type":"agentMessage","text":"reply"}]})
                }).collect();
            // One visible answer spans an interrupted attempt and an input-free retry.
            turns[0]["status"] = json!("interrupted");
            let answer = turns[0]["items"].as_array_mut().unwrap().pop().unwrap();
            turns.insert(
                1,
                json!({"id":"resumed","status":"completed","items":[answer]}),
            );
            root.write("history", json!(turns).to_string());
            THREAD.into()
        },
        no_writes: |peer| {
            assert!(
                ["thread/revert", "thread/fork", "thread/start", "turn/start"]
                    .iter()
                    .all(|method| peer.requests(method).is_empty())
            )
        },
        confirm: Some(|peer, result| {
            let request = peer.read("thread/revert");
            assert_eq!(request["method"], "thread/revert");
            assert_eq!(request["params"]["beforeTurnId"], "selected");
            assert_eq!(request["params"]["threadId"], THREAD);
            hold_history(peer, result, &request);
            let other = format!("{RUNTIME_ID}:{OTHER_THREAD}");
            let basis = peer.begin_as(
                "other-session",
                Command::ReadComposerTargetBasis {
                    request: velune_application_api::ComposerTargetRequest {
                        runtime_id: RUNTIME_ID.into(),
                        conversation_id: Some(other),
                    },
                    choices: None,
                },
            );
            assert!(
                matches!(
                    super::super::response(basis).unwrap(),
                    super::super::Response::ReadComposerTargetBasis(_)
                ),
                "C15 another session must remain readable while waiting for native edit"
            );
            super::super::input::pending(result);
            peer.native(json!({"id":request["id"],"result":{"thread":{"id":THREAD}}}));
        }),
    },
    next: || model(Some("openai"), "next-model"),
    steer: Some(Steer {
        effort: Some("high"),
        prompts: 1,
        method: "turn/steer",
        permission: None,
        prepare: |_| {},
        check: |first, request| {
            let params = &request["params"];
            assert_eq!(params["expectedTurnId"], format!("turn-{}", first["id"]));
            assert_eq!(params["threadId"], THREAD);
            assert_eq!(params["input"][0]["text"], "insert");
            assert!(params["effort"].is_null() && params["model"].is_null());
        },
        reply: |peer, request, accept| {
            peer.native(if accept {
                json!({"id":request["id"],"result":{}})
            } else {
                reject(&request["id"])
            });
            if accept {
                for item in [
                    json!({"id":"progress","type":"agentMessage","phase":"commentary","text":"working"}),
                    json!({"id":"steer","type":"userMessage","content":request["params"]["input"]}),
                ] {
                    peer.native(json!({"method":"item/completed","params":{
                        "threadId":THREAD,"turnId":request["params"]["expectedTurnId"],"item":item
                    }}));
                }
            }
        },
    }),
    gates: &[
        "thread/compact/start",
        "turn/steer",
        "thread/revert",
        "thread/fork",
        "thread/backgroundTerminals/terminate",
    ],
    draft: None,
    creation: "thread/start",
    identity: |_, request| {
        assert_eq!(request["params"]["threadId"], THREAD);
        THREAD.into()
    },
    kind: RuntimeKind::Codex166,
    version: "codex-cli 0.166.0",
    prompt: "turn/start",
    text: "/params/input/0/text",
    stop: &["turn/interrupt"],
    existing: None,
    server_queue: None,
    inspect_pending: true,
    can_cancel_while_stopping: false,
    reject_model: None,
    register: |_, mut runtime, execution| {
        runtime
            .settings
            .insert("nodeBinary".into(), "/synthetic/unused-node".into());
        Command::UpsertRuntimeWithExecution { runtime, execution }
    },
    envelope: || json!({}),
    selection: || {
        Some(ModelSelection::Native {
            provider_id: Some("openai".into()),
            model_id: "synthetic-native".into(),
        })
    },
    fixture: |cwd| {
        let thread = json!({"id":THREAD,"cwd":cwd,"modelProvider":"openai","name":"Synthetic",
            "historyMode":"legacy","status":{"type":"idle"},"turns":[]});
        json!({"onFrame":"record_codex","history":"codex","fork":FORK,"other":OTHER_THREAD,"bootstrap":{
            "initialize":{},
            "config/read":{"config":{"model_provider":"openai","model":"synthetic-native"}},
            "thread/start":{"thread":thread},
            "thread/resume":{"thread":thread},
            "thread/read":{"thread":thread},
            "thread/list":{"data":[],"nextCursor":null},
            "thread/backgroundTerminals/list":{"data":[]},
            "model/list":{"data":[],"nextCursor":null},
        }})
    },
    fence: rpc_fence,
    before_stop: |_| {},
    finish: |_| {},
    frames: |signal, request| {
        let id = &request["id"];
        let thread = &request["params"]["threadId"];
        let turn = format!("turn-{id}");
        let notification = |method, params| json!({"method":method,"params":params});
        let terminal = |status| {
            notification(
                "turn/completed",
                json!({"threadId":thread,"turn":{"id":turn,"status":status}}),
            )
        };
        match signal {
            Signal::Unrelated => vec![json!({"id":10_000 + id.as_u64().unwrap(),
                "error":{"code":-32602,"message":"unrelated request"}})],
            Signal::Accepted => vec![json!({"id":id,"result":{"turn":{"id":turn}}})],
            Signal::Echo => vec![
                notification(
                    "turn/started",
                    json!({"threadId":thread,"turn":{"id":turn}}),
                ),
                notification(
                    "item/completed",
                    json!({"threadId":thread,"turnId":turn,
                    "item":{"id":format!("user-{id}"),"type":"userMessage","content":request["params"]["input"]}}),
                ),
            ],
            Signal::Rejected => vec![reject(id)],
            Signal::Completed => vec![terminal("completed")],
            Signal::Cancelled => vec![terminal("interrupted")],
            Signal::NonSuccess => vec![notification(
                "thread/status/changed",
                json!({"threadId":thread,"status":{"type":"idle"}}),
            )],
            Signal::StopAccepted => vec![json!({"id":id,"result":{}})],
        }
    },
};
