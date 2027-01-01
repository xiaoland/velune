use super::*;

fn snapshot(service: &crate::ApplicationService, id: &str, cold: bool) -> crate::DeliveredSnapshot {
    let command = if cold {
        crate::Command::ReadConversation {
            runtime_id: "pi".into(),
            conversation_id: id.into(),
        }
    } else {
        crate::Command::ReadSnapshot {
            runtime_id: "pi".into(),
            conversation_id: id.into(),
        }
    };
    match service
        .execute(crate::ClientViewId("real-pi-delete".into()), command)
        .unwrap()
    {
        crate::Response::ReadConversation(result) | crate::Response::ReadSnapshot(result) => result
            .snapshot
            .expect("public reader must return the authoritative snapshot"),
        _ => panic!("unexpected snapshot response"),
    }
}
fn delete(
    service: &crate::ApplicationService,
    current: &crate::DeliveredSnapshot,
    message_id: &str,
    truncate: bool,
) -> crate::DeliveredSnapshot {
    let editable = current
        .follow_up
        .editable
        .iter()
        .find(|item| item.message_id == message_id)
        .expect("the public snapshot must offer this exact message for deletion");
    assert!(
        if truncate {
            editable.delete_following
        } else {
            editable.delete_only
        },
        "public deletion eligibility"
    );
    let revision = editable.revision.clone().expect("public edit revision");
    let response = service
        .execute(
            crate::ClientViewId("real-pi-delete".into()),
            crate::Command::DeleteUserMessage {
                runtime_id: "pi".into(),
                conversation_id: current.conversation.id.clone(),
                message_id: message_id.into(),
                truncate,
                expected_revision: revision,
            },
        )
        .unwrap();
    let crate::Response::DeleteUserMessage(result) = response else {
        panic!("delete response")
    };
    result
        .snapshot
        .expect("command must return its authoritative snapshot")
}
fn close(service: &crate::ApplicationService) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match service.close(true) {
            Ok(()) => return,
            Err(error) if error.code == "busy" && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(error) => panic!("real Pi owner cleanup must complete before reopen: {error}"),
        }
    }
}

