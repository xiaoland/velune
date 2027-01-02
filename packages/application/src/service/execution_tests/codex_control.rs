use super::*;

#[test]
fn codex_control_owner_polls_output_and_reply_during_ack_then_preserves_partial_parent_stop() {
    let fixture = Fixture::codex_control("reject");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let cancel = || Command::Cancel {
        runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
    };
    let first = request_later(&app, "control-view", cancel());
    fixture.wait("entered-1");
    assert_read_before_release(&app);
    let deadline = Instant::now() + Duration::from_secs(2);
    let interaction = loop {
        let snapshot = control_snapshot(&app, &id);
        if let Some(interaction) = snapshot.pending_interactions.first() {
            assert!(snapshot.messages.iter().any(|message| message.blocks.iter().any(|block|
                matches!(block, crate::DeliveredBlock::Text { text } if text.contains("while interrupt pending")))));
            assert_ne!(snapshot.run_state, crate::conversation::RunState::Stopping);
            break interaction.id.clone();
        }
        assert!(Instant::now() < deadline);
    };
    let reply = || Command::ReplyRuntimeInteraction {
        runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        interaction_id: interaction.clone(),
        reply: crate::conversation::RuntimeInteractionReply::Decision {
            option_id: "accept".into(),
        },
    };
    assert!(matches!(
        request_later(&app, "replier", reply())
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap(),
        Response::ReplyRuntimeInteraction(_)
    ));
    fixture.wait("reply-written");
    assert!(
        app.execute(ClientViewId("replier".into()), reply())
            .is_err(),
        "interaction replies must not replay"
    );
    assert!(matches!(first.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release-1"), []).unwrap();
    assert_eq!(
        first
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .err()
            .expect("expected control failure")
            .class(),
        FailureClass::Defect
    );
    let snapshot = control_snapshot(&app, &id);
    assert_eq!(snapshot.run_state, crate::conversation::RunState::Running);
    assert!(snapshot.actions.can_cancel);
    app.execute(
        ClientViewId("control-view".into()),
        Command::SteerTurn {
            submission_id: None,
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: None,
            turn: control_turn("still steerable"),
        },
    )
    .unwrap();
    fs::write(fixture.0.join("mode"), "partial").unwrap();
    let second = request_later(&app, "control-view", cancel());
    fixture.wait("entered-2");
    fs::write(fixture.0.join("release-2"), []).unwrap();
    let partial = second
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .err()
        .expect("expected control failure");
    assert_eq!(partial.code, "runtime_operation_completed");
    assert!(
        partial.message.contains("1/2")
            && partial.message.contains("child-b")
            && partial.message.contains("Rejected")
    );
    assert_eq!(
        control_snapshot(&app, &id).run_state,
        crate::conversation::RunState::Stopping
    );
    let wire = fixture.wire();
    let interrupts: Vec<_> = wire
        .iter()
        .filter(|record| record["method"] == "turn/interrupt")
        .collect();
    assert_eq!(
        interrupts.len(),
        4,
        "two explicit parents and exactly one frame per child"
    );
    assert_eq!(
        wire.iter()
            .filter(|record| record["id"] == "approval" && record.get("method").is_none())
            .count(),
        1
    );
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "thread/start")
            .count(),
        1
    );
    app.close(true).unwrap();
}

#[test]
fn codex_terminal_before_cancel_ack_pauses_queue_and_closed_view_is_not_recreated() {
    let fixture = Fixture::codex_control("terminal");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    app.execute(
        ClientViewId("control-view".into()),
        Command::EditSendQueue {
            submission_id: None,
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            operation: crate::SendQueueOperation::Add {
                source_runtime_id: "synthetic".into(),
                target_runtime_id: "synthetic".into(),
                selection: native_selection(),
                turn: control_turn("must not automatically send"),
            },
        },
    )
    .unwrap();
    let cancel = request_later(
        &app,
        "control-view",
        Command::Cancel {
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
        },
    );
    fixture.wait("entered-1");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snapshot = control_snapshot(&app, &id);
        if snapshot.run_state == crate::conversation::RunState::Idle {
            break;
        }
        assert!(Instant::now() < deadline);
    }
    app.execute(ClientViewId("control-view".into()), Command::ReleaseView)
        .unwrap();
    assert_read_before_release(&app);
    assert!(matches!(cancel.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release-1"), []).unwrap();
    let result = cancel
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .err()
        .expect("expected control failure");
    assert_eq!(result.code, "runtime_operation_completed");
    assert!(result.message.contains("原请求视图已关闭"), "{result:?}");
    let wire = fixture.wire();
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "turn/start")
            .count(),
        1
    );
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "thread/start")
            .count(),
        1
    );
    app.close(true).unwrap();
}

