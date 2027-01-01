use super::*;

#[test]
fn cohub_creation_and_first_turn_resolve_the_exact_agent_address() {
    use velune_application_api::{FirstTurn, FirstTurnOutcome};
    for address in [
        "cohub-1",
        "cohub-1#claude@rt-9",
        "unknown-create-agent",
        "cohub-1#claude@rt-old",
    ] {
        let root = TempRoot::new("cohub-create-address-matrix");
        fs::write(
            root.join("cohub_history.mjs"),
            include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
        )
        .unwrap();
        fs::write(
            root.join("cohub_rpc.mjs"),
            include_str!("../../../../test-support/fixtures/cohub/address_rpc.py"),
        )
        .unwrap();
        let app = open_cohub_agent_fixture(&root);
        let view = ClientViewId("cohub-four-create-addresses".into());
        import_cohub_fixture_agent(&root, &app, &view);
        let mut expected_prompt = false;
        for command in [
            Command::CreateConversation {
                runtime_id: address.into(),
                cwd: None,
                temporary: false,
                project: None,
                selection: None,
            },
            Command::CreateConversationWithTurn {
                runtime_id: address.into(),
                cwd: None,
                temporary: false,
                project: None,
                selection: Some(crate::ModelSelection::Native {
                    provider_id: None,
                    model_id: "matrix-model".into(),
                }),
                first_turn: FirstTurn {
                    submission_id: None,
                    target_runtime_id: address.into(),
                    composer: None,
                    turn: crate::ComposedTurn {
                        ignore_daily_limit: false,
                        text: "Synthetic address prompt".into(),
                        effort: None,
                        permission_mode: None,
                        attachments: Vec::new(),
                    },
                },
            },
        ] {
            let kind = command.kind();
            match (address, app.execute(view.clone(), command)) {
                ("unknown-create-agent", Err(error)) => assert!(
                    error
                        .message
                        .ends_with("（代理地址：unknown-create-agent）"),
                    "{kind:?}: {error}"
                ),
                ("cohub-1#claude@rt-old", Err(error)) => assert_eq!(
                    error.code, "cohub_registration_mismatch",
                    "{kind:?}: {error}"
                ),
                ("cohub-1" | "cohub-1#claude@rt-9", Ok(Response::CreateConversation(result))) => {
                    let snapshot = result.snapshot.unwrap();
                    assert_eq!(snapshot.conversation.id, "cohub-1:space/session");
                    assert_eq!(snapshot.conversation.runtime_id, "cohub-1");
                }
                (
                    "cohub-1" | "cohub-1#claude@rt-9",
                    Ok(Response::CreateConversationWithTurn(result)),
                ) => {
                    assert_eq!(
                        result.created.snapshot.unwrap().conversation.id,
                        "cohub-1:space/session"
                    );
                    assert!(
                        matches!(result.turn, FirstTurnOutcome::Sent { .. }),
                        "{:?}",
                        result.turn
                    );
                    expected_prompt = true;
                }
                (_, Err(error)) => panic!("{kind:?} {address}: {error}"),
                (_, Ok(_)) => panic!("{kind:?} incorrectly used {address}"),
            }
        }
        let log = root.join("address-prompts.jsonl");
        if expected_prompt {
            let contents = fs::read_to_string(log).unwrap();
            assert_eq!(contents.lines().count(), 1);
            let prompt: serde_json::Value = serde_json::from_str(&contents).unwrap();
            assert_eq!(prompt["source"].as_str(), Some("desktop"));
            let expected_harness = (address != "cohub-1").then_some("claude");
            assert_eq!(
                prompt["harness"].as_str(),
                expected_harness,
                "{address}: {prompt}"
            );
        } else {
            assert!(!log.exists(), "invalid address prompted Cohub: {address}");
        }
    }
}

#[test]
fn ws_effect_cohub_first_turn_binds_the_ack_identity_before_client_promotion() {
    delayed_cohub_first_turn(DelayedCohubIdentity::Ack);
}

#[test]
fn ws_effect_cohub_first_turn_binds_the_stream_identity_before_ack() {
    delayed_cohub_first_turn(DelayedCohubIdentity::Stream);
}

#[test]
fn ws_effect_cohub_first_turn_preserves_the_draft_when_send_is_rejected_before_identity() {
    delayed_cohub_first_turn(DelayedCohubIdentity::Rejected);
}

