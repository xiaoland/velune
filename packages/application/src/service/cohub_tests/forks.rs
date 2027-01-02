use super::*;

#[test]
fn cohub_fork_intent_shares_in_flight_fork_and_preserves_external_observation() {
    let root = TempRoot::new("cohub-external-observation");
    fs::write(root.join("cohub_history.mjs"), IN_FLIGHT_FORK_HISTORY).unwrap();
    fs::write(
        root.join("cohub_rpc.mjs"),
        r#"
import json, os, pathlib, sys, time
root = pathlib.Path(__file__).parent
request = json.loads(sys.stdin.readline())
assert request["type"] == "init" and request["nativeId"] == "space/session"

def emit(record): print(json.dumps(record), flush=True)
def await_file(name):
    while not (root / name).exists(): time.sleep(.01)
def message(id, role, text, completed=True, **extra):
    return {"id":id,"role":role,"completed":completed,"blocks":[{"kind":"text","text":text}], **extra}
def snapshot(text, running):
    messages = [message("cohub-user:external", "user", "Cloud prompt"),
                message("cohub-live:external" if running else "cohub-assistant:external",
                        "assistant", text, not running)]
    record = {"id":"cohub-turn:external","kind":"UserTurn","message_ids":[m["id"] for m in messages],
              "outcome":None if running else "completed"}
    queue = [{"id":"cohub-queued:mobile","text":"Mobile follow-up","attachments":[],"steerAvailability":"available"}] if text == "More" else []
    emit({"type":"event","event":"snapshot","snapshot":{
        "nativeId":"space/session","spaceId":"space","sessionId":"session","title":"Cloud session",
        "messages":messages,"executions":{"records":[record]},"turnRunning":running,
        "activeTurnStatus":"running" if running else None,"queuedMessages":queue}})

(root / "observer-pid").write_text(str(os.getpid()))
await_file("connect")
emit({"type":"response","id":request["id"],"ok":True,"data":{"nativeId":"space/session"}})
snapshot("First", True)
await_file("more")
snapshot("More", True)
await_file("final")
snapshot("Final", False)
sys.stdin.read() # The observation owns this process and must release it.
"#,
    )
    .unwrap();

    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("cohub-tab".into());
    crate::service::test_list_every_origin(&app, &view);
    let execute = |command| app.execute(view.clone(), command).unwrap();
    execute(Command::UpsertRuntime {
        runtime: serde_json::from_value(serde_json::json!({
            "id":"cloud", "name":"Cohub", "enabled":true, "typeId":"cohub-10",
            "gatewayId":"default",
            "settings":{"binary":"/usr/bin/false", "nodeBinary":root.executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE),
                        "agentDir": root.to_path_buf()},
        }))
        .unwrap(),
    });
    let runtime_id = "cloud";
    let conversation_id = "cloud:space/session";
    let project = crate::service::test_adopt_cohub_space(&app, &view, runtime_id, "space", "Space");
    let Response::ReadConfiguration(configuration) = execute(Command::ReadConfiguration) else {
        panic!("Cohub directory response");
    };
    let listed = configuration
        .conversations
        .iter()
        .find(|entry| entry.conversation.id == conversation_id);
    assert_eq!(
        listed.and_then(|entry| entry.project.clone()),
        Some(project.clone())
    );
    let Response::OpenConversation(open) = execute(Command::OpenConversation {
        runtime_id: runtime_id.into(),
        conversation_id: conversation_id.into(),
    }) else {
        panic!("open Cohub conversation response");
    };
    let open = open.snapshot.unwrap();
    assert_eq!(open.run_state, RunState::Running);
    assert_eq!(
        open.actions.input_access,
        velune_conversation::InputAccess::Editable
    );
    assert!(open.actions.can_cancel && open.follow_up.can_queue && open.follow_up.can_steer);
    assert_eq!(
        open.transcript_turns
            .iter()
            .map(|turn| turn.can_fork)
            .collect::<Vec<_>>(),
        [true, false, false]
    );
    assert!(open.follow_up.can_fork);
    assert!(open.follow_up.editable.is_empty());
    let observe = || {
        execute(Command::SetObservedConversations {
            conversations: vec![ObservedConversation {
                runtime_id: runtime_id.into(),
                conversation_id: conversation_id.into(),
            }],
        })
    };
    let observer_pid = || {
        until(|| {
            fs::read_to_string(root.join("observer-pid"))
                .ok()
                .filter(|pid| !pid.is_empty())
        })
    };
    observe();
    let pid = observer_pid();

    let (reply, receipt) = mpsc::channel();
    app.sender
        .send(Job::Execute(CommandRequest {
            view: ClientView::Primary(ClientViewId("other-tab".into())),
            context: None,
            command: Box::new(Command::ReadConversationActivity { since: 0 }),
            cancellation: None,
            queued_at: Instant::now(),
            history_completion: app.sender.clone(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::none(),
            reply: reply.into(),
        }))
        .unwrap();
    let other = receipt.recv_timeout(Duration::from_secs(2));
    if other.is_err() {
        fs::write(root.join("connect"), "").unwrap();
    }
    assert!(matches!(
        other.unwrap().unwrap().response,
        Response::ReadConversationActivity(_)
    ));

    execute(Command::SetObservedConversations {
        conversations: vec![],
    });
    wait_for_child_exit(&pid);
    fs::remove_file(root.join("observer-pid")).unwrap();
    observe();
    let pid = observer_pid();
    fs::write(root.join("connect"), "").unwrap();

    let mut cursor = open.cursor;
    let mut progress = |expected: &str| -> DeliveredSnapshot {
        until(|| {
            let Response::ReadSnapshotUpdate(crate::SnapshotUpdate::Changed { snapshot }) =
                execute(Command::ReadSnapshotUpdate {
                    runtime_id: runtime_id.into(),
                    conversation_id: conversation_id.into(),
                    since: cursor,
                })
            else {
                return None;
            };
            cursor = snapshot.cursor;
            snapshot
                .messages
                .iter()
                .any(|message| {
                    message.blocks.iter().any(
                        |block| matches!(block, DeliveredBlock::Text { text } if text == expected),
                    )
                })
                .then_some(snapshot)
        })
    };
    let first = progress("First");
    assert_eq!(first.run_state, RunState::Running);
    assert!(first.actions.can_cancel);
    assert!(!first.actions.can_send);
    assert_eq!(
        first.message_ids,
        [
            "cohub-user:anchor",
            "cohub-user:merged",
            "cohub-user:external",
            "cohub-live:external"
        ]
    );
    assert!(first.follow_up.can_fork);
    assert!(first.follow_up.editable.is_empty());
    let fork = |message_id: &str| Command::ForkConversation {
        runtime_id: runtime_id.into(),
        conversation_id: conversation_id.into(),
        message_id: message_id.into(),
    };
    for message_id in ["cohub-user:merged", "cohub-user:external"] {
        assert!(app.execute(view.clone(), fork(message_id)).is_err());
    }
    assert!(!root.join("forked").exists());
    use crate::service::intent_tests::enqueue;
    let first_fork = enqueue(&app, &view, fork("cohub-user:anchor"));
    until(|| root.join("forked").exists().then_some(()));
    let duplicate = enqueue(&app, &view, fork("cohub-user:anchor"));
    app.execute(view.clone(), Command::ReadComposerOwner)
        .unwrap();
    fs::write(root.join("release-fork"), []).unwrap();
    let Response::ForkConversation(forked) = first_fork
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap()
        .response
    else {
        panic!("fork Cohub conversation response");
    };
    let Response::ForkConversation(shared) = duplicate
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap()
        .response
    else {
        panic!("repeated fork should receive the existing fork");
    };
    assert_eq!(
        shared.snapshot.unwrap().conversation.id,
        "cloud:space/child"
    );
    let forked = forked.snapshot.expect("open fork snapshot");
    assert_eq!(forked.conversation.id, "cloud:space/child");
    assert_eq!(
        forked.conversation.initiator,
        Some(velune_conversation::ConversationInitiator::Human)
    );
    assert_eq!(
        forked.conversation.title.display_text(),
        "Cloud session (1)"
    );
    assert_eq!(forked.run_state, RunState::Idle);
    assert!(forked.actions.can_send);
    assert!(forked.follow_up.editable.is_empty());
    assert!(forked.follow_up.can_fork);
    let marker = "cohub-fork-origin:child";
    assert_eq!(forked.message_ids, ["cohub-user:anchor", marker]);
    assert!(
        forked.transcript_turns[0].segments[0]
            .work_message_ids
            .is_empty()
    );
    assert!(matches!(
        forked.transcript_items.last(),
        Some(velune_conversation::TranscriptItem::Message { message_id, .. }) if message_id == marker
    ));
    assert!(matches!(
        &forked.messages[1].blocks[0],
        DeliveredBlock::Notice { text } if text == "分叉自 [Cloud session](cohub://spaces/space/sessions/session)"
    ));
    let Response::ReadIndexedConversationDirectory(
        crate::IndexedDirectory::Partial {
            snapshot: directory,
            ..
        }
        | crate::IndexedDirectory::Complete {
            snapshot: directory,
        },
    ) = execute(Command::ReadIndexedConversationDirectory)
    else {
        panic!("indexed Cohub directory response");
    };
    let listed = directory
        .conversations
        .iter()
        .find(|entry| entry.conversation.id == forked.conversation.id)
        .expect("registered fork before Cohub list refresh");
    assert_eq!(listed.project.as_deref(), Some(project.as_str()));
    assert_eq!(
        listed.conversation.initiator,
        Some(velune_conversation::ConversationInitiator::Human)
    );
    assert_eq!(observer_pid(), pid);

    fs::write(root.join("more"), "").unwrap();
    let more = progress("More");
    assert_eq!(more.run_state, RunState::Running);
    assert_eq!(more.follow_up.queue[0].id, "cohub-queued:mobile");
    assert_eq!(more.message_ids, first.message_ids);

    fs::write(root.join("final"), "").unwrap();
    let finished = progress("Final");
    assert_eq!(finished.run_state, RunState::Idle);
    assert!(finished.actions.can_send);
    assert_eq!(
        finished.message_ids,
        [
            "cohub-user:anchor",
            "cohub-user:merged",
            "cohub-user:external",
            "cohub-assistant:external"
        ]
    );
    assert!(finished.messages.iter().all(|message| message.completed));
    execute(Command::SetObservedConversations {
        conversations: vec![],
    });
    wait_for_child_exit(&pid);
    app.close(false).unwrap();
}

