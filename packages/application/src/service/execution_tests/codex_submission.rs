use super::*;

#[test]
fn codex_prepared_send_and_resume_keep_polling_and_reuse_the_confirmed_provider_owner() {
    for submission in ["send", "resume", "current"] {
        let resume = submission == "resume";
        let fixture = Fixture::codex_control("send-hold");
        let app = open_control_service(&fixture);
        let id = running_codex(&app, &fixture, "synthetic");
        let before = provider_wire_reads(&fixture);
        fs::write(fixture.0.join("changed-default"), []).unwrap();
        let command = if resume {
            Command::ResumeTurn {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                selection: native_selection(),
                effort: None,
                permission_mode: None,
            }
        } else if submission == "current" {
            Command::SendCurrentTurn {
                source_runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                turn: control_turn("one typed input"),
            }
        } else {
            next_codex_send(&id)
        };
        let submitted = request_later(&app, "control-view", command);
        fixture.wait("send-entered");
        reply_before_submission_ack(&app, &fixture, &id);
        assert!(matches!(
            submitted.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert_eq!(
            provider_wire_reads(&fixture),
            before,
            "confirmed context must not sample a second helper's provider defaults"
        );
        fs::write(fixture.0.join("release-send"), []).unwrap();
        let response = submitted
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        let result = match response {
            Response::SendTurn(result) | Response::ResumeTurn(result) => result,
            _ => panic!("submission response"),
        };
        assert_eq!(
            result.snapshot.as_ref().unwrap().run_state,
            crate::conversation::RunState::Running
        );
        if resume {
            assert!(result.submitted_message_id.is_none());
        } else {
            assert!(
                result
                    .submitted_message_id
                    .as_ref()
                    .is_some_and(|id| id.contains("user-2"))
            );
            let settings = result
                .snapshot
                .as_ref()
                .unwrap()
                .transcript_turns
                .iter()
                .find(|turn| turn.user_message_id.contains("user-2"))
                .and_then(|turn| turn.settings.as_ref())
                .expect("accepted requested settings");
            assert_eq!(settings.model_selection, native_selection());
        }
        let wire = fixture.wire();
        let turns: Vec<_> = wire
            .iter()
            .filter(|record| record["method"] == "turn/start")
            .collect();
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[1]["params"]["input"].as_array().unwrap().len(),
            usize::from(!resume)
        );
        let processes = fs::read_to_string(fixture.0.join("turn-processes")).unwrap();
        let processes: Vec<_> = processes.lines().collect();
        assert_eq!(processes[0], processes[1]);
        assert_eq!(provider_wire_reads(&fixture), before);
        app.close(true).unwrap();
    }
}

#[test]
fn codex_prepared_send_rejection_preserves_retry_but_disconnect_is_indeterminate_and_cleans_on_worker()
 {
    for rejected in [true, false] {
        let fixture = Fixture::codex_control(if rejected {
            "send-reject"
        } else {
            "send-disconnect"
        });
        let cleanup = crate::cleanup_fixture::CleanupFixture::default();
        let _trace = cleanup.observe();
        let app = open_control_service(&fixture);
        let id = running_codex(&app, &fixture, "synthetic");
        let gate = (!rejected).then(|| cleanup.hold());
        let submitted = request_later(&app, "control-view", next_codex_send(&id));
        fixture.wait("send-entered");
        let error = submitted
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .err()
            .expect("submission must fail explicitly");
        assert_eq!(
            fixture
                .wire()
                .iter()
                .filter(|record| record["method"] == "turn/start")
                .count(),
            2
        );
        assert_read_before_release(&app);
        if rejected {
            assert_eq!(error.class(), FailureClass::Defect);
            assert!(error.message.contains("输入未受理"));
            let snapshot = control_snapshot(&app, &id);
            assert!(snapshot.actions.can_send);
            assert!(
                !snapshot
                    .messages
                    .iter()
                    .any(|message| message.id.contains("user-2"))
            );
            fs::write(fixture.0.join("mode"), "send-hold").unwrap();
            fs::write(fixture.0.join("release-send"), []).unwrap();
            assert!(matches!(
                app.execute(ClientViewId("control-view".into()), next_codex_send(&id))
                    .unwrap(),
                Response::SendTurn(_)
            ));
            assert_eq!(
                fixture
                    .wire()
                    .iter()
                    .filter(|record| record["method"] == "turn/start")
                    .count(),
                3,
                "only explicit retry may submit again"
            );
            app.close(true).unwrap();
        } else {
            assert_eq!(error.code, "runtime_operation_indeterminate");
            let (entered, release) = gate.unwrap();
            entered.recv_timeout(Duration::from_secs(2)).unwrap();
            assert_eq!(
                app.shutdown_impact().unwrap().stopping_work_count,
                0,
                "disconnected work owned by the reaper must not be counted as a running turn"
            );
            assert!(crate::repository::Repository::lock_home(&fixture.0.join("app")).is_err());
            assert_eq!(
                fixture
                    .wire()
                    .iter()
                    .filter(|record| record["method"] == "turn/start")
                    .count(),
                2,
                "unknown delivery is never replayed"
            );
            release.send(()).unwrap();
            app.close(false).unwrap();
            drop(crate::repository::Repository::lock_home(&fixture.0.join("app")).unwrap());
        }
    }
}

#[test]
fn codex_pending_send_keeps_cancellation_flag_until_the_correct_turn_can_be_interrupted() {
    for early_identity in [true, false] {
        let fixture = Fixture::codex_control(if early_identity {
            "send-hold"
        } else {
            "send-no-id"
        });
        let app = open_control_service(&fixture);
        let id = running_codex(&app, &fixture, "synthetic");
        let flag = crate::SubmissionCancellation::default();
        let (reply, submitted) = mpsc::channel();
        let sending = app.clone();
        let cancellation = flag.clone();
        let command = next_codex_send(&id);
        std::thread::spawn(move || {
            reply
                .send(sending.submit(
                    ClientView::Primary(ClientViewId("control-view".into())),
                    command,
                    Some(cancellation),
                ))
                .unwrap();
        });
        fixture.wait("send-entered");
        flag.cancel();
        if !early_identity {
            assert!(
                !fixture
                    .wire()
                    .iter()
                    .any(|record| record["method"] == "turn/interrupt"),
                "no identity is not a fulfilled stop intent"
            );
            assert!(matches!(
                submitted.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
            fs::write(fixture.0.join("release-send"), []).unwrap();
        }
        fixture.wait("entered-1");
        let wire = fixture.wire();
        let stops: Vec<_> = wire
            .iter()
            .filter(|record| record["method"] == "turn/interrupt")
            .collect();
        assert_eq!(stops.len(), 1);
        assert_eq!(stops[0]["params"]["threadId"], "thread");
        assert_eq!(stops[0]["params"]["turnId"], "turn-2");
        fs::write(fixture.0.join("release-1"), []).unwrap();
        fs::write(fixture.0.join("release-send"), []).unwrap();
        let Response::SendTurn(result) = submitted
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
        else {
            panic!("send response")
        };
        assert_eq!(
            result.snapshot.unwrap().run_state,
            crate::conversation::RunState::Stopping
        );
        assert_eq!(
            fixture
                .wire()
                .iter()
                .filter(|record| record["method"] == "turn/start")
                .count(),
            2
        );
        app.close(true).unwrap();
    }
}

#[test]
fn codex_terminal_before_send_ack_never_revives_turn_and_stale_completion_preserves_acceptance() {
    for source_changed in [false, true] {
        let fixture = Fixture::codex_control("send-terminal");
        let app = open_control_service(&fixture);
        let id = running_codex(&app, &fixture, "synthetic");
        let submitted = request_later(&app, "control-view", next_codex_send(&id));
        fixture.wait("send-entered");
        let deadline = Instant::now() + Duration::from_secs(2);
        while control_snapshot(&app, &id).run_state != crate::conversation::RunState::Idle {
            assert!(Instant::now() < deadline);
        }
        if source_changed {
            let mut runtime = codex_control_runtime(&fixture, "synthetic");
            runtime.settings.insert(
                "binary".into(),
                fixture
                    .0
                    .join("different-source/codex")
                    .to_string_lossy()
                    .into_owned(),
            );
            app.execute(
                ClientViewId("editor".into()),
                Command::UpsertRuntimeWithExecution {
                    runtime,
                    execution: crate::RuntimeExecution {
                        home: crate::RuntimeHome::Managed { remote_root: None },
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        } else {
            app.execute(ClientViewId("control-view".into()), Command::ReleaseView)
                .unwrap();
        }
        fs::write(fixture.0.join("release-send"), []).unwrap();
        let error = submitted
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .err()
            .expect("stale accepted completion");
        assert_eq!(error.code, "message_delivery_accepted");
        if source_changed {
            assert!(error.message.contains("来源已改变"));
        } else {
            assert!(error.message.contains("原请求视图已关闭"));
        }
        assert_eq!(
            control_snapshot(&app, &id).run_state,
            crate::conversation::RunState::Idle
        );
        assert_eq!(
            fixture
                .wire()
                .iter()
                .filter(|record| record["method"] == "turn/start")
                .count(),
            2
        );
        assert!(!fixture.0.join("different-source").exists());
        app.close(true).unwrap();
    }
}

#[test]
fn codex_historical_answer_stays_pending_until_the_replacement_is_accepted() {
    use crate::conversation::{InteractionAnswer, RuntimeInteractionReply};

    let fixture = Fixture::codex_control("compound-hold");
    fs::write(fixture.0.join("compound-history"), serde_json::json!([
        {"id":"first","status":"completed","items":[
            {"id":"u1","type":"userMessage","content":[{"type":"text","text":"first"}]},
            {"id":"a1","type":"agentMessage","text":"first reply"}
        ]},
        {"id":"second","status":"completed","items":[
            {"id":"u2","type":"userMessage","content":[{"type":"text","text":"second"}]},
            {"id":"question","type":"agentMessage","text":"Choose","questions":[{"title":"Choose","options":null}]}
        ]}
    ]).to_string()).unwrap();
    fs::write(
        fixture.0.join("compound-rollout.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({
                "type":"turn_context","payload":{"turn_id":"second","model":"synthetic-native",
                "approval_policy":"never","sandbox_policy":{"type":"danger-full-access"}}
            })
        ),
    )
    .unwrap();
    let app = open_control_service(&fixture);
    let view = ClientViewId("control-view".into());
    app.execute(
        view.clone(),
        Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(&fixture, "synthetic"),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let source = "synthetic:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snapshot = control_snapshot(&app, source);
        if snapshot.actions.input_access == crate::conversation::InputAccess::Editable {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{:?}",
            snapshot.actions.input_access
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let command = Command::ReplyRuntimeInteraction {
        runtime_id: "synthetic".into(),
        conversation_id: source.into(),
        interaction_id: "codex-async:question".into(),
        reply: RuntimeInteractionReply::Answers {
            answers: vec![InteractionAnswer {
                question_id: "0".into(),
                values: vec!["answer".into()],
            }],
        },
    };
    let result = request_later(&app, &view.0, command);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !fixture.0.join("send-entered").exists() {
        match result.recv_timeout(Duration::from_millis(10)) {
            Ok(Err(error)) => panic!("{error:?}"),
            Ok(Ok(_)) => panic!("response completed without prompt"),
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Err(error) => panic!("prompt was not sent: {error}, wire: {:?}", fixture.wire()),
        }
    }
    assert_read_before_release(&app);
    assert!(matches!(result.try_recv(), Err(mpsc::TryRecvError::Empty)));
    assert_eq!(
        control_snapshot(&app, source).pending_interactions[0].id,
        "codex-async:question"
    );
    fs::write(fixture.0.join("release-send"), []).unwrap();
    let response = result
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .unwrap();
    let Response::ReplyRuntimeInteraction(result) = response else {
        panic!("question response")
    };
    assert!(result.snapshot.unwrap().pending_interactions.is_empty());
    assert!(
        fs::read_to_string(fixture.0.join("app/conversation-organization.json"))
            .unwrap()
            .contains("codex-async:question")
    );
    app.close(true).unwrap();
}