fn delayed_cohub_first_turn(identity: DelayedCohubIdentity) {
    use velune_application_api::{
        ComposerContextKey, ComposerInputContent, ComposerInputOperation, ComposerTargetChoices,
        FirstTurn, FirstTurnComposer, FirstTurnOutcome,
    };

    let root = TempRoot::new("cohub-delayed-first-turn");
    match identity {
        DelayedCohubIdentity::Stream => {
            root.touch("send-identity-before-ack");
        }
        DelayedCohubIdentity::Rejected => {
            root.touch("reject-first-prompt");
        }
        DelayedCohubIdentity::Ack => (),
    }
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    fs::write(
        root.join("cohub_rpc.mjs"),
        r#"
import json, pathlib, sys, time

def emit(record):
    print(json.dumps(record), flush=True)

for line in sys.stdin:
    call = json.loads(line)
    operation = call['type']
    data = {}
    if operation == 'init':
        assert call.get('nativeId') is None
        emit({'type': 'event', 'event': 'snapshot', 'snapshot': {
            'title': 'Delayed identity fixture', 'turnRunning': False,
            'messages': [], 'executions': {'records': []},
        }})
    elif operation == 'send':
        home = pathlib.Path(__file__).parent
        if (home / 'reject-first-prompt').exists():
            emit({'type': 'response', 'id': call['id'], 'ok': False,
                  'code': 'prompt_not_sent', 'error': 'synthetic rejection'})
            continue
        with (home / 'first-turn-accepted').open('a') as accepted:
            accepted.write('accepted\n')
        if (home / 'send-identity-before-ack').exists():
            emit({'type': 'event', 'event': 'stream_update', 'update': {
                'nativeId': 'space/session', 'spaceId': 'space', 'sessionId': 'session',
                'turnRunning': False,
            }})
            for _ in range(200):
                store = json.loads((home / 'composer-inputs.json').read_text())
                if any(item['conversationId'] == 'cohub-1:space/session'
                       for item in store['state']['creations']):
                    break
                time.sleep(0.025)
            else:
                raise AssertionError('association must persist before prompt ACK')
        data = {'nativeId': 'space/session', 'spaceId': 'space', 'sessionId': 'session',
                'turnId': 'first-turn', 'turnRunning': False}
    elif operation != 'shutdown':
        raise AssertionError(operation)
    emit({'type': 'response', 'id': call['id'], 'ok': True, 'data': data})
    if operation == 'shutdown':
        break
"#,
    )
    .unwrap();
    let view = ClientViewId("cohub-first-turn-originator".into());
    let app = open_cohub_agent_fixture(&root);
    import_cohub_fixture_agent(&root, &app, &view);
    let manage = |operation| {
        app.execute(view.clone(), Command::ManageComposerInputs { operation })
            .unwrap()
    };
    let Response::ManageComposerInputs(initial) = manage(ComposerInputOperation::Read {
        since_revision: None,
    }) else {
        panic!("expected composer state");
    };
    let owner = initial.state.unwrap().owner_id;
    let draft = "draft:cohub-first-turn-originator".to_owned();
    let input = "22727bc3-157a-4cc7-8502-ff0c1b9ea93a".to_owned();
    let Response::UploadComposerAttachment(attachment) = app
        .execute(
            view.clone(),
            Command::UploadComposerAttachment {
                name: "first-turn.txt".into(),
                bytes: b"synthetic draft attachment".to_vec(),
            },
        )
        .unwrap()
    else {
        panic!("expected attachment");
    };
    let seed = ComposerInputContent {
        text: "Cohub delayed identity".into(),
        attachments: vec![attachment],
    };
    manage(ComposerInputOperation::Ensure {
        context: ComposerContextKey::Conversation {
            owner_id: owner.clone(),
            conversation_id: draft.clone(),
        },
        input_id: input.clone(),
        seed: seed.clone(),
    });
    let choices = ComposerTargetChoices {
        runtime_id: Some("cohub-1".into()),
        runtime_owner_id: Some(owner.clone()),
        choice_edited: true,
        ..Default::default()
    };
    let Response::CreateConversationWithTurn(result) = app
        .execute(
            view.clone(),
            Command::CreateConversationWithTurn {
                runtime_id: "cohub-1".into(),
                cwd: None,
                temporary: false,
                project: None,
                selection: None,
                first_turn: FirstTurn {
                    submission_id: None,
                    target_runtime_id: "cohub-1".into(),
                    composer: Some(FirstTurnComposer {
                        input_id: input.clone(),
                        owner_id: owner.clone(),
                        choices: Some(choices.clone()),
                        source_draft_id: Some(draft.clone()),
                    }),
                    turn: crate::ComposedTurn {
                        ignore_daily_limit: false,
                        text: seed.text.clone(),
                        effort: None,
                        permission_mode: None,
                        attachments: Vec::new(),
                    },
                },
            },
        )
        .unwrap()
    else {
        panic!("expected first-turn result");
    };
    app.close(false).unwrap();
    drop(app);

    let restarted = open_cohub_agent_fixture(&root);
    let Response::ManageComposerInputs(restored) = restarted
        .execute(
            view,
            Command::ManageComposerInputs {
                operation: ComposerInputOperation::Read {
                    since_revision: None,
                },
            },
        )
        .unwrap()
    else {
        panic!("expected restored composer state");
    };
    let restored = restored.state.unwrap();
    assert!(
        restored
            .inputs
            .iter()
            .any(|saved| saved.id == input && saved.content == seed)
    );
    if matches!(identity, DelayedCohubIdentity::Rejected) {
        assert!(matches!(result.turn, FirstTurnOutcome::NotSent { .. }));
        assert!(result.created.snapshot.is_none() && result.composer.is_none());
        assert!(!root.join("first-turn-accepted").exists());
        assert!(
            !restored
                .creations
                .iter()
                .any(|creation| creation.input_id == input)
        );
        let local = ComposerContextKey::Conversation {
            owner_id: owner,
            conversation_id: draft,
        };
        assert!(
            restored
                .bindings
                .iter()
                .any(|binding| binding.context == local && binding.input_id == input)
        );
        return;
    }
    assert!(
        matches!(result.turn, FirstTurnOutcome::Sent { .. }),
        "fixture must accept the first turn"
    );
    assert_eq!(
        fs::read_to_string(root.join("first-turn-accepted"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let native = ComposerContextKey::Conversation {
        owner_id: owner.clone(),
        conversation_id: "cohub-1:space/session".into(),
    };
    assert_eq!(
        restored
            .creations
            .iter()
            .filter(|creation| creation.input_id == input)
            .map(|creation| creation.conversation_id.as_str())
            .collect::<Vec<_>>(),
        ["cohub-1:space/session"],
        "the accepted native identity must be bound before the client applies its reply"
    );
    assert!(
        result.composer.is_some(),
        "the host must report the persisted association"
    );
    assert_eq!(
        result.created.snapshot.unwrap().conversation.id,
        "cohub-1:space/session"
    );
    assert!(!restored.bindings.iter().any(|binding| {
        matches!(&binding.context, ComposerContextKey::Conversation { conversation_id, .. } if conversation_id == &draft)
    }));
    assert!(
        restored
            .bindings
            .iter()
            .any(|binding| binding.context == native && binding.input_id == input)
    );
    assert!(
        restored
            .targets
            .iter()
            .any(|target| target.context == native && target.choices == choices)
    );
}

pub(super) const CACTIVITY: i64 = 1_767_225_600_000;

// Lists, summaries and reads all report the same activity; every call is logged.
pub(super) const ACTIVITY_HELPER: &str = r#"
import json, pathlib, sys, time
request = json.load(sys.stdin)
op = request["operation"]
root = pathlib.Path(__file__).parent
with (root / "ops").open("a") as log:
    log.write(op + "\n")
title = root / "title"
summary = {"initiator":"human","id":"cohub-1:space/session","runtimeId":"cohub-1","updatedAtUnixMs":1767225600000,
    "title":{"source":"native","text":title.read_text() if title.exists() else "Synthetic"}}
if op == "list":
    result = {"projects":[{"id":"space","name":"Test Space","kind":{"kind":"cohubSpace",
        "runtime":{"kind":"local","connected":True,"runtimeId":"rt-9","harnesses":["claude"],"approvalModes":{"claude":[]}}}}],
        "assignments":{summary["id"]:"space"},"conversations":[summary]}
elif op == "list_active":
    result = {"activeConversationIds":[summary["id"]] if (root / "running").exists() else []}
elif op == "summary":
    result = {"summary":summary,"archived":(root / "archived").exists()}
elif op in ("read", "read_page"):
    result = {"summary":summary,"history":{"nativeId":"space/session","title":summary["title"],
        "messages":[{"id":"cohub-user:one","role":"user","completed":True,"blocks":[{"kind":"text","text":"hello"}]}]}}
    if (root / "running").exists():
        result["history"].update(activeTurnStatus="running", activeTurnId="activity-turn")
elif op in ("rename", "archive", "unarchive"):
    if (root / f"gate-{op}").exists():
        (root / f"{op}-entered").touch()
        deadline = time.monotonic() + 8
        while not (root / f"{op}-release").exists():
            assert time.monotonic() < deadline, f"fixture did not release {op}"
            time.sleep(0.01)
    if op == "rename":
        title.write_text(request["title"])
    elif op == "archive":
        (root / "archived").touch()
    else:
        (root / "archived").unlink(missing_ok=True)
    result = {}
else:
    raise AssertionError(op)
print(json.dumps(result))
"#;

#[test]
fn delayed_native_creation_includes_the_space_but_an_existing_reply_does_not() {
    for stream in [false, true] {
        let root = TempRoot::new("cohub-project-creation");
        fs::write(
            root.join("cohub_history.mjs"),
            include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
        )
        .unwrap();
        fs::write(
            root.join("cohub_rpc.mjs"),
            r#"
import json, pathlib, sys

home = pathlib.Path(__file__).parent
native = None

def emit(record):
    print(json.dumps(record), flush=True)

for line in sys.stdin:
    call = json.loads(line)
    operation = call['type']
    data = {}
    if operation == 'init':
        native = call.get('nativeId')
        emit({'type': 'event', 'event': 'snapshot', 'snapshot': {
            'nativeId': native, 'title': 'Cohub project', 'turnRunning': False,
            'messages': [], 'executions': {'records': []},
        }})
    elif operation == 'send':
        if native is None:
            native = 'space/session'
            data = {'nativeId': native, 'spaceId': 'space', 'sessionId': 'session',
                    'turnId': 'first', 'turnRunning': False}
            if (home / 'stream-first').exists():
                emit({'type': 'event', 'event': 'stream_update', 'update': dict(data)})
                data = {'turnId': 'first', 'turnRunning': False}
        else:
            data = {'turnId': 'existing', 'turnRunning': False}
    elif operation != 'shutdown':
        raise AssertionError(operation)
    emit({'type': 'response', 'id': call['id'], 'ok': True, 'data': data})
    if operation == 'shutdown':
        break
"#,
        )
        .unwrap();
        if stream {
            root.touch("stream-first");
        }
        let view = ClientViewId("cohub-project-creation".into());
        let app = open_cohub_agent_fixture(&root);
        import_cohub_fixture_agent(&root, &app, &view);
        let _organization = || -> crate::config::ConversationOrganization {
            let data: serde_json::Value = serde_json::from_slice(
                &fs::read(root.join("conversation-organization.json")).unwrap(),
            )
            .unwrap();
            serde_json::from_value(data["organization"].clone()).unwrap()
        };
        let send = |id: String| Command::SendTurn {
            submission_id: None,
            source_runtime_id: "cohub-1".into(),
            conversation_id: id,
            target_runtime_id: "cohub-1".into(),
            selection: None,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "Synthetic project prompt".into(),
                effort: None,
                permission_mode: None,
                attachments: vec![],
            },
        };
        app.execute(view.clone(), send("cohub-1:space/session".into()))
            .unwrap();
        let Response::CreateConversation(created) = app
            .execute(
                view.clone(),
                Command::CreateConversation {
                    runtime_id: "cohub-1".into(),
                    cwd: None,
                    temporary: false,
                    project: None,
                    selection: None,
                },
            )
            .unwrap()
        else {
            panic!("expected a Cohub draft");
        };
        let draft = created.snapshot.unwrap();
        assert!(draft.resource_id.is_none());
        app.execute(view, send(draft.conversation.id)).unwrap();
        app.close(true).unwrap();
    }
}