#[test]
fn codex_stop_child_is_exact_and_stop_background_preserves_each_delivery() {
    for child_only in [true, false] {
        let fixture = Fixture::codex_control("partial");
        let app = open_control_service(&fixture);
        let id = running_codex(&app, &fixture, "synthetic");
        let command = if child_only {
            let child_id = "synthetic:child-a";
            let child = control_snapshot(&app, child_id);
            assert_eq!(
                child.conversation.parent_conversation_id.as_deref(),
                Some(id.as_str())
            );
            Command::Cancel {
                runtime_id: "synthetic".into(),
                conversation_id: child_id.into(),
            }
        } else {
            Command::StopSubAgents {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
            }
        };
        let result = request_later(&app, "control-view", command)
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        if child_only {
            assert!(matches!(result.unwrap(), Response::Cancel(_)));
            app.execute(
                ClientViewId("control-view".into()),
                Command::SteerTurn {
                    submission_id: None,
                    runtime_id: "synthetic".into(),
                    conversation_id: id.clone(),
                    target_runtime_id: None,
                    turn: control_turn("parent was not cancelled"),
                },
            )
            .unwrap();
        } else {
            let error = result
                .err()
                .expect("partial stop must not become all-rejected");
            assert_eq!(error.code, "runtime_operation_completed");
            assert!(error.message.contains("1/2") && error.message.contains("child-b"));
        }
        let snapshot = control_snapshot(&app, &id);
        assert_eq!(snapshot.run_state, crate::conversation::RunState::Running);
        let wire = fixture.wire();
        let stops: Vec<_> = wire
            .iter()
            .filter(|record| record["method"] == "turn/interrupt")
            .collect();
        assert_eq!(stops.len(), if child_only { 1 } else { 2 });
        assert!(
            stops
                .iter()
                .all(|record| record["params"]["threadId"] != "thread")
        );
        if child_only {
            assert_eq!(stops[0]["params"]["threadId"], "child-a")
        }
        app.close(true).unwrap();
    }
}

#[test]
fn codex_control_source_change_does_not_refresh_or_replay_the_old_operation() {
    let fixture = Fixture::codex_control("partial");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let cancel = request_later(
        &app,
        "control-view",
        Command::Cancel {
            runtime_id: "synthetic".into(),
            conversation_id: id,
        },
    );
    fixture.wait("entered-1");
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
    fs::write(fixture.0.join("release-1"), []).unwrap();
    let error = cancel
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .err()
        .expect("old source result must not refresh the new source");
    assert_eq!(
        error.code, "runtime_operation_completed",
        "native acceptance must not become an all-rejected fact"
    );
    assert!(error.message.contains("来源已改变"), "{error:?}");
    let wire = fixture.wire();
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "thread/start")
            .count(),
        1
    );
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "turn/interrupt")
            .count(),
        1
    );
    assert!(
        !fixture.0.join("different-source").exists(),
        "completion must not prepare a new source"
    );
    app.close(true).unwrap();
}

#[test]
fn codex_source_change_during_background_rejections_preserves_parent_acceptance() {
    let fixture = Fixture::codex_control("children-held-reject");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let cancel = request_later(
        &app,
        "control-view",
        Command::Cancel {
            runtime_id: "synthetic".into(),
            conversation_id: id,
        },
    );
    fixture.wait("entered-1");
    fs::write(fixture.0.join("release-1"), []).unwrap();
    fixture.wait("children-entered");
    assert!(matches!(cancel.try_recv(), Err(mpsc::TryRecvError::Empty)));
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
    fs::write(fixture.0.join("release-children"), []).unwrap();
    let error = cancel
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .err()
        .expect("source changed after parent acceptance");
    assert_eq!(error.code, "runtime_operation_completed");
    assert!(error.message.contains("父 turn 停止已受理"), "{error:?}");
    assert!(error.message.contains("来源已改变"), "{error:?}");
    assert!(
        error.message.contains("0/2 已受理"),
        "child rejection must not become native acceptance: {error:?}"
    );
    assert!(error.message.contains("child-a") && error.message.contains("child-b"));
    assert_eq!(error.message.matches("Rejected").count(), 2);
    assert!(!error.message.contains("Indeterminate"));
    let wire = fixture.wire();
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "thread/start")
            .count(),
        1
    );
    let interrupts: Vec<_> = wire
        .iter()
        .filter(|record| record["method"] == "turn/interrupt")
        .collect();
    assert_eq!(
        interrupts.len(),
        3,
        "parent and each child dispatched exactly once"
    );
    for thread in ["thread", "child-a", "child-b"] {
        assert_eq!(
            interrupts
                .iter()
                .filter(|record| record["params"]["threadId"] == thread)
                .count(),
            1
        );
    }
    assert!(!fixture.0.join("different-source").exists());
    app.close(true).unwrap();
}

