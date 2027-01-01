use super::*;

#[test]
fn codex_created_draft_first_send_keeps_owner_reply_and_cancel_live_before_business_ack() {
    for selection in [native_selection(), None] {
        let fixture = Fixture::codex_control("draft-first-hold");
        let app = open_control_service(&fixture);
        let id = created_codex(&app, &fixture, "synthetic", selection.clone());
        let created = control_snapshot(&app, &id);
        assert!(created.messages.is_empty());
        assert_eq!(created.run_state, crate::conversation::RunState::Idle);
        let provider_reads = provider_wire_reads(&fixture);
        fs::write(fixture.0.join("changed-default"), []).unwrap();
        let flag = crate::SubmissionCancellation::default();
        let (reply, submitted) = mpsc::channel();
        let sending = app.clone();
        let cancellation = flag.clone();
        let command = Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: "synthetic".into(),
            selection,
            turn: control_turn("first input belongs to the created native context"),
        };
        std::thread::spawn(move || {
            let _ = reply.send(sending.submit(
                ClientView::Primary(ClientViewId("first-sender".into())),
                command,
                Some(cancellation),
            ));
        });
        fixture.wait("send-entered");
        assert_eq!(
            provider_wire_reads(&fixture),
            provider_reads,
            "first Send must reuse Create's captured provider/context"
        );
        let observed = control_snapshot(&app, &id);
        assert_eq!(observed.conversation.id, created.conversation.id);
        reply_before_submission_ack(&app, &fixture, &id);
        assert!(matches!(
            submitted.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        flag.cancel();
        fixture.wait("entered-1");
        fs::write(fixture.0.join("release-1"), []).unwrap();
        assert_read_before_release(&app);
        assert!(
            matches!(submitted.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "control ACK cannot become Send acceptance"
        );
        fs::write(fixture.0.join("release-send"), []).unwrap();
        let Response::SendTurn(result) = submitted
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
        else {
            panic!("first Send response")
        };
        assert_eq!(result.snapshot.as_ref().unwrap().conversation.id, id);
        assert_eq!(
            result.snapshot.as_ref().unwrap().run_state,
            crate::conversation::RunState::Stopping
        );
        assert!(
            result
                .submitted_message_id
                .as_ref()
                .is_some_and(|id| id.contains("draft-user"))
        );
        let wire = fixture.wire();
        assert_eq!(
            wire.iter()
                .filter(|record| record["method"] == "thread/start")
                .count(),
            1
        );
        assert_eq!(
            wire.iter()
                .filter(|record| record["method"] == "turn/start")
                .count(),
            1
        );
        let stops: Vec<_> = wire
            .iter()
            .filter(|record| record["method"] == "turn/interrupt")
            .collect();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0]["params"]["turnId"], "draft-turn");
        assert_eq!(
            fs::read_to_string(fixture.0.join("thread-processes")).unwrap(),
            fs::read_to_string(fixture.0.join("turn-processes")).unwrap()
        );
        app.close(true).unwrap();
    }
}

#[test]
fn codex_created_draft_changed_selection_keeps_the_compatibility_retarget_path() {
    let fixture = Fixture::codex_control("send-hold");
    let app = open_control_service(&fixture);
    let id = created_codex(&app, &fixture, "synthetic", native_selection());
    let replacement = Some(crate::ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "different-first-model".into(),
    });
    let response = app
        .execute(
            ClientViewId("different-selector".into()),
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: "synthetic".into(),
                conversation_id: id,
                target_runtime_id: "synthetic".into(),
                selection: replacement,
                turn: control_turn("explicitly retarget the unsubmitted draft"),
            },
        )
        .unwrap();
    assert!(matches!(response, Response::SendTurn(_)));
    let wire = fixture.wire();
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "thread/start")
            .count(),
        2,
        "different selection must not borrow the original Create proof"
    );
    let turns: Vec<_> = wire
        .iter()
        .filter(|record| record["method"] == "turn/start")
        .collect();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["params"]["model"], "different-first-model");
    app.close(true).unwrap();
}

