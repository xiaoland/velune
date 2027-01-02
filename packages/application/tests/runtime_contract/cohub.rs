use super::*;
use velune_application::conversation::RuntimeKind;

#[path = "cohub/steering.rs"]
mod steering;

const NATIVE: &str = "space/empty";

cases!(
    COHUB,
    FAILED,
    c04_rejected_prompt_is_not_delivered,
    c05_failed_turn_keeps_server_queue
);

pub(super) const COHUB: Runtime = Runtime {
    restart: lifecycle::Restart::Detached(restart_detached),
    name: "cohub",
    reconnect: reconnect::Reconnect::Cloud(reconnect_pending_steers),
    background: None,
    maintenance: None,
    settings: settings::Settings {
        effort: Some("high"),
        permission: None,
        background: None,
        configure: None,
        relaunch: None,
        check: |request| {
            assert_eq!(request["model"], "synthetic-model");
            assert_eq!(request["effort"], "high");
        },
        late_echo: |_, _| {},
    },
    history: runtime::History {
        window: None,
        replacement: |peer, text| peer.prompt(text),
        seed: |peer| {
            let root = &peer.root;
            let messages = ["first", "selected", "later"].map(|text| user(text, &json!(text)));
            root.write(
                "published",
                json!({"nativeId":NATIVE,"messages":messages}).to_string(),
            );
            NATIVE.into()
        },
        no_writes: |peer| {
            assert!(peer.requests("send").is_empty());
            assert!(!peer.root.read("history-calls").contains("fork"));
        },
        confirm: None,
        fork: None,
    },
    next: || runtime::model(None, "synthetic-model"),
    steer: None,
    gates: &["steer", "steer_turn", "cancel_turn"],
    draft: Some("draft"),
    creation: "init",
    identity: |peer, _| {
        assert!(peer.requests("init")[0]["nativeId"].is_null());
        NATIVE.into()
    },
    kind: RuntimeKind::Cohub,
    version: "10.39.0",
    existing: Some(NATIVE),
    server_queue: Some(&runtime::ServerQueue {
        submit,
        enqueue: |peer, text| enqueue(peer, text, "z7", &[queued("z7", text)]),
        fifo: server_fifo,
        steers: pending_steers,
        promote: promote_configured,
    }),
    inspect_pending: false, // See c02_owner_progress_while_waiting_for_prompt.
    prompt: "send",
    text: "/text",
    stop: &["cancel"],
    can_cancel_while_stopping: true,
    reject_model: None,
    register: |root, mut runtime, _| {
        root.write(
            "cohub_history.mjs",
            include_str!("../../../test-support/fixtures/runtime_contract/cohub_history.py"),
        );
        root.write(
            "native.py",
            include_str!("../../../test-support/fixtures/cohub/window_rpc.py"),
        );
        std::fs::copy(root.join("peer.py"), root.join("cohub_rpc.mjs")).unwrap();
        runtime
            .settings
            .insert("nodeBinary".into(), "/usr/bin/python3".into());
        Command::UpsertRuntime { runtime }
    },
    envelope: || json!({}),
    selection: || None,
    fixture: |_| json!({"handler":"cohub","onRequest":"cohub","log":true,"onFrame":"record_snapshot"}),
    // The helper is serial. Flush its output without issuing another RPC.
    fence: |peer| peer.native(json!({"marker":true,"id":FENCE})),
    before_stop: |_| {},
    finish: |_| {},
    frames: |signal, request| {
        let id = &request["id"];
        match signal {
            Signal::Unrelated => {
                vec![json!({"type":"response","id":"previous","ok":false,"error":"stale refusal"})]
            }
            Signal::Accepted => vec![
                running(&request["text"], "running", &[]),
                accepted(request, "front"),
            ],
            Signal::Echo => vec![],
            Signal::Rejected => vec![json!({"type":"response","id":id,"ok":false,
                "code":"prompt_not_sent","error":"Space rejected the prompt"})],
            Signal::StopAccepted => vec![
                running(
                    &json!("foreground"),
                    "abort_requested",
                    &[queued("z7", AFTER_STOP)],
                ),
                json!({"type":"response","id":id,"ok":true,"data":{}}),
            ],
            Signal::Completed => vec![terminal(request, "completed", &[])],
            Signal::NonSuccess => vec![terminal(request, "failed", &[queued("z7", AFTER_FAILURE)])],
            Signal::Cancelled => vec![terminal(request, "cancelled", &[queued("z7", AFTER_STOP)])],
        }
    },
};

