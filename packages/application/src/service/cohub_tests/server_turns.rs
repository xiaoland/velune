use super::*;

mod question;

use crate::{
    ComposedTurn, ConversationOrganizationChange, ConversationReference, SendQueueOperation,
    SubmissionReceipt,
};
use velune_application_api::{
    ComposerContextKey, ComposerInputContent, ComposerInputOperation,
    ComposerSubmissionRegistration, ComposerSubmissionStatus,
};
use velune_conversation::InputAccess;

fn open_server_queue(root: &TempRoot) -> ApplicationService {
    fs::write(root.join("cohub_history.mjs"), r#"
import json, pathlib, sys
request = json.load(sys.stdin)
op = request["operation"]
root = pathlib.Path(__file__).parent
def summary(native):
    title = root / "renamed"
    return {"id":"cloud:"+native,"runtimeId":"cloud","title":
        {"source":"native","text":title.read_text()} if native == "space/off-list" and title.exists()
        else {"source":"untitled"}}
if op == "list":
    result = {"projects":[{"id":"space","name":"Queue test Space","kind":{"kind":"cohubSpace",
        "runtime":{"kind":"local","connected":True,"runtimeId":"rt-9","harnesses":["claude"],"approvalModes":{"claude":[]}}}}],
        "assignments":{},"conversations":[]}
elif op == "list_active":
    result = {"activeConversationIds":["cloud:space/session","cloud:space/other"]}
elif op == "read_page":
    result = None
elif op == "read":
    native = request["nativeId"]
    running = native != "space/idle"
    result = {"summary":summary(native),
        "history":{"nativeId":native,"title":{"source":"untitled"},"activeTurnStatus":"running" if running else None,
        "messages":[{"id":"cohub-user:external","role":"user","completed":True,"blocks":[
            {"kind":"text","text":"[Cloud path](<" + str(root / "note.bin") + ">)"},{"kind":"file","path":str(root / "note.bin"),"bytes":3}]}]
            + ([{"id":"cohub-user:duplicate","role":"user","completed":True,"blocks":[
                {"kind":"text","text":"Direct evidence unknown"}]}] if native == "space/idle" else []),
        "pendingInteractions":[{"id":"codex-async:question","kind":{"type":"asyncUserInput","delivery":"conversationInput","questions":[{"id":"0","text":"Synthetic question","options":[],"secret":False}]}}] if (root / "async-question").exists() else [],
        "queuedMessages":[{"id":"cohub-queued:web","text":"Web follow-up","attachments":[],"steerAvailability":"available"}] if running else []}}
elif op == "summary":
    native = request["nativeId"]
    result = {"summary":summary(native),"archived":(root / "archived").exists() and native == "space/session"}
elif op == "archive":
    assert request["nativeId"] == "space/session"
    (root / "archived").touch()
    result = {}
elif op == "rename":
    assert request["nativeId"] == "space/off-list"
    (root / "renamed").write_text(request["title"])
    result = {}
else:
    raise AssertionError(request)
print(json.dumps(result))
"#).unwrap();
    fs::write(root.join("cohub_rpc.mjs"), r#"
import json, pathlib, sys, time, threading
emit_lock = threading.Lock()
def emit(record):
    with emit_lock:
        print(json.dumps(record), flush=True)
def queued(id, text, submission=None, pending_steer=False):
    return {"id":"cohub-queued:"+id,"submissionId":submission,"text":text,"attachments":[],
            "steerAvailability":"available","pendingSteer":pending_steer}
queue = [queued("web", "Web follow-up")]
status = "running"
for raw in sys.stdin:
    call = json.loads(raw)
    op = call["type"]
    data = {}
    if op == "init":
        native = call["nativeId"]
        assert native in ["space/session", "space/other", "space/idle"]
        assert call["seed"]["activeTurnStatus"] == ("running" if native != "space/idle" else None)
        data = {"nativeId":native}
    elif op == "stage_files":
        files = [pathlib.Path(path) for path in call["files"]]
        assert len(files) == 1 and files[0].read_bytes() == bytes([0, 255, 23])
        if files[0].name == "refused.bin":
            with pathlib.Path(__file__).with_name("commands").open("a") as log:
                log.write(native+" stage_refused\n")
            emit({"type":"response","id":call["id"],"ok":False,"error":"Space refused the upload"})
            continue
        data = [{"path":"/tmp/uploads/upload/entry/note.bin","size":3}]
    elif op == "send":
        if call["text"] == "Direct evidence unknown":
            assert call["clientMessageId"].startswith("submission:")
            pathlib.Path(__file__).with_name("direct-client-id").write_text(call["clientMessageId"])
            data = {"turnId":"direct-evidence"}
        else:
            assert call["clientMessageId"] == "client-submission" and call["text"] == "App follow-up"
            assert call["stagedFiles"] == [{"path":"/tmp/uploads/upload/entry/note.bin","size":3}]
            queue.append(queued("app", "App follow-up", call["clientMessageId"]))
            queue[-1]["attachments"] = [call["stagedFiles"][0]["path"]]
            data = {"turnId":"app"}
    elif op == "steer_turn":
        assert call["turnId"] == "web" and not queue[0]["pendingSteer"]
        queue[0]["pendingSteer"] = True
    elif op == "cancel_turn":
        assert call["turnId"] in ["web", "app"]
        queue = [item for item in queue if item["id"] != "cohub-queued:"+call["turnId"]]
    elif op == "steer":
        assert call["model"] is None
        if call["text"] == "Direct steer":
            queue.append(queued("direct", "Direct steer", pending_steer=True))
            data = {"turnId":"direct"}
        elif (pathlib.Path(__file__).parent / "async-question").exists():
            assert "Synthetic answer" in call["text"]
            data = {"turnId":"async-answer"}
        else:
            assert call["text"] == "Immediate steer"
            data = {"turnId":"immediate"}
    elif op == "cancel":
        root = pathlib.Path(__file__).parent
        if (root / "block-stop").exists():
            (root / "stop-in-flight").touch(exist_ok=False)
            deadline = time.monotonic() + 10
            while not (root / "release-stop").exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            assert (root / "release-stop").exists(), "test did not release stop"
        status = "abort_requested"
    elif op != "shutdown":
        raise AssertionError(call)
    with pathlib.Path(__file__).with_name("commands").open("a") as log:
        log.write(native+" "+op+"\n")
    direct_evidence = op == "send" and call["text"] == "Direct evidence unknown"
    update = {"nativeId":native,"title":"Cloud session","turnRunning":True,
        "turnId":"direct-evidence" if direct_evidence else "external",
        "activeTurnStatus":status,"queuedMessages":queue,
        "pendingInteractions":[{"id":"codex-async:question","kind":{"type":"asyncUserInput","delivery":"conversationInput","questions":[{"id":"0","text":"Synthetic question","options":[],"secret":False}]}}] if (pathlib.Path(__file__).parent / "async-question").exists() else []}
    if direct_evidence:
        update["userMessage"] = {"id":"cohub-user:direct-evidence","role":"user","completed":True,
            "blocks":[{"kind":"text","text":call["text"]}]}
        update["messageIdentityConfirmations"] = [{"previousId":call["clientMessageId"],
            "currentId":"cohub-user:direct-evidence"}]
    if op == "init":
        emit({"type":"event","event":"snapshot","snapshot":{**update,"messages":[],"executions":{"records":[]}}})
    elif direct_evidence:
        def publish_direct_evidence():
            release = pathlib.Path(__file__).with_name("release-direct-evidence")
            deadline = time.monotonic() + 10
            while not release.exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            if release.exists():
                emit({"type":"event","event":"stream_update","update":update})
        threading.Thread(target=publish_direct_evidence, daemon=True).start()
    elif op != "shutdown":
        emit({"type":"event","event":"stream_update","update":update})
    if direct_evidence:
        emit({"type":"response","id":call["id"],"ok":False,"error":"Cohub 回执在写入后丢失"})
    else:
        emit({"type":"response","id":call["id"],"ok":True,"data":data})
    if op == "shutdown":
        break
"#).unwrap();
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("cohub-queue-tab".into());
    let execute = |command| app.execute(view.clone(), command);
    // Discovery can launch the helper as soon as the first runtime is registered.
    let node_binary = root.executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE);
    for runtime_id in ["cloud", "other-cloud"] {
        execute(Command::UpsertRuntime {
            runtime: serde_json::from_value(serde_json::json!({
            "id":runtime_id, "name":"Cohub", "enabled":true, "typeId":"cohub-10",
            "gatewayId":"default",
            "settings":{"binary":"/usr/bin/false","nodeBinary":node_binary,"agentDir":root.to_path_buf()},
            })).unwrap(),
        }).unwrap();
    }
    let Response::ReadConfiguration(configuration) = execute(Command::ReadConfiguration).unwrap()
    else {
        panic!("expected the queue test configuration");
    };
    assert!(
        !configuration.history_pending
            && configuration
                .history_failures
                .iter()
                .all(|failure| failure.runtime_id != "cloud"),
        "Cohub queue fixture history is unavailable: {:?}",
        configuration.history_failures
    );
    let Response::DiscoverAgentHarnesses(candidates) = execute(Command::DiscoverAgentHarnesses {
        runtime_id: "cloud@rt-9".into(),
    })
    .unwrap() else {
        panic!("expected the queue test Harness");
    };
    execute(Command::UpsertAgentHarness {
        harness: candidates.into_iter().next().unwrap().harness,
    })
    .unwrap();
    app
}
fn check_host_file_isolation(
    execute: impl Fn(Command) -> Result<Response, crate::Failure>,
    id: &str,
    opened: &crate::DeliveredSnapshot,
    host_file: &std::path::Path,
) {
    assert_eq!(opened.run_state, RunState::Running);
    assert_eq!(opened.actions.input_access, InputAccess::Editable);
    assert!(opened.actions.can_cancel && opened.follow_up.can_steer && opened.follow_up.can_queue);
    assert_eq!(opened.follow_up.queue[0].id, "cohub-queued:web");
    assert!(
        opened
            .messages
            .iter()
            .any(|message| message.blocks.iter().any(
                |block| matches!(block, DeliveredBlock::File { path, bytes: Some(3) }
            if path == host_file.to_str().unwrap())
            ))
    );
    let source = opened
        .messages
        .iter()
        .find(|message| message.id == "cohub-user:external")
        .unwrap();
    for runtime_id in [
        "cloud",
        "cloud#claude@rt-9",
        "unknown-file-agent",
        "cloud#claude@rt-old",
    ] {
        for command in [
            Command::ReadAttachment {
                runtime_id: runtime_id.into(),
                conversation_id: id.into(),
                message_id: source.id.clone(),
                block_index: 1,
                message_stamp: None,
                range: None,
            },
            Command::ReadTranscriptFile {
                runtime_id: runtime_id.into(),
                conversation_id: id.into(),
                message: velune_application_api::HistoryPageMessageReference {
                    id: source.id.clone(),
                    stamp: source.stamp,
                },
                source: velune_application_api::TranscriptFileSource::Link {
                    href: host_file.to_str().unwrap().into(),
                },
                range: None,
            },
        ] {
            let kind = command.kind();
            let Err(error) = execute(command) else {
                panic!("{kind:?} exposed a host file to {runtime_id}");
            };
            match runtime_id {
                "unknown-file-agent" => assert!(
                    error.message.ends_with("（代理地址：unknown-file-agent）"),
                    "{kind:?}: {error}"
                ),
                "cloud#claude@rt-old" => assert_eq!(
                    error.code, "cohub_registration_mismatch",
                    "{kind:?}: {error}"
                ),
                _ => assert_eq!(
                    error.class(),
                    crate::FailureClass::Unsupported,
                    "{kind:?}: {error}"
                ),
            }
        }
    }
}
#[test]
fn cohub_queue_intent_controls_cold_history_and_keeps_cloud_work_on_close() {
    let root = TempRoot::new("cohub-server-queue");
    let host_file = root.write("note.bin", b"host-private");
    let app = open_server_queue(&root);
    let view = ClientViewId("cohub-queue-tab".into());
    let execute = |command| app.execute(view.clone(), command);
    let open = |id: &str| {
        let Response::OpenConversation(result) = execute(Command::OpenConversation {
            runtime_id: "cloud".into(),
            conversation_id: id.into(),
        })
        .unwrap() else {
            panic!("open Cohub");
        };
        result.snapshot.unwrap()
    };
    let id = "cloud:space/session";
    let opened = open(id);
    check_host_file_isolation(execute, id, &opened, &host_file);
    let Response::ReadConversationActivity(activity) =
        execute(Command::ReadConversationActivity { since: 0 }).unwrap()
    else {
        panic!("Cohub activity");
    };
    assert!(
        activity
            .sessions
            .iter()
            .any(|item| item.conversation_id == id && item.run_state == RunState::Running)
    );
    let impact = app.shutdown_impact().unwrap();
    assert_eq!(impact.stopping_work_count, 0);
    assert_eq!(impact.detaching_queued_message_count, 0);

    let turn = |text: &str| ComposedTurn {
        ignore_daily_limit: false,
        text: text.into(),
        effort: None,
        permission_mode: None,
        attachments: vec![],
    };
    let steer = |id: &str, text| {
        execute(Command::SteerTurn {
            submission_id: None,
            runtime_id: "cloud".into(),
            conversation_id: id.into(),
            turn: turn(text),
            target_runtime_id: Some("cloud".into()),
        })
    };
    let edit = |operation| {
        execute(Command::EditSendQueue {
            runtime_id: "cloud".into(),
            conversation_id: id.into(),
            submission_id: Some("client-submission".into()),
            operation,
        })
    };
    let result = |operation| {
        let Response::EditSendQueue(result) = edit(operation).unwrap() else {
            panic!("Cohub queue result");
        };
        result
    };
    let add_file = |name: &str| {
        let path = root.join(name);
        fs::write(&path, [0, 255, 23]).unwrap();
        SendQueueOperation::Add {
            source_runtime_id: "cloud".into(),
            target_runtime_id: "cloud".into(),
            selection: None,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                attachments: vec![path.to_str().unwrap().into()],
                ..turn("App follow-up")
            },
        }
    };
    let rejected = edit(add_file("refused.bin"))
        .err()
        .expect("stage failure must reject the whole prompt");
    assert!(rejected.message.contains("Space refused the upload"));
    let queued = result(add_file("note.bin"));
    assert_eq!(
        queued.submission_receipt,
        Some(SubmissionReceipt::Queued {
            queue_id: "cohub-queued:app".into()
        })
    );
    let queue = queued.snapshot.unwrap().follow_up.queue;
    assert_eq!(queue[1].submission_id.as_deref(), Some("client-submission"));
    assert_eq!(queue[1].attachments, ["/tmp/uploads/upload/entry/note.bin"]);
    assert!(queue.iter().all(|item| !item.pending_steer));
    assert!(queue.iter().all(|item| item.edit_context.is_none()));
    let queue_json = serde_json::to_value(&queue).expect("serialize native queue");
    for item in queue_json.as_array().expect("native queue array") {
        let actions = item.get("actions").unwrap_or_else(|| {
            panic!(
                "native queue snapshots must carry core-reviewed actions; clients currently infer Cohub remove/steer locally"
            )
        });
        assert!(actions["remove"]["enabled"].as_bool().unwrap());
        assert!(actions["steer"]["enabled"].as_bool().unwrap());
        assert!(!actions["edit"]["enabled"].as_bool().unwrap());
        assert!(!actions["withdraw"]["enabled"].as_bool().unwrap());
        assert!(
            actions["moves"]
                .as_array()
                .expect("native move review")
                .is_empty()
        );
    }
    execute(Command::OrganizeConversations {
        conversations: vec![ConversationReference {
            runtime_id: "cloud".into(),
            conversation_id: id.into(),
            native_read_state: None,
            displayed_activity_unix_ms: None,
            displayed_content_version: None,
        }],
        change: ConversationOrganizationChange::Archive,
    })
    .unwrap();
    assert!(root.join("archived").exists());
    assert!(
        !fs::read_to_string(root.join("commands"))
            .unwrap()
            .contains("shutdown")
    );
    assert_eq!(open(id).run_state, RunState::Running);

    execute(Command::RenameConversation {
        runtime_id: "cloud".into(),
        conversation_id: "cloud:space/off-list".into(),
        title: "Renamed off-list".into(),
    })
    .unwrap();
    assert_eq!(
        fs::read_to_string(root.join("renamed")).unwrap(),
        "Renamed off-list"
    );
    let handoff = result(SendQueueOperation::Add {
        source_runtime_id: "cloud".into(),
        target_runtime_id: "other-cloud".into(),
        selection: None,
        turn: turn("Keep frame for handoff"),
    });
    let handoff = handoff.snapshot.unwrap().follow_up.queue.pop().unwrap();
    assert_eq!(handoff.edit_context.unwrap().runtime_id, "other-cloud");
    assert_eq!(
        app.shutdown_impact()
            .unwrap()
            .detaching_queued_message_count,
        1
    );
    result(SendQueueOperation::Remove {
        id: handoff.id,
        expected_revision: None,
    });
    let failure = match edit(SendQueueOperation::Move {
        id: "cohub-queued:web".into(),
        index: 1,
        expected_revision: None,
    }) {
        Err(failure) => failure,
        Ok(_) => panic!("server queue order is fixed"),
    };
    assert!(failure.message.contains("由服务端排序"));
    let steer_web = || SendQueueOperation::Steer {
        id: "cohub-queued:web".into(),
        expected_revision: None,
    };
    let queue = result(steer_web()).snapshot.unwrap().follow_up.queue;
    assert_eq!(queue[0].id, "cohub-queued:web");
    assert!(queue[0].pending_steer && !queue[1].pending_steer);
    let pending_json = serde_json::to_value(&queue[0]).expect("serialize pending native item");
    let pending_steer_action = &pending_json["actions"]["steer"];
    assert!(
        !pending_steer_action["enabled"].as_bool().unwrap(),
        "an already scheduled native steer must not be offered as a new user action"
    );
    let duplicate = result(steer_web())
        .snapshot
        .expect("duplicate native steer snapshot");
    assert!(
        duplicate.follow_up.queue[0].pending_steer,
        "repeating an applied native steer must remain an idempotent no-op for safe transport retries"
    );
    result(SendQueueOperation::Remove {
        id: "cohub-queued:web".into(),
        expected_revision: None,
    });
    let removed = result(SendQueueOperation::Remove {
        id: "cohub-queued:app".into(),
        expected_revision: None,
    });
    assert!(removed.snapshot.unwrap().follow_up.queue.is_empty());
    let Response::SteerTurn(steered) = steer(id, "Direct steer").unwrap() else {
        panic!("Cohub steer result");
    };
    assert_eq!(
        steered.submission_receipt,
        Some(SubmissionReceipt::Queued {
            queue_id: "cohub-queued:direct".into(),
        })
    );
    let snapshot = steered.snapshot.unwrap();
    assert_eq!(snapshot.follow_up.queue.len(), 1);
    assert_eq!(snapshot.follow_up.queue[0].id, "cohub-queued:direct");
    assert!(snapshot.follow_up.queue[0].pending_steer);
    let Response::SteerTurn(steered) = steer(id, "Immediate steer").unwrap() else {
        panic!("Cohub steer result");
    };
    assert_eq!(steered.submission_receipt, Some(SubmissionReceipt::Sending));

    let idle = "cloud:space/idle";
    assert_eq!(open(idle).run_state, RunState::Idle);
    assert_eq!(
        steer(idle, "Too late")
            .err()
            .expect("idle steer rejected")
            .message,
        "当前没有运行中的轮次，请直接发送"
    );

    let other = "cloud:space/other";
    assert!(open(other).actions.can_cancel);
    let Response::Cancel(stopped) = execute(Command::Cancel {
        runtime_id: "cloud".into(),
        conversation_id: other.into(),
    })
    .unwrap() else {
        panic!("Cohub cancel");
    };
    assert_eq!(stopped.snapshot.unwrap().run_state, RunState::Stopping);
    assert_eq!(
        steer(other, "While stopping")
            .err()
            .expect("stopping steer rejected")
            .message,
        "当前轮次正在停止，请等待结束后发送"
    );
    let stopping_queue_edit = execute(Command::EditSendQueue {
        runtime_id: "cloud".into(),
        conversation_id: other.into(),
        submission_id: None,
        operation: steer_web(),
    });
    assert_eq!(
        stopping_queue_edit
            .err()
            .expect("queue steer rejected while stopping")
            .message,
        "当前轮次正在停止，请等待结束后发送"
    );
    assert_eq!(app.shutdown_impact().unwrap().stopping_work_count, 0);
    app.close(false).unwrap();
    let commands = fs::read_to_string(root.join("commands")).unwrap();
    assert_eq!(
        commands
            .lines()
            .filter(|line| !line.ends_with(" shutdown"))
            .collect::<Vec<_>>(),
        [
            "space/session init",
            "space/session stage_refused",
            "space/session stage_files",
            "space/session send",
            "space/session steer_turn",
            "space/session cancel_turn",
            "space/session cancel_turn",
            "space/session steer",
            "space/session steer",
            "space/other init",
            "space/other cancel",
        ]
    );
}