#[test]
fn codex_created_draft_first_send_rejection_retries_but_unknown_retires_recreation_authority() {
    for rejected in [true, false] {
        let fixture = Fixture::codex_control(if rejected {
            "draft-first-reject"
        } else {
            "draft-first-disconnect"
        });
        let cleanup = crate::cleanup_fixture::CleanupFixture::default();
        let _trace = cleanup.observe();
        let app = open_control_service(&fixture);
        let id = created_codex(&app, &fixture, "synthetic", native_selection());
        let gate = (!rejected).then(|| cleanup.hold());
        let error = request_later(&app, "first-sender", next_codex_send(&id))
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .err()
            .expect("first send must report its actual delivery");
        fixture.wait("send-entered");
        if rejected {
            assert_eq!(error.class(), FailureClass::Defect);
            assert!(error.message.contains("first input explicitly rejected"));
            fs::write(fixture.0.join("mode"), "draft-first-hold").unwrap();
            let retry = request_later(&app, "retry-view", next_codex_send(&id));
            let pid = fs::read_to_string(fixture.0.join("thread-processes")).unwrap();
            fixture.wait(&format!("send-entered-{}", pid.trim()));
            reply_before_submission_ack(&app, &fixture, &id);
            fs::write(fixture.0.join("release-send"), []).unwrap();
            assert!(matches!(
                retry.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(),
                Response::SendTurn(_)
            ));
            assert_eq!(
                fixture
                    .wire()
                    .iter()
                    .filter(|record| record["method"] == "thread/start")
                    .count(),
                1
            );
            assert_eq!(
                fixture
                    .wire()
                    .iter()
                    .filter(|record| record["method"] == "turn/start")
                    .count(),
                2,
                "only explicit retry may submit again"
            );
        } else {
            assert_eq!(error.code, "runtime_operation_indeterminate");
            let (entered, release) = gate.unwrap();
            entered.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(crate::repository::Repository::lock_home(&fixture.0.join("app")).is_err());
            assert_eq!(
                fixture
                    .wire()
                    .iter()
                    .filter(|record| record["method"] == "turn/start")
                    .count(),
                1
            );
            release.send(()).unwrap();
            fs::write(fixture.0.join("mode"), "send-hold").unwrap();
            let reads = fixture
                .wire()
                .iter()
                .filter(|record| record["method"] == "thread/read")
                .count();
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let reopened = app
                    .execute(
                        ClientViewId("recovery".into()),
                        Command::OpenConversation {
                            runtime_id: "synthetic".into(),
                            conversation_id: id.clone(),
                        },
                    )
                    .unwrap();
                let Response::OpenConversation(result) = reopened else {
                    panic!("recovery read response")
                };
                assert_eq!(result.snapshot.unwrap().conversation.id, id);
                if fixture
                    .wire()
                    .iter()
                    .filter(|record| record["method"] == "thread/read")
                    .count()
                    > reads
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "uncertain draft must recheck the original created identity rather than stay recreatable"
                );
            }
            let _ = app.execute(ClientViewId("recovery".into()), next_codex_send(&id));
            assert_eq!(
                fixture
                    .wire()
                    .iter()
                    .filter(|record| record["method"] == "thread/start")
                    .count(),
                1
            );
        }
        app.close(true).unwrap();
    }
}

#[test]
fn codex_created_draft_stale_view_completion_cannot_retire_a_later_creation_grant() {
    let fixture = Fixture::codex_control("draft-first-hold");
    let app = open_control_service(&fixture);
    let id = created_codex(&app, &fixture, "synthetic", native_selection());
    let first = request_later(&app, "reused-view", next_codex_send(&id));
    fixture.wait("send-entered");
    app.execute(ClientViewId("reused-view".into()), Command::ReleaseView)
        .unwrap();
    let Response::CreateConversation(second) = app
        .execute(
            ClientViewId("reused-view".into()),
            Command::CreateConversation {
                runtime_id: "synthetic".into(),
                cwd: Some(fixture.0.to_string_lossy().into_owned()),
                temporary: false,
                project: None,
                selection: None,
            },
        )
        .unwrap()
    else {
        panic!("second Create response")
    };
    let second_id = second.snapshot.unwrap().conversation.id;
    assert_eq!(second_id, id);
    fs::write(fixture.0.join("release-send"), []).unwrap();
    let error = first
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .err()
        .expect("closed original view");
    assert_eq!(error.code, "message_delivery_accepted");
    fs::remove_file(fixture.0.join("release-send")).unwrap();
    let second_send = request_later(
        &app,
        "reused-view",
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: second_id,
            target_runtime_id: "synthetic".into(),
            selection: None,
            turn: control_turn("first input of the second creation"),
        },
    );
    let pids = fs::read_to_string(fixture.0.join("thread-processes")).unwrap();
    let second_pid = pids.lines().nth(1).expect("two distinct created owners");
    fixture.wait(&format!("send-entered-{second_pid}"));
    let snapshot = control_snapshot(&app, &id);
    assert_eq!(snapshot.conversation.id, id);
    assert!(matches!(
        second_send.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    fs::write(fixture.0.join("release-send"), []).unwrap();
    assert!(matches!(
        second_send
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap(),
        Response::SendTurn(_)
    ));
    let wire = fixture.wire();
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "thread/start")
            .count(),
        2
    );
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "turn/start")
            .count(),
        2
    );
    let turns = fs::read_to_string(fixture.0.join("turn-processes")).unwrap();
    assert_eq!(turns.lines().last(), Some(second_pid));
    app.close(true).unwrap();
}
