use super::*;

#[test]
fn codex_send_ack_before_echo_never_selects_a_historical_user_and_binds_late_settings() {
    let fixture = Fixture::codex_control("send-late-echo");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    fs::write(fixture.0.join("release-send"), []).unwrap();
    app.execute(ClientViewId("control-view".into()), next_codex_send(&id))
        .unwrap();
    let before = control_snapshot(&app, &id);
    let historical_users: Vec<_> = before
        .messages
        .iter()
        .filter(|message| message.role == crate::conversation::MessageRole::User)
        .map(|message| message.id.clone())
        .collect();
    assert_eq!(
        historical_users.len(),
        2,
        "exercise both historical U1 and U2"
    );
    let wakes = app
        .native_user_message_events()
        .expect("local owner is open");
    let wait = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let mut turn = control_turn("new input with late native echo");
    turn.effort = Some("high".into());
    let submitted = request_later(
        &app,
        "control-view",
        Command::SendTurn {
            submission_id: Some("late-echo-client-token".into()),
            source_runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: "synthetic".into(),
            selection: native_selection(),
            turn,
        },
    );
    fixture.wait("send-acked");
    let Response::SendTurn(result) = submitted
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap()
    else {
        panic!("send response")
    };
    assert_eq!(
        result.submission_receipt,
        Some(crate::SubmissionReceipt::Sending)
    );
    assert!(
        !serde_json::to_string(&fixture.wire())
            .unwrap()
            .contains("late-echo-client-token")
    );
    assert!(
        result.submitted_message_id.is_none(),
        "ACK without echo returned historical ID {:?}",
        result.submitted_message_id
    );
    let accepted = result.snapshot.unwrap();
    for turn in accepted
        .transcript_turns
        .iter()
        .filter(|turn| historical_users.contains(&turn.user_message_id))
    {
        assert_ne!(
            turn.settings
                .as_ref()
                .and_then(|settings| settings.effort.as_deref()),
            Some("high")
        );
    }
    wait.block_on(async {
        assert!(
            tokio::time::timeout(Duration::from_millis(350), wakes.next())
                .await
                .is_err()
        );
    });
    fs::write(fixture.0.join("release-echo"), []).unwrap();
    let wake = wait.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), wakes.next())
            .await
            .expect("native input must wake the client without a snapshot read")
            .expect("application owner is still open")
    });
    assert_eq!(wake.conversation_id.as_deref(), Some(id.as_str()));
    let Response::ReadSnapshotUpdate(crate::SnapshotUpdate::Changed { snapshot }) = app
        .execute(
            ClientViewId("control-view".into()),
            Command::ReadSnapshotUpdate {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                since: accepted.cursor,
            },
        )
        .unwrap()
    else {
        panic!("the wake must lead to an authoritative snapshot delta");
    };
    let new_users: Vec<_> = snapshot
        .messages
        .iter()
        .filter(|message| message.role == crate::conversation::MessageRole::User)
        .collect();
    assert_eq!(new_users.len(), 1);
    let new_user_id = &new_users[0].id;
    assert!(new_user_id.contains("user-3") && !historical_users.contains(new_user_id));
    let settings = snapshot
        .transcript_turns
        .iter()
        .find(|turn| turn.user_message_id == *new_user_id)
        .and_then(|turn| turn.settings.as_ref())
        .expect("late echo must keep accepted settings");
    assert_eq!(settings.effort.as_deref(), Some("high"));
    assert_eq!(settings.model_selection, native_selection());
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|record| record["method"] == "turn/start")
            .count(),
        3
    );
    app.close(true).unwrap();
    wait.block_on(async {
        assert!(
            tokio::time::timeout(Duration::from_secs(2), wakes.next())
                .await
                .expect("the owner must close the stream")
                .is_none()
        );
    });
}

