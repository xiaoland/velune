use super::*;

#[test]
fn detached_shutdown_reopens_the_same_turn_and_replies_to_its_approval() {
    let fixture = Fixture::new();
    let mut app = fixture.open();
    fixture.configure(&mut app, false);
    let id = fixture.start(&mut app);
    let pending = wait_for_approval(&fixture, &mut app, &id).pending_interactions;
    assert_eq!(pending.len(), 1);
    app.runtime.queue_after_work(
        TurnRequest {
            question_id: None,
            submission_id: None,
            cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
            source_runtime_id: RUNTIME.into(),
            conversation_id: id.clone(),
            runtime_id: RUNTIME.into(),
            selection: None,
            turn: ComposedTurn {
                ignore_daily_limit: false,
                text: "queued only on host".into(),
                effort: None,
                permission_mode: None,
                attachments: vec![],
            },
        },
        None,
    );
    assert_eq!(
        ShutdownImpact {
            affected_work: Vec::new(),
            ..app.shutdown_impact()
        },
        ShutdownImpact {
            stopping_work_count: 0,
            detaching_work_count: 1,
            detaching_queued_message_count: 1,
            detaching_pending_interaction_count: 1,
            ..Default::default()
        }
    );
    app.close().unwrap();
    drop(app);
    assert_eq!(fixture.wire(), ["user"]);
    assert!(fixture.child_running());

    let mut app = fixture.open();
    let original = app.runtime.read_agent_runtime("guest").unwrap();
    let mut changed = original.clone();
    let RuntimeEnvironmentSpec::ClaudeCage {
        managed_home_root, ..
    } = &mut changed.spec
    else {
        unreachable!();
    };
    *managed_home_root = Some(fixture.path("different-guest-home"));
    app.runtime.upsert_agent_runtime(changed).unwrap();
    let changed_source = fixture.read(&mut app, &id).err().unwrap();
    assert_eq!(changed_source.code, "detached_turn_reconnect");
    assert!(
        changed_source
            .message
            .contains("原始执行位置或账户配置已改变")
    );

    fixture.touch("offline");
    app.runtime.upsert_agent_runtime(original).unwrap();
    let open_failure = fixture.read(&mut app, &id).err().unwrap();
    assert_eq!(open_failure.code, "detached_turn_reconnect");
    let send_failure = fixture.send(&mut app, &id).err().unwrap();
    assert_eq!(send_failure.code, "detached_turn_reconnect");
    wait_until(|| fixture.root.join("offline-attempt").exists());
    assert_eq!(fixture.wire(), ["user"]);
    fs::remove_file(fixture.root.join("offline")).unwrap();

    let resumed = wait_for_approval(&fixture, &mut app, &id);
    assert_eq!(resumed.conversation.id, id);
    assert_eq!(resumed.run_state, RunState::Running);
    assert!(resumed.actions.can_cancel);
    assert_eq!(resumed.pending_interactions.len(), 1);
    assert!(resumed.pending_interactions[0].kind == pending[0].kind);
    let approval = resumed.pending_interactions[0].id.clone();
    assert_eq!(
        fixture
            .read(&mut app, &id)
            .unwrap()
            .pending_interactions
            .len(),
        1
    );
    app.execute_command(
        Command::ReplyRuntimeInteraction {
            runtime_id: RUNTIME.into(),
            conversation_id: id.clone(),
            interaction_id: approval,
            reply: RuntimeInteractionReply::Decision {
                option_id: "allow".into(),
            },
        },
        false,
        &fixture.view,
    )
    .unwrap();
    wait_until(|| {
        app.runtime.drain_sessions().unwrap();
        fixture.root.join("completed").exists()
            && fixture
                .read(&mut app, &id)
                .is_ok_and(|snapshot| snapshot.run_state == RunState::Idle)
    });
    assert_eq!(fixture.wire(), ["user", "approval"]);
    app.close().unwrap();
}

#[test]
fn detached_missing_runtime_waits_for_configuration_instead_of_list_refresh() {
    let fixture = Fixture::new();
    fixture.touch("finish-when-released");
    let mut app = fixture.open();
    fixture.configure(&mut app, false);
    let id = fixture.start(&mut app);
    let harness = app
        .runtime
        .agent_harnesses
        .iter()
        .find(|harness| harness.id == RUNTIME)
        .unwrap()
        .clone();
    app.close().unwrap();
    drop(app);
    fixture.touch("release");
    wait_until(|| fixture.root.join("completed").exists() && !fixture.child_running());

    let mut app = fixture.open();
    app.runtime.delete_agent_harness(RUNTIME).unwrap();
    let registry = fixture.root.read("app/detached-turns.json");
    for _ in 0..3 {
        app.runtime.advance().unwrap();
        app.runtime
            .prepare_list_refresh(crate::local::list_refresh::ListWant::Page);
        let failure = app
            .runtime
            .detached_turn_connection_pending(&id)
            .expect_err("list refresh must leave the missing runtime failure visible");
        assert_eq!(
            crate::Failure::from(failure).code,
            "detached_turn_reconnect"
        );
    }
    assert_eq!(fixture.root.read("app/detached-turns.json"), registry);

    app.runtime.upsert_agent_harness(harness).unwrap();
    wait_until(|| {
        app.runtime.advance().unwrap();
        fixture.root.read("app/detached-turns.json") == "{}"
    });
    let recovered = fixture.read(&mut app, &id).unwrap();
    assert_eq!(recovered.run_state, RunState::Idle);
    assert_eq!(recovered.transcript_turns.len(), 1);
    assert_eq!(fixture.wire(), ["user"]);
    app.close().unwrap();
}

