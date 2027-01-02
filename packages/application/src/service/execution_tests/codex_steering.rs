use super::*;

#[test]
fn codex_prepared_steer_keeps_snapshot_and_reply_live_before_its_ack() {
    let fixture = Fixture::codex_control("partial");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let before = provider_wire_reads(&fixture);
    fs::write(fixture.0.join("mode"), "steer-hold").unwrap();
    let steer = request_later(
        &app,
        "control-view",
        Command::SteerTurn {
            submission_id: None,
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: None,
            turn: control_turn("one steer input"),
        },
    );
    fixture.wait("steer-entered");
    reply_before_submission_ack(&app, &fixture, &id);
    assert!(matches!(steer.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release-steer"), []).unwrap();
    assert!(matches!(
        steer.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(),
        Response::SteerTurn(_)
    ));
    assert_eq!(provider_wire_reads(&fixture), before);
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|record| record["method"] == "turn/steer")
            .count(),
        1
    );
    app.close(true).unwrap();
}

#[test]
fn codex_steer_preserves_the_running_execution_configuration() {
    let fixture = Fixture::codex_control("send-writer-full");
    let app = open_control_service(&fixture);
    let view = || ClientViewId("control-view".into());
    let id = created_codex(&app, &fixture, "synthetic", native_selection());
    let mut turn = control_turn("start with known settings");
    turn.effort = Some("high".into());
    turn.permission_mode = Some("workspace".into());
    app.execute(
        view(),
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: "synthetic".into(),
            selection: native_selection(),
            turn,
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snapshot = control_snapshot(&app, &id);
        if snapshot.follow_up.can_steer
            && snapshot.transcript_turns.iter().any(|turn| {
                turn.settings.as_ref().is_some_and(|settings| {
                    settings.effort.as_deref() == Some("high")
                        && settings.permission_mode.as_deref() == Some("workspace")
                })
            })
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "running configuration was not observed"
        );
    }

    let steer =
        |target: Option<&str>, effort: Option<&str>, mode: Option<&str>| Command::SteerTurn {
            submission_id: None,
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: target.map(str::to_owned),
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                effort: effort.map(str::to_owned),
                permission_mode: mode.map(str::to_owned),
                ..control_turn("steer input")
            },
        };
    let other_model = Some(crate::ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "other-model".into(),
    });
    for command in [
        steer(Some("other-runtime"), None, None),
        steer(Some("synthetic"), None, Some("read-only")),
    ] {
        let error = app
            .execute(view(), command)
            .err()
            .expect("incompatible steer accepted");
        assert!(error.message.contains("排队"), "{error:?}");
    }

    let queue = |operation| Command::EditSendQueue {
        submission_id: None,
        runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        operation,
    };
    let mut queued_turn = control_turn("keep queued permission change");
    queued_turn.permission_mode = Some("read-only".into());
    queued_turn.effort = Some("low".into());
    app.execute(
        view(),
        queue(crate::SendQueueOperation::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection: other_model.clone(),
            turn: queued_turn,
        }),
    )
    .unwrap();
    let queued = control_snapshot(&app, &id).follow_up.queue;
    assert_eq!(queued.len(), 1);
    let queued_json = serde_json::to_value(&queued[0]).expect("serialize queued permission item");
    let permission_action = &queued_json["actions"]["steer"];
    assert!(
        !permission_action["enabled"].as_bool().unwrap(),
        "the running turn cannot use the queued permission mode, so the snapshot must not offer steer"
    );
    let error = app
        .execute(
            view(),
            queue(crate::SendQueueOperation::Steer {
                id: queued[0].id.clone(),
                expected_revision: queued[0]
                    .edit_context
                    .as_ref()
                    .map(|context| context.revision),
            }),
        )
        .err()
        .expect("queued permission change was silently stripped");
    assert_eq!(
        Some(error.message.as_str()),
        permission_action["disabledReason"].as_str(),
        "the menu reason must be the same core reason returned by submission"
    );
    assert_eq!(control_snapshot(&app, &id).follow_up.queue, queued);
    assert!(
        !fixture
            .wire()
            .iter()
            .any(|record| record["method"] == "turn/steer")
    );

    for command in [
        steer(Some("synthetic"), Some("low"), Some("workspace")),
        steer(None, Some("not-a-current-model-effort"), None),
    ] {
        assert!(matches!(
            app.execute(view(), command).unwrap(),
            Response::SteerTurn(_)
        ));
    }
    let snapshot = control_snapshot(&app, &id);
    assert_eq!(snapshot.run_state, crate::conversation::RunState::Running);
    assert_eq!(snapshot.follow_up.queue, queued);
    let mut queued_turn = control_turn("insert despite a different next model and effort");
    queued_turn.effort = Some("low".into());
    app.execute(
        view(),
        queue(crate::SendQueueOperation::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection: other_model,
            turn: queued_turn,
        }),
    )
    .unwrap();
    let queued_with_insert = control_snapshot(&app, &id).follow_up.queue;
    let insert_json =
        serde_json::to_value(&queued_with_insert[1]).expect("serialize steerable queued item");
    assert!(
        insert_json["actions"]["steer"]["enabled"]
            .as_bool()
            .unwrap(),
        "a running compatible turn must expose the same steer action that submission accepts"
    );
    app.execute(
        view(),
        queue(crate::SendQueueOperation::Steer {
            id: queued_with_insert[1].id.clone(),
            expected_revision: queued_with_insert[1]
                .edit_context
                .as_ref()
                .map(|context| context.revision),
        }),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while control_snapshot(&app, &id).follow_up.queue != queued {
        assert!(
            Instant::now() < deadline,
            "steer ACK did not retire its queue entry"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let wire = fixture.wire();
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "turn/start")
            .count(),
        1
    );
    let steers: Vec<_> = wire
        .iter()
        .filter(|record| record["method"] == "turn/steer")
        .collect();
    assert_eq!(steers.len(), 3);
    assert!(
        steers
            .iter()
            .all(|record| record["params"]["expectedTurnId"] == "turn-1")
    );
    app.close(true).unwrap();
}

#[test]
fn codex_changed_provider_and_cold_source_cannot_bypass_legacy_provider_checks() {
    let fixture = Fixture::codex_control("send-hold");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    fs::write(fixture.0.join("reject-provider-check"), []).unwrap();
    let before = fixture
        .wire()
        .iter()
        .filter(|record| record["method"] == "thread/read")
        .count();
    let mut selection = native_selection();
    let Some(crate::ModelSelection::Native { provider_id, .. }) = &mut selection else {
        unreachable!()
    };
    *provider_id = Some("different-provider".into());
    let error = app
        .execute(
            ClientViewId("control-view".into()),
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                target_runtime_id: "synthetic".into(),
                selection,
                turn: control_turn("must validate different model/provider"),
            },
        )
        .err()
        .expect("provider validation must execute before switching context");
    assert!(
        error.message.contains("provider-check-required"),
        "{error:?}"
    );
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|record| record["method"] == "thread/read")
            .count(),
        before + 1
    );
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|record| record["method"] == "turn/start")
            .count(),
        1
    );
    app.close(true).unwrap();
    let cold = open_control_service(&fixture);
    let error = cold
        .execute(ClientViewId("cold".into()), next_codex_send(&id))
        .err()
        .expect("cold source cannot use an absent confirmed owner");
    assert!(
        error.message.contains("provider-check-required"),
        "{error:?}"
    );
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|record| record["method"] == "turn/start")
            .count(),
        1
    );
    cold.close(true).unwrap();
}