#[test]
#[ignore = "requires VELUNE_TEST_PI_BINARY and VELUNE_TEST_NODE_BINARY"]
fn real_pi_sdk_cold_core_deletion_preserves_replies_without_model_turns() {
    let required = |name| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| panic!("explicit real Pi SDK acceptance requires {name}"))
    };
    let cli = PathBuf::from(required("VELUNE_TEST_PI_BINARY"));
    let node = PathBuf::from(required("VELUNE_TEST_NODE_BINARY"));
    let resources = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../agent-runtime/resources")
        .canonicalize()
        .unwrap();
    for truncate in [false, true] {
        let root = velune_test_support::TempRoot::new("core-pi-sdk-delete");
        let agent = root.join("agent");
        let workspace = root.dir("workspace");
        let os_home = root.dir("os-home");
        let source = velune_test_support::write_pi_three_turn_session(
            &agent,
            &workspace,
            "http://127.0.0.1:1/v1",
        );
        if !truncate {
            let mut command = velune_process::command(&node);
            command.args(["--input-type=module","--eval",r#"
import {pathToFileURL} from 'node:url';
const [sdk,binary,source] = process.argv.slice(1);
const {resolvePiSdk} = await import(pathToFileURL(sdk).href);
const {SessionManager} = await resolvePiSdk({binary,runtimeTypeId:'pi-1.0'}).importModule('dist/core/session-manager.js');
const manager = SessionManager.open(source);
const firstUser = manager.getBranch().find(entry => entry.type === "message" && entry.message.role === "user");
manager.appendContextEdit(firstUser.id,{content:'synthetic earlier replacement'});
"#]).arg(resources.join("pi_sdk.mjs")).arg(&cli).arg(&source);
            velune_agent_runtime::execution::ExecutionTarget::Local
                .output(command, None, Some(&os_home))
                .expect("official SDK replacement must complete successfully");
        }
        let options = crate::Options {
            home_directory: root.join("state"),
            resources_directory: resources.clone(),
        };
        let mut service = crate::ApplicationService::open(options.clone()).unwrap();
        register_pi(&service, &cli, &node, &agent, &os_home);
        let id = format!("pi:{}", source.display());
        let current = snapshot(&service, &id, true);
        let users: Vec<_> = current
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .map(|message| message.id.clone())
            .collect();
        assert_eq!(users.len(), 3);
        let texts: Vec<_> = current
            .messages
            .iter()
            .flat_map(|message| {
                message.blocks.iter().filter_map(|block| match block {
                    crate::DeliveredBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
            })
            .collect();
        assert_eq!(
            texts,
            [
                if truncate {
                    "Synthetic user 1"
                } else {
                    "synthetic earlier replacement"
                },
                "Synthetic reply 1",
                "Synthetic user 2",
                "Synthetic reply 2",
                "Synthetic user 3",
                "Synthetic reply 3",
            ]
        );
        let selected = &users[1];
        let boundary = current
            .messages
            .iter()
            .position(|message| &message.id == selected)
            .unwrap();
        let expected: Vec<_> = current
            .messages
            .iter()
            .enumerate()
            .filter(|(index, message)| {
                if truncate {
                    *index < boundary
                } else {
                    &message.id != selected
                }
            })
            .map(|(_, message)| message.id.clone())
            .collect();
        let delivered = delete(&service, &current, selected, truncate);
        assert_eq!(
            delivered.message_ids, expected,
            "SnapshotResult must deliver the same native order"
        );
        assert_eq!(
            delivered
                .transcript_items
                .iter()
                .filter_map(|item| match item {
                    crate::conversation::TranscriptItem::Message { message_id, .. } =>
                        Some(message_id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            expected,
            "delivered transcript rows must retain native order"
        );
        let visible = snapshot(&service, &id, false);
        assert_eq!(visible.conversation.id, id);
        assert_eq!(
            visible
                .messages
                .iter()
                .map(|message| message.id.clone())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            visible
                .transcript_items
                .iter()
                .filter_map(|item| match item {
                    crate::conversation::TranscriptItem::Message { message_id, .. } =>
                        Some(message_id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            expected,
            "actual Core transcript rows must retain native order"
        );
        for reply in visible
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::Assistant)
        {
            assert!(visible.transcript_items.iter().any(|item| matches!(item,
                    crate::conversation::TranscriptItem::Message {message_id,..} if message_id==&reply.id
                )),"retained original closing reply must remain directly visible");
        }
        close(&service);
        service = crate::ApplicationService::open(options.clone()).unwrap();
        let cold = snapshot(&service, &id, true);
        assert_eq!(
            cold.messages
                .iter()
                .map(|message| message.id.clone())
                .collect::<Vec<_>>(),
            expected
        );
        if !truncate {
            let preserved_replacement = |snapshot: &crate::DeliveredSnapshot| {
                assert!(snapshot.messages.iter().find(|message| message.id==users[0]).unwrap().blocks.iter()
                        .any(|block| matches!(block,crate::DeliveredBlock::Text{text} if text=="synthetic earlier replacement")),
                        "branch-local earlier replacement must survive later deletion and truncation");
            };
            preserved_replacement(&cold);
            let reopened = cold;
            let third = &users[2];
            let third_at = reopened
                .messages
                .iter()
                .position(|message| &message.id == third)
                .unwrap();
            let chained_expected: Vec<_> = reopened.messages[..third_at]
                .iter()
                .map(|message| message.id.clone())
                .collect();
            let delivered = delete(&service, &reopened, third, true);
            assert_eq!(
                delivered.message_ids, chained_expected,
                "chained SnapshotResult must never resurrect User2"
            );
            assert_eq!(
                delivered
                    .transcript_items
                    .iter()
                    .filter_map(|item| match item {
                        crate::conversation::TranscriptItem::Message { message_id, .. } =>
                            Some(message_id.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                chained_expected
            );
            let chained = snapshot(&service, &id, false);
            assert_eq!(chained.conversation.id, id);
            assert_eq!(
                chained
                    .messages
                    .iter()
                    .map(|message| message.id.clone())
                    .collect::<Vec<_>>(),
                chained_expected
            );
            assert!(
                !chained
                    .messages
                    .iter()
                    .any(|message| message.id == users[1] || message.id == users[2]),
                "deleted User2 must never resurrect when truncating User3"
            );
            assert_eq!(
                chained
                    .transcript_items
                    .iter()
                    .filter_map(|item| match item {
                        crate::conversation::TranscriptItem::Message { message_id, .. } =>
                            Some(message_id.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                chained_expected,
                "chained truncation rows must retain native order"
            );
            preserved_replacement(&chained);
            close(&service);
            service = crate::ApplicationService::open(options.clone()).unwrap();
            let chained_cold = snapshot(&service, &id, true);
            assert_eq!(
                chained_cold
                    .messages
                    .iter()
                    .map(|message| message.id.clone())
                    .collect::<Vec<_>>(),
                chained_expected
            );
            preserved_replacement(&chained_cold);
            for reply in chained
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::Assistant)
            {
                assert!(chained.transcript_items.iter().any(|item| matches!(item,
                        crate::conversation::TranscriptItem::Message {message_id,..} if message_id==&reply.id)));
            }
        }
        let after = std::fs::read_to_string(&source)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|record| record["type"] == "message")
            .count();
        assert_eq!(
            after, 6,
            "deletion must not send a model prompt or create a native reply"
        );
        assert!(
            std::fs::read_dir(root.join("state/conversation-edits"))
                .unwrap()
                .next()
                .is_some()
        );
        close(&service);
    }
}

#[test]
fn pi_presentation_notices_are_not_native_history_changes() {
    let mut projection = PiProjection::default();
    let mut view: ConversationSnapshot = serde_json::from_value(json!({
            "revision":1,"conversation":{"id":"pi:synthetic","runtimeId":"pi","title":{"source":"native","text":"Synthetic"},"canRename":false,"canDelete":false},
            "contextRuntimeId":"pi","runState":"idle","messages":[],
            "transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
            "actions":{"inputAccess":"editable","canSend":true,"canCancel":false,"canSwitch":true}
        })).unwrap();
    projection.snapshot = Some(view.clone());
    let history = json!({"messages":[
        {"id":"pi:session:user:0","role":"user","content":"original"},
        {"id":"pi:session:reply:0","role":"assistant","content":"reply","stopReason":"stop"},
        {"id":"pi:session:compact:0","role":"compactionSummary","summary":"original summary"}
    ]});
    projection.replace_history(&history);
    view = projection.snapshot.clone().unwrap();
    projection.apply_event(&json!({"type":"extension_error","extensionPath":"synthetic.ts","event":"session_start","error":"synthetic startup failure"}));
    projection.apply_event(&json!({"type":"compaction_start","reason":"manual"}));
    projection.apply_event(&json!({"type":"compaction_end","reason":"manual","result":{}}));
    projection.replace_history(&history);
    let prepared = projection.snapshot.unwrap();
    assert_eq!(prepared.messages.len(), view.messages.len() + 2);
    assert!(
        prepared
            .messages
            .iter()
            .any(|message| message.id.starts_with("pi-compaction-")),
        "the live projection still displays its compaction status"
    );
    assert!(same_edit_history(&view, &prepared.messages));
    assert!(same_edit_history(&prepared, &view.messages));
    for index in 0..view.messages.len() {
        let mut changed = prepared.messages.clone();
        let id = &view.messages[index].id;
        changed
            .iter_mut()
            .find(|message| &message.id == id)
            .unwrap()
            .blocks
            .push(MessageBlock::Text {
                text: "external change".into(),
            });
        assert_eq!(
            same_edit_history(&view, &changed),
            view.messages[index].role != MessageRole::User
        );
    }
    let mut changed = view.messages.clone();
    changed[0].branch_point = Some("another-branch".into());
    assert!(same_edit_history(&view, &changed));
    changed = view.messages.clone();
    changed[0].id = "pi-diagnostic-user-controlled".into();
    assert!(!same_edit_history(&view, &changed));
    changed = view.messages.clone();
    changed.push(view.messages[0].clone());
    assert!(!same_edit_history(&view, &changed));
}

fn register_pi(
    service: &crate::ApplicationService,
    cli: &std::path::Path,
    node: &std::path::Path,
    agent: &std::path::Path,
    os_home: &std::path::Path,
) {
    let runtime = RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Synthetic Pi SDK".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "default".into(),
        settings: serde_json::from_value(json!({
            "binary":cli,"nodeBinary":node,"agentDir":agent,"sessionDir":agent.join("sessions")
        }))
        .unwrap(),
    };
    let execution = crate::RuntimeExecution {
        transport: crate::RuntimeTransport::Local,
        home: crate::RuntimeHome::Existing {
            path: os_home.to_string_lossy().into_owned(),
        },
        remote_resources_directory: None,
    };
    service
        .execute(
            crate::ClientViewId("real-pi-delete".into()),
            crate::Command::UpsertRuntimeWithExecution { runtime, execution },
        )
        .unwrap();
}

#[test]
#[ignore = "requires VELUNE_TEST_PI_BINARY and VELUNE_TEST_NODE_BINARY"]
fn real_pi_sdk_fork_copies_the_whole_execution_and_rechecks_earlier_images() {
    let root = velune_test_support::TempRoot::new("core-pi-sdk-fork");
    let agent = root.join("agent");
    let source = velune_test_support::write_pi_three_turn_session(
        &agent,
        &root.dir("workspace"),
        "http://127.0.0.1:1/v1",
    );
    let mut rows: Vec<Value> = std::fs::read_to_string(&source)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    rows[1]["message"]["content"] = json!([
        {"type":"text","text":"first input"},
        {"type":"image","mimeType":"image/png","data":"iVBORw0KGgo="}
    ]);
    rows[2]["message"]["content"] =
        json!([{"type":"toolCall","id":"r","name":"read","arguments":{"path":"fake"}}]);
    rows[2]["message"]["stopReason"] = json!("toolUse");
    rows[3]["parentId"] = json!("a123bcde");
    rows.insert(3, json!({"type":"message","id":"a123bcde","parentId":"2d862547",
        "timestamp":"2026-11-28T14:12:01.194Z","message":{"role":"toolResult","toolCallId":"r","toolName":"read",
        "isError":false,"content":[{"type":"text","text":"tool result"}],"timestamp":1795875121194_i64}}));
    rows[6]["parentId"] = json!("abcd1234");
    rows.insert(
        6,
        json!({"type":"compaction","id":"abcd1234","parentId":"05e80237",
        "timestamp":"2026-11-28T14:12:01.194Z","summary":"later manual compaction",
        "firstKeptEntryId":"a908a966","tokensBefore":12}),
    );
    let bytes = rows
        .iter()
        .map(|row| format!("{row}\n"))
        .collect::<String>();
    std::fs::write(&source, &bytes).unwrap();
    let options = crate::Options {
        home_directory: root.join("state"),
        resources_directory: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources")
            .canonicalize()
            .unwrap(),
    };
    let service = crate::ApplicationService::open(options.clone()).unwrap();
    register_pi(
        &service,
        &PathBuf::from(std::env::var_os("VELUNE_TEST_PI_BINARY").unwrap()),
        &PathBuf::from(std::env::var_os("VELUNE_TEST_NODE_BINARY").unwrap()),
        &agent,
        &root.dir("os-home"),
    );
    let id = format!("pi:{}", source.display());
    let current = snapshot(&service, &id, true);
    assert_eq!(
        current
            .transcript_turns
            .iter()
            .map(|t| t.can_fork)
            .collect::<Vec<_>>(),
        [false, true, true]
    );
    let fork = |index: usize| {
        service.execute(
            crate::ClientViewId("real-pi-delete".into()),
            crate::Command::ForkConversation {
                runtime_id: "pi".into(),
                conversation_id: id.clone(),
                message_id: current.transcript_turns[index].user_message_id.clone(),
            },
        )
    };
    assert!(fork(0).is_err());
    std::fs::write(&source, bytes.replace("iVBORw0KGgo=", "iVBORw0KGgs=")).unwrap();
    assert!(
        fork(1).is_err(),
        "the earlier input's image changed under the same entry id"
    );
    std::fs::write(&source, &bytes).unwrap();
    let crate::Response::ForkConversation(copied) = fork(1).unwrap() else {
        panic!("missing fork")
    };
    let target = copied.snapshot.expect("opened native branch");
    assert_ne!(target.conversation.id, id);
    assert_eq!(std::fs::read_to_string(&source).unwrap(), bytes);
    close(&service);
    let reopened = crate::ApplicationService::open(options).unwrap();
    let cold = snapshot(&reopened, &target.conversation.id, true);
    for shown in [&target, &cold] {
        assert_eq!(
            shown
                .transcript_turns
                .iter()
                .map(|t| t.can_fork)
                .collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(
            shown
                .messages
                .iter()
                .map(|message| message
                    .blocks
                    .iter()
                    .find_map(|block| match block {
                        crate::DeliveredBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .unwrap_or_default())
                .collect::<Vec<_>>(),
            ["first input", "", "Synthetic user 2", "Synthetic reply 2"]
        );
        assert!(shown.messages[1].blocks.iter().any(|b| matches!(
            b,
            crate::DeliveredBlock::Tool {
                output: Some(_),
                ..
            }
        )));
    }
    close(&reopened);
}