#[test]
fn discard_missing_runtime_recovery_preserves_history_and_unsent_input() {
    use velune_application_api::{
        ComposerContextKey, ComposerInputContent, ComposerInputOperation,
    };

    let fixture = Fixture::new();
    fixture.touch("finish-when-released");
    let mut app = fixture.open();
    fixture.configure(&mut app, false);
    let id = fixture.start(&mut app);
    let harness = app
        .runtime
        .agent_harnesses
        .iter()
        .find(|harness| harness.id == RUNTIME)
        .unwrap()
        .clone();
    let call = |app: &mut Application, command| app.execute_command(command, false, &fixture.view);
    let Response::ReadComposerOwner(owner_id) = call(&mut app, Command::ReadComposerOwner).unwrap()
    else {
        panic!("expected composer owner");
    };
    let Response::UploadComposerAttachment(attachment) = call(
        &mut app,
        Command::UploadComposerAttachment {
            name: "unsent.txt".into(),
            bytes: b"attachment".to_vec(),
        },
    )
    .unwrap() else {
        panic!("expected saved draft attachment");
    };
    let context = ComposerContextKey::Conversation {
        owner_id,
        conversation_id: id.clone(),
    };
    let input_id = "00000000-0000-4000-8000-000000000001";
    let content = ComposerInputContent {
        text: "unsent text".into(),
        attachments: vec![attachment.clone()],
    };
    call(
        &mut app,
        Command::ManageComposerInputs {
            operation: ComposerInputOperation::Ensure {
                context: context.clone(),
                input_id: input_id.into(),
                seed: content.clone(),
            },
        },
    )
    .unwrap();

    app.close().unwrap();
    drop(app);
    fixture.touch("release");
    wait_until(|| fixture.root.join("completed").exists() && !fixture.child_running());

    let list =
        |app: &mut Application| match call(app, Command::ListDetachedRecoveryProblems).unwrap() {
            Response::ListDetachedRecoveryProblems(entries) => entries,
            _ => panic!("expected detached recovery problems"),
        };
    let mut app = fixture.open();
    app.runtime.delete_agent_harness(RUNTIME).unwrap();
    let problems = list(&mut app);
    let [problem] = problems.as_slice() else {
        panic!("expected one failed recovery")
    };
    assert_eq!(problem.conversation_id, id);
    assert_eq!(problem.runtime_id, RUNTIME);
    assert!(problem.detail.contains("原代理已删除"));
    assert!(fixture.read(&mut app, &id).is_err());

    let mut send = Fixture::send_command(&id);
    let Command::SendTurn { turn, .. } = &mut send else {
        unreachable!("fixture send command")
    };
    turn.text.clone_from(&content.text);
    assert!(call(&mut app, send).is_err());

    assert!(matches!(
        call(
            &mut app,
            Command::DiscardDetachedRecovery {
                recovery_id: problem.recovery_id.clone(),
            }
        )
        .unwrap(),
        Response::DiscardDetachedRecovery
    ));
    assert!(list(&mut app).is_empty());
    assert_eq!(fixture.root.read("app/detached-turns.json"), "{}");

    app.runtime.upsert_agent_harness(harness).unwrap();
    app.runtime
        .prepare_list_refresh(crate::local::list_refresh::ListWant::Page);
    assert!(list(&mut app).is_empty());
    app.close().unwrap();
    drop(app);

    let mut app = fixture.open();
    assert!(list(&mut app).is_empty());
    let recovered = fixture.read(&mut app, &id).unwrap();
    assert_eq!(recovered.conversation.id, id);
    let text: Vec<_> = recovered
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| match block {
            DeliveredBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, ["guest request", "guest result"]);
    let Response::ManageComposerInputs(update) = call(
        &mut app,
        Command::ManageComposerInputs {
            operation: ComposerInputOperation::Read {
                since_revision: None,
            },
        },
    )
    .unwrap() else {
        panic!("expected reopened composer input");
    };
    let state = update.state.expect("complete composer state");
    assert_eq!(
        state
            .bindings
            .iter()
            .find(|item| item.context == context)
            .unwrap()
            .input_id,
        input_id
    );
    assert_eq!(
        state
            .inputs
            .iter()
            .find(|input| input.id == input_id)
            .unwrap()
            .content,
        content
    );
    let Response::ReadComposerAttachment(saved) = call(
        &mut app,
        Command::ReadComposerAttachment {
            attachment_id: attachment.id,
        },
    )
    .unwrap() else {
        panic!("expected reopened attachment");
    };
    assert_eq!(saved.bytes, b"attachment");
    assert_eq!(fixture.wire(), ["user"]);
    app.close().unwrap();
}