fn user(id: &str, text: &Value) -> Value {
    json!({"id":format!("cohub-user:{id}"),"role":"user","completed":true,"blocks":[{"kind":"text","text":text}]})
}

fn running(text: &Value, status: &str, queue: &[Value]) -> Value {
    json!({"type":"event","event":"stream_update","update":{"nativeId":NATIVE,
        "turnId":"front","turnRunning":true,"activeTurnStatus":status,
        "userMessage":user("front", text),"queuedMessages":queue}})
}

fn terminal(request: &Value, outcome: &str, queue: &[Value]) -> Value {
    json!({"type":"event","event":"snapshot","snapshot":{"nativeId":NATIVE,
        "turnRunning":false,"messages":[user("front", &request["text"])],"queuedMessages":queue,
        "executions":{"records":[{"id":"cohub-turn:front","kind":"UserTurn",
            "message_ids":["cohub-user:front"],"outcome":outcome}],
            "current":{"id":"cohub-turn:front","execution_id":"cohub-turn:front","ended":true}}}})
}

fn queued(id: &str, text: &str) -> Value {
    json!({"id":format!("cohub-queued:{id}"),"text":text,"submissionId":submission(text),
        "attachments":[],"steerAvailability":"available"})
}

fn accepted(request: &Value, turn: &str) -> Value {
    json!({"type":"response","id":request["id"],"ok":true,"data":{"turnId":turn,"nativeId":NATIVE,"spaceId":"space","sessionId":"empty","turnRunning":true}})
}

fn submission(text: &str) -> String {
    format!("client-{text}")
}

fn submit(peer: &mut Peer, text: &str) -> (Value, Reply) {
    let result = peer.begin(peer.add(text, &submission(text), None));
    let request = peer.prompt(text);
    assert_eq!(request["clientMessageId"], submission(text));
    peer.foreign_receipt(&request);
    assert!(
        matches!(result.try_recv(), Err(TryRecvError::Empty)),
        "foreign receipt settled queued prompt"
    );
    (request, result)
}

fn enqueue(peer: &mut Peer, text: &str, turn: &str, order: &[Value]) -> String {
    let (request, result) = submit(peer, text);
    peer.native(running(&json!("foreground"), "running", order));
    peer.native(accepted(&request, turn));
    Peer::queued(&submission(text), response(result).unwrap())
}

fn server_fifo(mut peer: Peer, first: &Value) {
    peer.queue("head");
    let order = [
        queued("z7", "head"),
        queued("web", "other client"),
        queued("a3", "tail"),
    ];
    enqueue(&mut peer, "tail", "a3", &order);
    assert_eq!(
        queue_ids(&peer.snapshot().unwrap()),
        ["cohub-queued:z7", "cohub-queued:web", "cohub-queued:a3"]
    );
    let mut promotion = terminal(first, "completed", &order[1..]);
    let snapshot = &mut promotion["snapshot"];
    snapshot["turnRunning"] = json!(true);
    snapshot["turnId"] = json!("z7");
    snapshot["activeTurnStatus"] = json!("running");
    snapshot["userMessage"] = user("z7", &json!("head"));
    peer.native(promotion);
    let promoted = peer.snapshot_when("server promoted the head", first_turn_ended);
    assert_eq!(
        promoted.transcript_turns.last().unwrap().user_message_id,
        "cohub-user:z7"
    );
    assert_eq!(
        queue_ids(&promoted),
        ["cohub-queued:web", "cohub-queued:a3"]
    );
    peer.done();
    let requests: Vec<_> = peer
        .root
        .read("requests")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["text"].clone())
        .collect();
    assert_eq!(
        requests,
        ["foreground", "head", "tail"],
        "server prompts must arrive exactly once in submission order"
    );
}

#[path = "../../../test-support/fixtures/cohub/loopback.rs"]
mod loopback;