#[tokio::test]
async fn cohub_forked_history_page_preserves_the_anchor_across_older_cursors() {
    let root = TempRoot::new("cohub-forked-history-page");
    fs::write(root.join("cohub_history.mjs"), r#"
import json, sys
request = json.load(sys.stdin)
runtime = request["runtimeId"]
summary = {"initiator":"human","id":runtime+":space/child","runtimeId":runtime,
           "title":{"source":"native","text":"Child"}}
if request["operation"] == "list":
    result = {"projects":[], "assignments":{}, "conversations":[summary]}
elif request["operation"] == "list_active":
    result = {"activeConversationIds":[]}
else:
    def message(id, role, kind, text):
        return {"id":id,"role":role,"completed":True,"blocks":[{"kind":kind,"text":text}]}
    def user(turn):
        return dict(message("cohub-user:"+turn, "user", "text", turn),branch_point=turn)
    origin = message("cohub-fork-origin:child", "system", "notice", "分叉自 [Parent](cohub://spaces/space/sessions/parent)")
    if request["operation"] == "read_page":
        assert request["nativeId"] == "space/child", request
        before = request.get("before")
        turn, cursor = {None: ("new", "4"), "4": ("anchor", "3"), "3": ("old", None)}[before]
        result = {"summary":summary,"history":{"nativeId":"space/child","title":summary["title"],
                  "messages":[user(turn), origin] if turn == "anchor" else [user(turn)]},
                  "olderCursor":cursor}
    elif request["operation"] == "read":
        assert request["nativeId"] == "space/child", request
        result = {"summary":summary,"history":{"nativeId":"space/child","title":summary["title"],
                  "messages":[user("old"),user("anchor"),origin,user("new")]}}
    elif request["operation"] == "fork":
        assert request["nativeId"] == "space/child" and request["turnId"] in ("new","old"), request
        turn = request["turnId"]
        target = "space/fork-"+turn
        copy = dict(summary,id=runtime+":"+target)
        result = {"summary":copy,"spaceId":"space","history":{"nativeId":target,"title":copy["title"],"messages":[user(turn)]}}
    else:
        raise AssertionError(request)
print(json.dumps(result))
"#).unwrap();
    let app = ApplicationService::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("cohub-page".into());
    app.execute(view.clone(), Command::UpsertRuntime {
        runtime: serde_json::from_value(serde_json::json!({
            "id":"cloud","name":"Cohub","enabled":true,"typeId":"cohub-10","gatewayId":"default",
            "settings":{"binary":"/usr/bin/false","nodeBinary":root.executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE),
                        "agentDir":root.to_path_buf()},
        })).unwrap(),
    }).unwrap();
    let read = |before| {
        let Response::ReadConversationHistoryPage(Some(page)) = app
            .execute(
                view.clone(),
                Command::ReadConversationHistoryPage {
                    runtime_id: "cloud".into(),
                    conversation_id: "cloud:space/child".into(),
                    before,
                    retain: false,
                },
            )
            .unwrap()
        else {
            panic!("forked Cohub history must remain paginated");
        };
        page
    };
    let newest = read(None);
    let anchor = read(newest.older_cursor.clone());
    let oldest = read(anchor.older_cursor.clone());
    assert!(oldest.older_cursor.is_none());
    assert_eq!(newest.snapshot.message_ids, ["cohub-user:new"]);
    assert_eq!(
        anchor.snapshot.message_ids,
        ["cohub-user:anchor", "cohub-fork-origin:child"]
    );
    assert_eq!(oldest.snapshot.message_ids, ["cohub-user:old"]);
    assert_eq!(
        anchor.snapshot.transcript_turns[0].segments[0].work_message_ids,
        Vec::<String>::new()
    );
    for page in [&newest, &oldest] {
        assert!(page.snapshot.transcript_turns[0].can_fork);
    }
    let retain = || {
        app.execute(
            view.clone(),
            Command::ReadConversationHistoryPage {
                runtime_id: "cloud".into(),
                conversation_id: "cloud:space/child".into(),
                before: None,
                retain: true,
            },
        )
        .unwrap()
    };
    retain();
    let Response::ForkConversation(forked) = app
        .execute(
            view.clone(),
            Command::ForkConversation {
                runtime_id: "cloud".into(),
                conversation_id: "cloud:space/child".into(),
                message_id: "cohub-user:new".into(),
            },
        )
        .unwrap()
    else {
        panic!("new page fork response")
    };
    assert_eq!(
        forked.snapshot.unwrap().conversation.id,
        "cloud:space/fork-new"
    );
    retain();
    use velune_mcp::{Object, Reference, Scope};
    app.bind_mcp_device("cohub-fork-plan".into()).unwrap();
    let reference = Reference::new(
        "cohub-fork-plan",
        Object::Conversation("cloud:space/child".into()),
    )
    .to_string();
    let request = serde_json::from_value(serde_json::json!({"type":"conversation","arguments":{
        "action":"fork","conversation_ref":reference,"message_id":"cohub-user:old","idempotency_key":"old-page"
    }})).unwrap();
    let forked = app
        .call_mcp(
            crate::McpCaller::remote("manager".into(), Scope::SessionControl),
            request,
        )
        .await
        .unwrap();
    assert!(
        forked["conversation_ref"]
            .as_str()
            .unwrap()
            .contains("fork-old"),
        "{forked:?}"
    );
    app.close(false).unwrap();
}

