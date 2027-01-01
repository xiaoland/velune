use super::*;

fn exercise_detached_disconnect(finishes_offline: bool, linked: bool) {
    use crate::config::{ConversationCutoff, ConversationLink, ConversationSegmentReference};
    use serde_json::json;
    use velune_conversation::{Message, RuntimeRetry, TurnOutcome};

    let fixture = Fixture::new();
    fixture.touch("trace-relays");
    fixture.touch("finish-when-released");
    let resuming = !finishes_offline && !linked;
    if resuming {
        fixture.touch("fail-once");
    }
    let mut app = fixture.open();
    fixture.configure(&mut app, false);
    let linked_id = "linked-detached";
    let mut prefix_id = None;
    let cwd = fixture.root.path().to_str().unwrap();
    if linked {
        let project: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let root = app
            .runtime
            .execution_context(
                app.runtime
                    .resolve_runtime_address(RUNTIME)
                    .configured_instance()
                    .unwrap(),
            )
            .unwrap()
            .agent_dir
            .join("projects")
            .join(project);
        fs::create_dir_all(&root).unwrap();
        let mut segments = Vec::new();
        for (uuid, text) in [
            ("00000000-0000-4000-8000-000000000001", "sealed prefix"),
            ("00000000-0000-4000-8000-000000000002", "previous tail"),
        ] {
            let message_id = format!("user-{uuid}");
            let record = json!({
                "type": "user", "uuid": message_id, "sessionId": uuid,
                "cwd": fixture.root.path(), "message": {"role": "user", "content": text},
            });
            fs::write(root.join(format!("{uuid}.jsonl")), format!("{record}\n")).unwrap();
            let cutoff = if segments.is_empty() {
                let message: Message = serde_json::from_value(json!({
                    "id": message_id, "role": "user", "completed": true,
                    "blocks": [{"kind":"text","text":text}],
                }))
                .unwrap();
                Some(ConversationCutoff {
                    message_count: 1,
                    prefix_digest: continuation::prefix_digest(&[message]).unwrap(),
                })
            } else {
                None
            };
            segments.push(ConversationSegmentReference {
                runtime_instance_id: RUNTIME.into(),
                runtime_type_id: RuntimeKind::ClaudeCode,
                native_conversation_id: format!("{RUNTIME}:{uuid}"),
                cwd: Some(cwd.into()),
                cutoff,
                handoff: None,
                imported: None,
                excluded_message_ids: Vec::new(),
                message_origins: Default::default(),
                deleted: false,
            });
        }
        app.runtime
            .store_links(vec![ConversationLink {
                id: linked_id.into(),
                segments,
            }])
            .unwrap();
    }
    app.close().unwrap();
    drop(app);

    let service = ApplicationService::open(fixture.options()).unwrap();
    let execute = |command| service.execute(fixture.view.clone(), command).unwrap();
    let id = if linked {
        let Response::OpenConversation(open) = execute(Command::OpenConversation {
            runtime_id: RUNTIME.into(),
            conversation_id: linked_id.into(),
        }) else {
            panic!("linked conversation");
        };
        let snapshot = open.snapshot.unwrap();
        prefix_id = snapshot.messages.iter().find_map(|message| {
            message
                .blocks
                .iter()
                .any(|block| {
                    matches!(block,
                        DeliveredBlock::Text { text } if text == "sealed prefix"
                    )
                })
                .then(|| message.id.clone())
        });
        assert!(prefix_id.is_some());
        linked_id.into()
    } else {
        let Response::CreateConversation(created) = execute(Command::CreateConversation {
            runtime_id: RUNTIME.into(),
            cwd: Some(cwd.into()),
            temporary: false,
            project: None,
            selection: None,
        }) else {
            panic!("new detached conversation");
        };
        created.snapshot.unwrap().conversation.id
    };
    execute(Command::SetObservedConversations {
        conversations: vec![velune_application_api::ObservedConversation {
            runtime_id: RUNTIME.into(),
            conversation_id: id.clone(),
        }],
    });
    let Response::SendTurn(sent) = execute(Fixture::send_command(&id)) else {
        panic!("guest turn admission");
    };
    let sent = sent.snapshot.unwrap();
    assert!(!sent.follow_up.guest_connection_lost);
    let mut cursor = sent.cursor;
    let registry = || {
        serde_json::from_str::<serde_json::Value>(&fixture.root.read("app/detached-turns.json"))
            .unwrap()
    };
    if resuming {
        wait_until(|| registry() == json!({}));
        let Response::ResumeTurn(resumed) = execute(Command::ResumeTurn {
            runtime_id: RUNTIME.into(),
            conversation_id: id.clone(),
            selection: None,
            effort: None,
            permission_mode: None,
        }) else {
            panic!("resume after synthetic rate limit");
        };
        let resumed = resumed.snapshot.unwrap();
        assert_eq!(resumed.run_state, RunState::Running);
        assert!(resumed.messages.iter().flat_map(|message| &message.blocks).any(|block|
            matches!(block, DeliveredBlock::RuntimeFailure { detail, retry: None, .. }
                if detail.contains("5-hour limit"))));
        cursor = resumed.cursor;
    }
    let other_view = ClientViewId("other-tab".into());
    let Response::CreateConversation(other) = service
        .execute(
            other_view.clone(),
            Command::CreateConversation {
                runtime_id: RUNTIME.into(),
                cwd: Some(cwd.into()),
                temporary: false,
                project: None,
                selection: None,
            },
        )
        .unwrap()
    else {
        panic!("conversation in another tab");
    };
    assert!(!registry().as_object().unwrap().is_empty());
    wait_until(|| {
        fixture.root.join("child-pid").exists() && fixture.root.join("relay-pid").exists()
    });
    fixture.touch("offline");
    let relay_pid = fixture.root.read("relay-pid");
    assert!(
        velune_process::command("kill")
            .args(["-TERM", &relay_pid])
            .status()
            .unwrap()
            .success()
    );
    wait_until(|| fixture.root.join("offline-attempt").exists());
    assert!(fixture.child_running());
    let frozen = poll_tab(&service, &fixture.view, &id, &mut cursor).unwrap();
    assert_eq!(frozen.run_state, RunState::Idle);
    assert!(frozen.follow_up.guest_connection_lost);
    assert!(!frozen.actions.can_send);
    assert!(!frozen.actions.can_cancel);
    assert_eq!(frozen.transcript_turns.last().unwrap().outcome, None);
    assert!(
        !frozen
            .messages
            .iter()
            .flat_map(|message| &message.blocks)
            .any(|block| matches!(block, DeliveredBlock::Notice { .. })),
        "disconnect must not add a notice to the transcript"
    );
    service
        .execute(
            other_view,
            Command::ReadSnapshot {
                runtime_id: RUNTIME.into(),
                conversation_id: other.snapshot.unwrap().conversation.id,
            },
        )
        .unwrap();
    fixture.touch("progress");
    wait_until(|| fixture.root.join("progress-written").exists());
    if finishes_offline {
        fixture.touch("release");
        wait_until(|| fixture.root.join("completed").exists() && !fixture.child_running());
    }
    fs::remove_file(fixture.root.join("offline")).unwrap();
    if finishes_offline {
        wait_until(|| registry() == json!({}));
    } else {
        wait_until(|| fixture.root.read("relay-pid") != relay_pid);
    }
    let mut recovered = None;
    wait_until(|| {
        let Some(update) = poll_tab(&service, &fixture.view, &id, &mut cursor) else {
            return false;
        };
        let expected = if finishes_offline {
            update.run_state == RunState::Idle && registry() == json!({})
        } else {
            update.run_state == RunState::Running && !update.pending_interactions.is_empty()
        };
        if expected {
            recovered = Some(update);
        }
        expected
    });
    let recovered = recovered.unwrap();
    assert!(!recovered.follow_up.guest_connection_lost);
    if let Some(prefix) = prefix_id {
        assert!(recovered.message_ids.contains(&prefix));
    }
    assert!(recovered.messages.iter().flat_map(|message| &message.blocks).any(|block|
        matches!(block, DeliveredBlock::Reasoning { text: crate::MessagePayload::Inline { text }, .. }
            if text == "guest offline progress")));
    if resuming {
        assert!(recovered.messages.iter().flat_map(|message| &message.blocks).any(|block|
            matches!(block, DeliveredBlock::RuntimeFailure { detail, retry: Some(RuntimeRetry::Recovered), .. }
                if detail.contains("5-hour limit"))));
        assert_eq!(recovered.transcript_turns.len(), 1);
    }
    if finishes_offline {
        assert_eq!(
            recovered.transcript_turns.last().unwrap().outcome,
            Some(TurnOutcome::Completed)
        );
        assert!(
            recovered
                .messages
                .iter()
                .flat_map(|message| &message.blocks)
                .any(
                    |block| matches!(block, DeliveredBlock::Text { text } if text == "guest result")
                )
        );
    } else {
        assert!(recovered.actions.can_cancel);
        assert_ne!(fixture.root.read("relay-pid"), relay_pid);
        fixture.touch("release");
        wait_until(|| registry() == json!({}));
    }
    assert_eq!(fixture.wire(), vec!["user"; if resuming { 2 } else { 1 }]);
    service.close(false).unwrap();
}

#[test]
fn detached_disconnect_reattaches_running_guest_in_snapshot_poll() {
    exercise_detached_disconnect(false, false);
}

#[test]
fn detached_disconnect_refreshes_completed_guest_in_snapshot_poll() {
    exercise_detached_disconnect(true, false);
}

#[test]
fn detached_disconnect_reattaches_running_linked_guest_in_snapshot_poll() {
    exercise_detached_disconnect(false, true);
}

#[test]
fn detached_disconnect_refreshes_finished_linked_guest_in_snapshot_poll() {
    exercise_detached_disconnect(true, true);
}