#[test]
fn codex_failed_control_cleanup_retains_home_and_saturated_pool_resources_until_worker_finishes() {
    assert_failed_cleanup_retains_saturated_pool_resources(false);
}

#[test]
fn codex_attachment_send_failure_after_typed_control_retries_cleanup() {
    assert_failed_cleanup_retains_saturated_pool_resources(true);
}

fn assert_failed_cleanup_retains_saturated_pool_resources(attachment_send: bool) {
    let fixtures: Vec<_> = (0..3)
        .map(|index| {
            Fixture::codex_control(if attachment_send && index == 2 {
                "sync-send-failure"
            } else {
                "failure"
            })
        })
        .collect();
    let cleanup = crate::cleanup_fixture::CleanupFixture::default();
    let _trace = cleanup.observe();
    let app = open_control_service(&fixtures[0]);
    let ids: Vec<_> = fixtures
        .iter()
        .enumerate()
        .map(|(index, fixture)| running_codex(&app, fixture, &format!("runtime-{index}")))
        .collect();
    let gates: Vec<_> = fixtures.iter().map(|_| cleanup.hold()).collect();
    let mut replies = Vec::new();
    for (index, id) in ids.into_iter().enumerate() {
        let command = if attachment_send && index == 2 {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !runtime_control_snapshot(&app, "runtime-2", &id)
                .follow_up
                .can_stop_sub_agents
            {
                assert!(Instant::now() < deadline, "typed control has no child turn");
                std::thread::sleep(Duration::from_millis(5));
            }
            let Response::StopSubAgents(result) = app
                .execute(
                    ClientViewId("control-view".into()),
                    Command::StopSubAgents {
                        runtime_id: "runtime-2".into(),
                        conversation_id: id.clone(),
                    },
                )
                .unwrap()
            else {
                panic!("typed control response")
            };
            assert_eq!(
                result.snapshot.unwrap().run_state,
                crate::conversation::RunState::Idle
            );
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: "runtime-2".into(),
                conversation_id: id,
                target_runtime_id: "runtime-2".into(),
                selection: native_selection(),
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    attachments: vec![
                        fixtures[index]
                            .0
                            .join("mode")
                            .to_string_lossy()
                            .into_owned(),
                    ],
                    ..control_turn("compatibility send fails on the enabled connection")
                },
            }
        } else {
            Command::Cancel {
                runtime_id: format!("runtime-{index}"),
                conversation_id: id,
            }
        };
        replies.push(request_later(&app, "control-view", command));
        fixtures[index].wait(if attachment_send && index == 2 {
            "sync-send-unconfirmed"
        } else {
            "malformed-written"
        });
        if index < 2 {
            gates[index].0.recv_timeout(Duration::from_secs(2)).unwrap();
        }
    }
    for (index, reply) in replies.into_iter().enumerate() {
        let error = reply
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .err()
            .expect("failed native connection");
        if attachment_send && index == 2 {
            assert!(error.code == "runtime_operation_indeterminate", "{error:?}");
            let wire = fixtures[index].wire();
            let processes = fs::read_to_string(fixtures[index].0.join("turn-processes")).unwrap();
            let processes: Vec<_> = processes.lines().collect();
            assert_eq!(processes.len(), 2);
            assert_eq!(
                processes[0], processes[1],
                "attachment send must use the already enabled connection"
            );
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
                2
            );
            fs::write(fixtures[index].0.join("check-alive"), []).unwrap();
            fixtures[index].wait("alive-before-cleanup");
        } else {
            assert_eq!(error.code, "runtime_operation_indeterminate");
        }
    }
    assert!(matches!(
        gates[2].0.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert!(crate::repository::Repository::lock_home(&fixtures[0].0.join("app")).is_err());
    let read = request_later(
        &app,
        "observer",
        Command::ReadRuntimeHomeDirectory {
            runtime_id: "runtime-2".into(),
        },
    );
    assert!(read.recv_timeout(Duration::from_secs(2)).unwrap().is_ok());
    gates[0].1.send(()).unwrap();
    gates[2].0.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(crate::repository::Repository::lock_home(&fixtures[0].0.join("app")).is_err());
    gates[1].1.send(()).unwrap();
    gates[2].1.send(()).unwrap();
    app.close(false).unwrap();
    drop(crate::repository::Repository::lock_home(&fixtures[0].0.join("app")).unwrap());
}