const IN_FLIGHT_FORK_HISTORY: &str = r#"
import json, pathlib, sys, time
request = json.load(sys.stdin)
summary = {"initiator":"human","id":"cloud:space/session","runtimeId":"cloud","title":{"source":"native","text":"Cloud session"}}
child = {"id":"cloud:space/child","runtimeId":"cloud","title":{"source":"native","text":"Cloud session (1)"},"initiator":"automation"}
def message(id, role, text, **extra):
    return {"id":id,"role":role,"completed":True,"blocks":[{"kind":"text","text":text}], **extra}
anchor = message("cohub-user:anchor", "user", "Eligible settled prompt", branch_point="anchor")
merged = message("cohub-user:merged", "user", "Ineligible direct generation")
external = message("cohub-user:external", "user", "Cloud prompt")
running = not pathlib.Path(__file__).with_name("final").exists()
if request["operation"] == "list_active":
    result = {"activeConversationIds":[summary["id"]] if running else []}
elif request["operation"] == "list":
    result = {"projects":[{"id":"space","name":"Cloud Space","roots":[],"kind":{
        "kind":"cohubSpace","slug":None,"isDefault":True,"runtime":{"kind":"cloud","connected":False,"harnesses":["cohub"]}}}],
        "assignments":{summary["id"]:"space"},"conversations":[summary],
        "cohubAccount":{"id":"account","spaceIds":["space"]}}