fn manage_composer(
    app: &ApplicationService,
    view: &ClientViewId,
    operation: ComposerInputOperation,
) -> velune_application_api::ComposerInputUpdate {
    let Response::ManageComposerInputs(update) = app
        .execute(view.clone(), Command::ManageComposerInputs { operation })
        .unwrap()
    else {
        panic!("composer update")
    };
    update
}

fn register_cohub_submission(
    app: &ApplicationService,
    view: &ClientViewId,
    conversation_id: &str,
    text: &str,
) -> String {
    let Response::ReadComposerOwner(owner_id) = app
        .execute(view.clone(), Command::ReadComposerOwner)
        .unwrap()
    else {
        panic!("composer owner")
    };
    let context = ComposerContextKey::Conversation {
        owner_id,
        conversation_id: conversation_id.into(),
    };
    let content = ComposerInputContent {
        text: text.into(),
        attachments: vec![],
    };
    manage_composer(
        app,
        view,
        ComposerInputOperation::Ensure {
            context: context.clone(),
            input_id: "00000000-0000-4000-8000-000000000201".into(),
            seed: content.clone(),
        },
    );
    let state = manage_composer(
        app,
        view,
        ComposerInputOperation::Read {
            since_revision: None,
        },
    )
    .state
    .unwrap();
    let binding = state
        .bindings
        .iter()
        .find(|binding| binding.context == context)
        .unwrap();
    let input = state
        .inputs
        .iter()
        .find(|input| input.id == binding.input_id)
        .unwrap();
    manage_composer(
        app,
        view,
        ComposerInputOperation::Save {
            input_id: input.id.clone(),
            expected_revision: Some(input.revision),
            content: content.clone(),
        },
    );
    let input_id = input.id.clone();
    let state = manage_composer(
        app,
        view,
        ComposerInputOperation::Read {
            since_revision: None,
        },
    )
    .state
    .unwrap();
    let revision = state
        .inputs
        .iter()
        .find(|input| input.id == input_id)
        .unwrap()
        .revision;
    let submission_id = velune_application_api::composer_submission_id(
        "00000000-0000-4000-8000-000000000202".into(),
    );
    let registered = manage_composer(
        app,
        view,
        ComposerInputOperation::RegisterSubmission {
            registration: ComposerSubmissionRegistration {
                submission_id: submission_id.clone(),
                context,
                input_id,
                expected_revision: revision,
                content,
            },
        },
    );
    assert_eq!(
        registered.submission.unwrap().status,
        ComposerSubmissionStatus::Registered
    );
    submission_id
}

