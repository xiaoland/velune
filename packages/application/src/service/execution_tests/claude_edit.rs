use super::*;
use crate::{
    DeliveredSnapshot, SnapshotUpdate,
    conversation::{MessageRole, RunState},
};
use velune_application_api::{ConversationWatch, ObservedConversation};

#[test]
fn claude_cancelled_editor_does_not_lose_the_source_transcript_after_replacement() {
    let fixture = Fixture(TempRoot::new("claude-edit-observer"));
    fixture
        .0
        .executable("claude", include_str!("fixtures/claude_edit.py"));
    let mut app = open_control_service(&fixture);
    let view = ClientViewId("device".into());
    let execute = |app: &ApplicationService, command| app.execute(view.clone(), command).unwrap();
    execute(
        &app,
        Command::UpsertRuntimeWithExecution {
            runtime: crate::config::RuntimeInstance {
                enabled: true,
                id: "synthetic".into(),
                name: "Synthetic Claude".into(),
                type_id: crate::conversation::RuntimeKind::ClaudeCode,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    (
                        "binary".into(),
                        fixture.0.join("claude").display().to_string(),
                    ),
                    (
                        "agentDir".into(),
                        fixture.0.join("native").display().to_string(),
                    ),
                ]),
            },
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    );
    let Response::CreateConversation(created) = execute(
        &app,
        Command::CreateConversation {
            runtime_id: "synthetic".into(),
            cwd: Some(fixture.0.display().to_string()),
            temporary: false,
            project: None,
            selection: None,
        },
    ) else {
        panic!("create response")
    };
    let id = created.snapshot.unwrap().conversation.id;
    let send = |app: &ApplicationService, text| {
        execute(
            app,
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                target_runtime_id: "synthetic".into(),
                selection: None,
                turn: control_turn(text),
            },
        )
    };
    let open = |app: &ApplicationService| {
        let address = || ("synthetic".to_string(), id.clone());
        let (runtime_id, conversation_id) = address();
        if let Response::ReadConversationHistoryPage(Some(page)) = execute(
            app,
            Command::ReadConversationHistoryPage {
                runtime_id,
                conversation_id,
                before: None,
                retain: true,
            },
        ) {
            return page.snapshot;
        }
        let (runtime_id, conversation_id) = address();
        let Response::ReadConversation(result) = execute(
            app,
            Command::ReadConversation {
                runtime_id,
                conversation_id,
            },
        ) else {
            panic!("read response")
        };
        result.snapshot.unwrap()
    };
    let observe = |app: &ApplicationService, visible| {
        execute(
            app,
            Command::SetObservedConversations {
                conversations: if visible {
                    vec![ObservedConversation {
                        runtime_id: "synthetic".into(),
                        conversation_id: id.clone(),
                    }]
                } else {
                    vec![]
                },
            },
        )
    };
    let edit = |app: &ApplicationService, snapshot: &DeliveredSnapshot, text| {
        let message = snapshot
            .messages
            .iter()
            .find(|m| m.role == MessageRole::User)
            .unwrap();
        let editable = snapshot
            .follow_up
            .editable
            .iter()
            .find(|e| e.message_id == message.id)
            .unwrap();
        assert!(editable.in_place);
        execute(
            app,
            Command::EditMessage {
                submission_id: None,
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                message_id: message.id.clone(),
                expected_revision: editable.revision.clone(),
                placement: velune_conversation::EditPlacement::InPlace,
                target_runtime_id: None,
                selection: None,
                turn: control_turn(text),
            },
        );
    };
    observe(&app, true);
    send(&app, "original");
    let original = settled_source(&app, &id, 1);
    edit(&app, &original, "first replacement");
    settled_source(&app, &id, 1);
    send(&app, "second question");
    settled_source(&app, &id, 2);
    app.close(true).unwrap();
    app = open_control_service(&fixture);
    observe(&app, true);
    let source = open(&app);
    observe(&app, false);
    // The first editor reads the same logical transcript and then is cancelled.
    assert_eq!(open(&app).message_ids, source.message_ids);
    observe(&app, true);
    let editor = open(&app);
    assert_eq!(editor.message_ids, source.message_ids);
    let watch = |cursor| Command::AwaitChanges {
        list: None,
        composer: None,
        topics: vec![],
        wait_ms: 500,
        conversations: vec![ConversationWatch {
            observation_cursor: 0,
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            since: cursor,
        }],
    };
    let mut pending = request_later(&app, "device", watch(source.cursor));
    edit(&app, &editor, "second replacement");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut cursor = source.cursor;
    loop {
        let Response::AwaitChanges(notice) = pending
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
        else {
            panic!("watch response")
        };
        for change in notice.conversations {
            match change.update {
                SnapshotUpdate::Absent => {
                    panic!("source tab lost the logical conversation during replacement")
                }
                SnapshotUpdate::Unchanged => {}
                SnapshotUpdate::Changed { snapshot } => {
                    assert_eq!(snapshot.conversation.id, id);
                    cursor = snapshot.cursor;
                    if snapshot.run_state == RunState::Idle && snapshot.messages.iter().any(|row| row.role == MessageRole::User && row.blocks.iter().any(|block| matches!(block, crate::DeliveredBlock::Text { text } if text == "second replacement"))) {
                        app.close(true).unwrap();
                        return;
                    }
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "source never received the completed replacement"
        );
        pending = request_later(&app, "device", watch(cursor));
    }
}

fn settled_source(app: &ApplicationService, id: &str, user_count: usize) -> DeliveredSnapshot {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = control_snapshot(app, id);
        if snapshot.run_state == RunState::Idle
            && snapshot
                .messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .count()
                == user_count
            && snapshot.follow_up.editable.iter().any(|e| e.in_place)
        {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "source did not settle: {snapshot:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