fn live_bridge(root: &TempRoot, server: &loopback::MockServer) -> ApplicationService {
    live_bridge_with_node(root, server, &loopback::node_binary())
}

fn live_bridge_with_node(
    root: &TempRoot,
    server: &loopback::MockServer,
    node: &std::path::Path,
) -> ApplicationService {
    use sha2::{Digest, Sha256};

    loopback::stage_synthetic_cohub_sdk(
        root,
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../agent-runtime/resources"),
    );
    let digest = Sha256::digest(server.base_url.as_bytes());
    root.write(
        format!("auth.{digest:x}.json"),
        r#"{"accessToken":"access-token-1"}"#,
    );
    let app = ApplicationService::open(bridge_options(root)).unwrap();
    let execute = |command| app.execute(ClientViewId("bridge".into()), command).unwrap();
    execute(Command::UpsertRuntime {
        runtime: RuntimeInstance {
            id: RUNTIME_ID.into(),
            name: COHUB.name.into(),
            type_id: COHUB.kind,
            enabled: true,
            gateway_id: "default".into(),
            settings: [
                ("nodeBinary".into(), node.display().to_string()),
                ("agentDir".into(), root.display().to_string()),
                ("apiBaseUrl".into(), server.base_url.clone()),
                ("wsUrl".into(), server.ws_url.clone()),
                ("authIssuer".into(), server.base_url.clone()),
            ]
            .into(),
        },
    });
    app
}

fn bridge_options(root: &TempRoot) -> Options {
    Options {
        home_directory: root.join("app"),
        resources_directory: root.path().to_owned(),
    }
}

#[test]
fn cohub_read_only_page_recalls_missing_effort_without_overriding_server_effort() {
    let root = TempRoot::new("cohub-read-only-settings");
    let server = loopback::start_mock_server(&loopback::node_binary());
    server.testing("external");
    server.testing("finish");
    let id = format!("{RUNTIME_ID}:space-home/sess-1");
    let request = |message_id| {
        json!({
            "identity":{"kind":"message","sourceId":id,"messageId":message_id},
            "settings":{"runtimeId":RUNTIME_ID,"effort":"high"}
        })
    };
    root.write(
        "app/turn-requests.json",
        json!({
            "schemaVersion":2,"conversations":[{"conversationID":id,"turns":[
                request("cohub-user:turn-1"),request("cohub-user:external")
            ]}]
        })
        .to_string(),
    );
    let app = live_bridge(&root, &server);
    let Response::ReadConversationHistoryPage(Some(page)) = app
        .execute(
            ClientViewId("read-only-settings".into()),
            Command::ReadConversationHistoryPage {
                runtime_id: RUNTIME_ID.into(),
                conversation_id: id,
                before: None,
                retain: false,
            },
        )
        .unwrap()
    else {
        panic!("expected a read-only Cohub page");
    };
    let effort = |message_id| {
        page.snapshot
            .transcript_turns
            .iter()
            .find(|turn| turn.user_message_id == message_id)
            .unwrap()
            .settings
            .as_ref()
            .and_then(|settings| settings.effort.as_deref())
    };
    assert_eq!(effort("cohub-user:turn-1"), Some("medium"));
    assert_eq!(effort("cohub-user:external"), Some("high"));
    app.close(false).unwrap();
}

fn restart_detached() {
    let root = TempRoot::new("cohub-restart");
    let server = loopback::start_mock_server(&loopback::node_binary());
    server.testing("external");
    let app = live_bridge(&root, &server);
    let id = format!("{RUNTIME_ID}:space-home/sess-1");
    let observe = |app: &ApplicationService| {
        let execute = |cmd| app.execute(ClientViewId("cloud-restart".into()), cmd);
        execute(Command::OpenConversation {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: id.clone(),
        })
        .unwrap();
        let running = wait_for_snapshot(execute, &id, "existing cloud turn", |s| {
            s.run_state == RunState::Running
        });
        assert_eq!(queue_ids(&running), ["cohub-queued:web-queue"]);
        running
            .transcript_turns
            .into_iter()
            .find(|turn| turn.is_running)
            .expect("the cloud turn is visible in the transcript")
            .user_message_id
    };
    let execution = observe(&app);
    app.close_stopping_work_for_restart().unwrap();
    for _ in 0..2 {
        assert!(!root.exists(lifecycle::LEDGER));
        let state = server.testing("state");
        assert_eq!(state["turns"]["external"]["status"], "running");
        assert_eq!(
            state["writes"],
            json!([]),
            "detach must not abort or resend"
        );
        let app = ApplicationService::open(bridge_options(&root)).unwrap();
        assert_eq!(observe(&app), execution);
        app.close_stopping_work_for_restart().unwrap();
    }
    assert!(!root.exists(lifecycle::LEDGER));
    assert_eq!(server.testing("state")["writes"], json!([]));
}