#[test]
fn cohub_direct_message_identity_settles_unknown_without_content_matching() {
    let root = TempRoot::new("cohub-direct-submission-evidence");
    let app = open_server_queue(&root);
    let view = ClientViewId("cohub-queue-tab".into());
    let execute = |command| app.execute(view.clone(), command);
    let id = "cloud:space/idle";
    let Response::OpenConversation(opened) = execute(Command::OpenConversation {
        runtime_id: "cloud".into(),
        conversation_id: id.into(),
    })
    .unwrap() else {
        panic!("open idle Cohub session")
    };
    assert_eq!(opened.snapshot.unwrap().run_state, RunState::Idle);
    let text = "Direct evidence unknown";
    let submission = register_cohub_submission(&app, &view, id, text);
    let error = execute(Command::SendTurn {
        submission_id: Some(submission.clone()),
        source_runtime_id: "cloud".into(),
        conversation_id: id.into(),
        target_runtime_id: "cloud".into(),
        selection: None,
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: text.into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    })
    .err()
    .expect("the helper loses the direct send receipt after recording the input");
    assert_eq!(error.class(), crate::FailureClass::OutcomeUnknown);
    assert_eq!(
        fs::read_to_string(root.join("direct-client-id")).unwrap(),
        submission,
        "direct Cohub sends must carry the composer submission ID, not an internal operation ID"
    );
    let status = |expected| {
        let update = manage_composer(
            &app,
            &view,
            ComposerInputOperation::QuerySubmission {
                submission_id: submission.clone(),
                original: None,
            },
        );
        (update.submission.map(|receipt| receipt.status) == Some(expected)).then_some(())
    };
    until(|| status(ComposerSubmissionStatus::Unknown));
    let home = root.to_path_buf();
    let scans = crate::service::tracked_submission::submission_evidence_scan_count(&home);
    app.session_waker.wake_by_ref();
    until(|| {
        (crate::service::tracked_submission::submission_evidence_scan_count(&home) > scans)
            .then_some(())
    });
    assert!(
        status(ComposerSubmissionStatus::Unknown).is_some(),
        "an older message with identical text must not settle a different submission"
    );
    root.write("release-direct-evidence", b"");
    until(|| status(ComposerSubmissionStatus::Accepted));
    app.close(false).unwrap();
}