elif request["operation"] == "read":
    assert request["nativeId"] == "space/session", request
    result = {"summary":summary,"history":{"nativeId":"space/session","title":summary["title"],
              "messages":[anchor,merged,external],"activeTurnStatus":"running" if running else None}}
elif request["operation"] == "fork":
    assert request["nativeId"] == "space/session" and request["turnId"] == "anchor", request
    assert request["title"] == "Cloud session (1)" and request["runtimeId"] == "cloud", request
    pathlib.Path(__file__).with_name("forked").touch(exist_ok=False)
    release = pathlib.Path(__file__).with_name("release-fork")
    deadline = time.monotonic() + 10
    while not release.exists() and time.monotonic() < deadline:
        time.sleep(.01)
    assert release.exists()
    marker = {"id":"cohub-fork-origin:child","role":"system","completed":True,
              "blocks":[{"kind":"notice","text":"分叉自 [Cloud session](cohub://spaces/space/sessions/session)"}]}
    result = {"summary":child,"spaceId":"space","history":{"nativeId":"space/child","title":child["title"],
              "messages":[anchor,marker],"executions":{"records":[{"id":"anchor","kind":"UserTurn",
              "message_ids":[anchor["id"]],"outcome":"failed"}]}}}
else:
    raise AssertionError(request["operation"])
print(json.dumps(result))
"#;