fn observe_live_bridge_writes(
    root: &TempRoot,
    server: &loopback::MockServer,
    count: usize,
) -> (ApplicationService, mpsc::Receiver<String>) {
    use std::os::unix::fs::PermissionsExt;

    let node = loopback::node_binary();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Observe stdin even while the production helper awaits the server's prompt response.
    root.write("observe.mjs", format!(r#"
import {{ createConnection }} from "node:net";
if (process.argv[1]?.endsWith("/cohub_rpc.mjs")) {{
  let buffer = "";
  let remaining = {count};
  process.stdin.on("data", chunk => {{
    const lines = (buffer + chunk).split("\n");
    buffer = lines.pop();
    for (const line of lines) {{
      const {{ type }} = JSON.parse(line);
      if (remaining === 0 || (type !== "send" && type !== "cancel")) continue;
      remaining--;
      const signal = createConnection({{ host: "127.0.0.1", port: {port} }}, () => signal.end(type + "\n"));
    }}
  }});
}}
"#));
    root.write(
        "node",
        format!(
            "#!/bin/sh\nexec '{}' --import '{}' \"$@\"\n",
            node.to_string_lossy().replace('\'', "'\\''"),
            root.join("observe.mjs")
                .to_string_lossy()
                .replace('\'', "'\\''"),
        ),
    );
    let wrapper = root.join("node");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let app = live_bridge_with_node(root, server, &wrapper);

    let (written, requests) = mpsc::channel();
    thread::spawn(move || {
        for _ in 0..count {
            let (socket, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(socket).read_line(&mut line).unwrap();
            if written.send(line.trim_end().to_owned()).is_err() {
                break;
            }
        }
    });

    (app, requests)
}

fn begin_live_command(app: &ApplicationService, command: Command) -> Reply {
    let application = app.clone();
    let (reply, receive) = mpsc::channel();
    thread::spawn(move || {
        let _ = reply.send(application.execute(ClientViewId("bridge".into()), command));
    });
    receive
}

fn bridge_draft(app: &ApplicationService) -> String {
    let Response::CreateConversation(created) = app
        .execute(
            ClientViewId("bridge".into()),
            Command::CreateConversation {
                runtime_id: RUNTIME_ID.into(),
                cwd: None,
                temporary: false,
                project: None,
                selection: None,
            },
        )
        .unwrap()
    else {
        panic!("draft response")
    };
    created.snapshot.unwrap().conversation.id
}

fn pending_steers(peer: &mut Peer) {
    let id = peer.queue("queued");
    let mut first = queued("z7", "queued");
    let mut second = queued("a3", "insert");
    second["pendingSteer"] = json!(true);
    let direct = peer.begin(peer.insert("insert"));
    let request = peer.read("steer");
    assert_eq!(request["method"], "steer");
    assert!(request["effort"].is_null() && request["model"].is_null());
    second["submissionId"] = request["clientMessageId"].clone();
    let publish = |peer: &mut Peer, queue: &[Value]| {
        peer.native(running(&json!("foreground"), "running", queue))
    };
    publish(peer, &[first.clone(), second.clone()]);
    peer.native(accepted(&request, "a3"));
    response(direct).unwrap();
    let flags = |peer: &Peer| {
        peer.snapshot()
            .unwrap()
            .follow_up
            .queue
            .into_iter()
            .map(|slot| (slot.id, slot.pending_steer))
            .collect::<Vec<_>>()
    };
    let other = "cohub-queued:a3".to_owned();
    assert_eq!(flags(peer), [(id.clone(), false), (other.clone(), true)]);
    let edit = peer.edit_queue(SendQueueOperation::Steer {
        id: id.clone(),
        expected_revision: None,
    });
    let result = peer.begin(edit.clone());
    let request = peer.read("steer_turn");
    assert_eq!(request["turnId"], "z7");
    first["pendingSteer"] = json!(true);
    publish(peer, &[first, second.clone()]);
    peer.native(json!({"type":"response","id":request["id"],"ok":true,"data":{}}));
    response(result).unwrap();
    assert_eq!(flags(peer), [(id.clone(), true), (other.clone(), true)]);
    let Response::EditSendQueue(joined) = peer.execute(edit).unwrap() else {
        panic!("repeated steer queue response");
    };
    assert!(
        joined
            .snapshot
            .unwrap()
            .follow_up
            .queue
            .iter()
            .any(|slot| { slot.id == id && slot.pending_steer })
    );
    peer.fence();
    let remove = peer.begin(peer.edit_queue(SendQueueOperation::Remove {
        id,
        expected_revision: None,
    }));
    let request = peer.read("cancel_turn");
    assert_eq!(request["method"], "cancel_turn");
    assert_eq!(request["turnId"], "z7");
    publish(peer, &[second]);
    peer.native(json!({"type":"response","id":request["id"],"ok":true,"data":{}}));
    response(remove).unwrap();
    assert_eq!(flags(peer), [(other, true)]);
}

fn promote_configured(peer: &mut Peer, first: &Value, request: &Value, result: Reply) {
    let mut slot = queued("next", "configured");
    slot["submissionId"] = request["clientMessageId"].clone();
    peer.native(running(&first["text"], "running", &[slot]));
    peer.native(accepted(request, "next"));
    Peer::queued("configured", response(result).unwrap());
    let mut ended = terminal(first, "completed", &[]);
    let snapshot = &mut ended["snapshot"];
    let mut next = user("next", &request["text"]);
    next["turn_settings"] = json!({"runtimeId":RUNTIME_ID,"model":request["model"],"effort":request["effort"],
        "modelSelection":{"native":{"provider_id":null,"model_id":request["model"]}}});
    snapshot["messages"].as_array_mut().unwrap().push(next);
    snapshot["executions"]["records"].as_array_mut().unwrap().push(json!({"id":"cohub-turn:next","kind":"UserTurn","message_ids":["cohub-user:next"],"outcome":"completed"}));
    snapshot["executions"]["current"] =
        json!({"id":"cohub-turn:next","execution_id":"cohub-turn:next","ended":true});
    peer.native(ended);
}

#[test]
fn c12_live_bridge_reconnect() {
    reconnect::reconnect(&COHUB);
}

fn reconnect_pending_steers() {
    let root = TempRoot::new("cohub-reconnect");
    root.write("connection-events", "initial");
    let server = loopback::start_mock_server(&loopback::node_binary());
    server.testing("external");
    let app = live_bridge(&root, &server);
    let execute = |command| app.execute(ClientViewId("bridge".into()), command).unwrap();
    let id = format!("{RUNTIME_ID}:space-home/sess-1");
    execute(Command::OpenConversation {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: id.clone(),
    });
    execute(Command::SteerTurn {
        submission_id: None,
        runtime_id: RUNTIME_ID.into(),
        conversation_id: id.clone(),
        target_runtime_id: None,
        turn: input("Steered directly"),
    });
    execute(Command::EditSendQueue {
        submission_id: None,
        runtime_id: RUNTIME_ID.into(),
        conversation_id: id.clone(),
        operation: SendQueueOperation::Steer {
            id: "cohub-queued:web-queue".into(),
            expected_revision: None,
        },
    });
    let read = |command| app.execute(ClientViewId("bridge".into()), command);
    let both = |s: &DeliveredSnapshot| {
        assert_eq!(
            queue_ids(s),
            ["cohub-queued:web-queue", "cohub-queued:turn-4"]
        );
        assert!(s.follow_up.queue.iter().all(|item| item.pending_steer));
    };
    let before = read_snapshot(read, &id).unwrap();
    assert_eq!(before.run_state, RunState::Running);
    both(&before);

    server.testing("gap");
    root.write("connection-events", "gap");
    let recovered = wait_for_snapshot(read, &id, "cloud pages containing the gap", |s| {
        s.message_ids.contains(&"cohub-user:gap-5".to_owned())
    });
    assert_eq!(recovered.run_state, RunState::Running);
    both(&recovered);
    assert_eq!(
        root.read("subscriptions").lines().next(),
        Some(r#"{"recover":true}"#)
    );
    let state = server.testing("state");
    assert!(
        state["pages"]
            .as_array()
            .unwrap()
            .iter()
            .any(Value::is_string)
    );

    server.testing("finish");
    root.write("connection-events", "finished");
    let ended = wait_for_snapshot(
        read,
        &id,
        "cloud completion cleared local busy state",
        |s| s.follow_up.queue.is_empty() && s.run_state == RunState::Idle,
    );
    assert!(ended.actions.can_send);
    for turn in [
        "turn-1",
        "external",
        "gap-0",
        "gap-1",
        "gap-2",
        "gap-3",
        "gap-4",
        "gap-5",
        "new-active",
        "web-queue",
        "turn-4",
    ] {
        let expected = format!("cohub-user:{turn}");
        assert_eq!(
            ended
                .message_ids
                .iter()
                .filter(|id| **id == expected)
                .count(),
            1,
            "{expected}"
        );
    }
    assert_eq!(server.testing("state")["writes"], state["writes"]);
    assert_eq!(state["writes"].as_array().unwrap().len(), 2);
    assert_eq!(state["writes"][0][0], "prompt");
    assert_eq!(state["writes"][1], json!(["steer", "web-queue"]));
    app.close(false).unwrap();
}

#[test]
fn c08_cohub_merged_input_shares_the_failure_across_a_page_boundary() {
    let root = TempRoot::new("cohub-merged");
    let server = loopback::start_mock_server(&loopback::node_binary());
    server.testing("merged");
    let app = live_bridge(&root, &server);
    let id = format!("{RUNTIME_ID}:space-home/sess-1");
    let read = |command| app.execute(ClientViewId("merged".into()), command);
    let Response::ReadConversationHistoryPage(Some(page)) =
        read(Command::ReadConversationHistoryPage {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: id.clone(),
            before: None,
            retain: false,
        })
        .unwrap()
    else {
        panic!("expected a read-only Cohub page");
    };
    let check = |snapshot: &DeliveredSnapshot| {
        let turns = &snapshot.transcript_turns;
        assert_eq!(turns.len(), 5, "the oldest merge must stay with its target");
        assert_eq!(turns[0].user_message_id, "cohub-user:target");
        assert_eq!(turns[0].outcome, None);
        assert!(turns[0].last_reply().is_none() && !turns[0].can_fork);
        assert_eq!(turns[1].user_message_id, "cohub-user:addition");
        assert_eq!(turns[1].outcome, Some(TurnOutcome::Failed));
        assert_eq!(
            turns[1].last_reply().map(|reply| reply.message_id.as_str()),
            Some("cohub-assistant:target")
        );
        assert_eq!(turns[2].outcome, Some(TurnOutcome::Completed));
    };
    check(&page.snapshot);
    read(Command::OpenConversation {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: id.clone(),
    })
    .unwrap();
    let opened = read_snapshot(read, &id).unwrap();
    check(&opened);
    assert!(opened.transcript_turns[1].can_fork);
    let fork = |message_id: &str| {
        read(Command::ForkConversation {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: id.clone(),
            message_id: message_id.into(),
        })
    };
    assert!(fork("cohub-user:target").is_err());
    let Response::ForkConversation(forked) = fork("cohub-user:addition").unwrap() else {
        panic!("missing fork response");
    };
    let child = forked.snapshot.unwrap();
    assert_eq!(
        child.conversation.id,
        format!("{RUNTIME_ID}:space-home/fork-1")
    );
    assert_eq!(child.transcript_turns.len(), 2);
    assert_eq!(child.transcript_turns[0].outcome, None);
    assert_eq!(child.transcript_turns[1].outcome, Some(TurnOutcome::Failed));
    assert!(
        server.testing("state")["writes"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    app.close(false).unwrap();
}