#[test]
fn cohub_stop_intent_shares_the_in_flight_result() {
    use crate::service::intent_tests::enqueue;

    let root = TempRoot::new("cohub-stop-intents");
    let app = open_server_queue(&root);
    let view = ClientViewId("cohub-queue-tab".into());
    let queue = |command| enqueue(&app, &view, command);
    let cancel = || Command::Cancel {
        runtime_id: "cloud".into(),
        conversation_id: "cloud:space/other".into(),
    };
    app.execute(
        view.clone(),
        Command::OpenConversation {
            runtime_id: "cloud".into(),
            conversation_id: "cloud:space/other".into(),
        },
    )
    .unwrap();
    root.write("block-stop", b"");
    let first = queue(cancel());
    until(|| root.join("stop-in-flight").exists().then_some(()));
    let duplicate = queue(cancel());
    app.execute(view, Command::ReadComposerOwner).unwrap();
    root.write("release-stop", b"");
    for stopped in [first, duplicate] {
        let reply = stopped
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let Response::Cancel(stopped) = reply.response else {
            panic!("Cohub stop receipt")
        };
        assert_eq!(stopped.snapshot.unwrap().run_state, RunState::Stopping);
    }
    let commands = fs::read_to_string(root.join("commands")).unwrap();
    assert_eq!(
        commands
            .lines()
            .filter(|line| *line == "space/other cancel")
            .count(),
        1
    );
    app.close(false).unwrap();
}