#[test]
fn codex_first_admission_error_still_cleans_failed_owner_when_poll_returns_ok_and_pool_is_full() {
    let fixtures = [
        Fixture::codex_control("failure"),
        Fixture::codex_control("failure"),
        Fixture::codex_control("send-writer-full"),
    ];
    let cleanup = crate::cleanup_fixture::CleanupFixture::default();
    let _trace = cleanup.observe();
    let app = open_control_service(&fixtures[0]);
    let ids: Vec<_> = fixtures
        .iter()
        .enumerate()
        .map(|(index, fixture)| {
            let runtime_id = format!("runtime-{index}");
            if index < 2 {
                return running_codex(&app, fixture, &runtime_id);
            }
            let id = created_codex(&app, fixture, &runtime_id, native_selection());
            app.execute(
                ClientViewId("control-view".into()),
                Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: runtime_id.clone(),
                    conversation_id: id.clone(),
                    target_runtime_id: runtime_id,
                    selection: native_selection(),
                    turn: crate::ComposedTurn {
                        ignore_daily_limit: false,
                        attachments: vec![fixture.0.join("mode").to_string_lossy().into_owned()],
                        ..control_turn("initial turn before the writer fills")
                    },
                },
            )
            .unwrap();
            id
        })
        .collect();
    let gates: Vec<_> = fixtures.iter().map(|_| cleanup.hold()).collect();
    for index in 0..2 {
        let cancel = request_later(
            &app,
            "control-view",
            Command::Cancel {
                runtime_id: format!("runtime-{index}"),
                conversation_id: ids[index].clone(),
            },
        );
        fixtures[index].wait("malformed-written");
        gates[index].0.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            cancel
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .err()
                .expect("failed native control")
                .code,
            "runtime_operation_indeterminate"
        );
    }
    fs::write(fixtures[2].0.join("saturate-writer"), []).unwrap();
    fixtures[2].wait("writer-blocked");
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let snapshot = runtime_control_snapshot(&app, "runtime-2", &ids[2]);
        if snapshot.messages.iter().any(|message| message.blocks.iter().any(|block|
            matches!(block, crate::DeliveredBlock::Text { text } if text == "synthetic writer receipts primed"))) { break; }
        assert!(Instant::now() < deadline);
    }
    let error = app
        .execute(
            ClientViewId("control-view".into()),
            Command::Cancel {
                runtime_id: "runtime-2".into(),
                conversation_id: ids[2].clone(),
            },
        )
        .err()
        .expect("first admission must be rejected locally");
    assert!(error.message.contains("Codex 控制未派发"), "{error:?}");
    assert!(error.message.contains("budget full"), "{error:?}");
    assert_eq!(
        fixtures[2]
            .wire()
            .iter()
            .filter(|record| record["method"] == "turn/interrupt")
            .count(),
        0,
        "failed admission dispatched no interrupt"
    );
    fs::write(fixtures[2].0.join("fail-connection"), []).unwrap();
    fixtures[2].wait("failure-written");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snapshot = app.execute(
            ClientViewId("observer".into()),
            Command::ReadSnapshot {
                runtime_id: "runtime-2".into(),
                conversation_id: ids[2].clone(),
            },
        );
        match snapshot {
            Ok(Response::ReadSnapshot(result))
                if result.snapshot.as_ref().unwrap().run_state
                    == crate::conversation::RunState::Failed =>
            {
                break;
            }
            Err(error) => {
                assert_eq!(error.code, "invalid", "{error:?}");
                assert!(error.message.starts_with("运行时事件读取失败"), "{error:?}");
            }
            _ => {}
        }
        assert!(Instant::now() < deadline);
    }
    for _ in 0..2 {
        let read = request_later(
            &app,
            "observer",
            Command::ReadRuntimeHomeDirectory {
                runtime_id: "runtime-2".into(),
            },
        );
        assert!(read.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    }
    assert!(matches!(
        gates[2].0.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert!(crate::repository::Repository::lock_home(&fixtures[0].0.join("app")).is_err());
    gates[0].1.send(()).unwrap();
    gates[2]
        .0
        .recv_timeout(Duration::from_secs(2))
        .expect("failed first admission must retry cleanup after a slot becomes free");
    assert!(crate::repository::Repository::lock_home(&fixtures[0].0.join("app")).is_err());
    gates[1].1.send(()).unwrap();
    gates[2].1.send(()).unwrap();
    app.close(false).unwrap();
    drop(crate::repository::Repository::lock_home(&fixtures[0].0.join("app")).unwrap());
}

#[test]
fn codex_terminal_without_echo_never_binds_accepted_settings_to_the_next_submission() {
    let fixture = Fixture::codex_control("send-late-echo");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    fs::write(fixture.0.join("release-send"), []).unwrap();
    app.execute(ClientViewId("control-view".into()), next_codex_send(&id))
        .unwrap();
    let historical = control_snapshot(&app, &id);
    assert_eq!(
        historical
            .messages
            .iter()
            .filter(|message| message.role == crate::conversation::MessageRole::User)
            .count(),
        2
    );
    let send = |text: &str, effort: &str| Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        target_runtime_id: "synthetic".into(),
        selection: native_selection(),
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            effort: Some(effort.into()),
            ..control_turn(text)
        },
    };
    let Response::SendTurn(third) = request_later(
        &app,
        "control-view",
        send("S3 accepted without echo", "high"),
    )
    .recv_timeout(Duration::from_secs(2))
    .unwrap()
    .unwrap() else {
        panic!("S3 accepted response")
    };
    fixture.wait("send-acked");
    assert!(third.submitted_message_id.is_none());
    fs::write(fixture.0.join("finish-without-echo"), []).unwrap();
    fixture.wait("no-echo-terminal");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snapshot = control_snapshot(&app, &id);
        if snapshot.run_state == crate::conversation::RunState::Idle {
            assert_eq!(
                snapshot
                    .messages
                    .iter()
                    .filter(|message| message.role == crate::conversation::MessageRole::User)
                    .count(),
                2
            );
            break;
        }
        assert!(Instant::now() < deadline);
    }
    fs::write(fixture.0.join("mode"), "send-early-next").unwrap();
    let Response::SendTurn(fourth) =
        request_later(&app, "control-view", send("S4 owns its echo", "low"))
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
    else {
        panic!("S4 accepted response")
    };
    assert!(
        fourth
            .submitted_message_id
            .as_ref()
            .is_some_and(|id| id.contains("user-4"))
    );
    for snapshot in [fourth.snapshot.unwrap(), control_snapshot(&app, &id)] {
        assert!(
            !snapshot
                .messages
                .iter()
                .any(|message| message.id.contains("user-3"))
        );
        let settings = snapshot
            .transcript_turns
            .iter()
            .find(|turn| turn.user_message_id.contains("user-4"))
            .and_then(|turn| turn.settings.as_ref())
            .expect("S4 must retain its own settings");
        assert_eq!(
            settings.effort.as_deref(),
            Some("low"),
            "S3 pending settings crossed the accepted turn boundary"
        );
        assert_eq!(settings.model_selection, native_selection());
    }
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|record| record["method"] == "turn/start")
            .count(),
        4
    );
    app.close(true).unwrap();
}
