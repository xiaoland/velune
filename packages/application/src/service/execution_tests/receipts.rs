use super::*;

#[test]
fn submission_receipt_running_queue_and_poll_share_exact_client_identity() {
    let fixture = Fixture::codex_control("reject");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let mut queue_ids = Vec::new();
    for token in ["queue-client-a", "queue-client-b"] {
        let Response::EditSendQueue(result) = app
            .execute(
                ClientViewId("control-view".into()),
                Command::EditSendQueue {
                    submission_id: Some(token.into()),
                    runtime_id: "synthetic".into(),
                    conversation_id: id.clone(),
                    operation: crate::SendQueueOperation::Add {
                        source_runtime_id: "synthetic".into(),
                        target_runtime_id: "synthetic".into(),
                        selection: native_selection(),
                        turn: control_turn("identical queued input"),
                    },
                },
            )
            .unwrap()
        else {
            panic!("queue receipt")
        };
        let Some(crate::SubmissionReceipt::Queued { queue_id }) = result.submission_receipt else {
            panic!("running submission must remain queued")
        };
        let accepted = result.snapshot.unwrap();
        assert!(accepted.messages.iter().all(|message| {
            !serde_json::to_string(message)
                .unwrap()
                .contains("identical queued input")
        }));
        assert_eq!(accepted.follow_up.queue.last().unwrap().id, queue_id);
        assert_eq!(
            accepted
                .follow_up
                .queue
                .last()
                .unwrap()
                .submission_id
                .as_deref(),
            Some(token)
        );
        queue_ids.push(queue_id);
    }
    assert_ne!(queue_ids[0], queue_ids[1]);
    let poll = control_snapshot(&app, &id);
    assert_eq!(poll.follow_up.queue.len(), 2);
    assert_eq!(
        poll.follow_up.queue[0].submission_id.as_deref(),
        Some("queue-client-a")
    );
    assert_eq!(
        poll.follow_up.queue[1].submission_id.as_deref(),
        Some("queue-client-b")
    );
    let Response::EditSendQueue(removed) = app
        .execute(
            ClientViewId("control-view".into()),
            Command::EditSendQueue {
                submission_id: None,
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                operation: crate::SendQueueOperation::Remove {
                    id: queue_ids[0].clone(),
                    expected_revision: None,
                },
            },
        )
        .unwrap()
    else {
        panic!("remove receipt")
    };
    assert!(removed.submission_receipt.is_none());
    assert_eq!(
        control_snapshot(&app, &id).follow_up.queue[0].id,
        queue_ids[1]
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
}

#[test]
fn codex_compatibility_queue_freezes_a_missing_receipt_until_explicit_resolution() {
    use crate::conversation::{QueuePause, RunState};
    use crate::{ComposedTurn, SendQueueOperation as Op, SubmissionReceipt};

    let fixture = Fixture::codex_control("sync-send-missing");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let end = Instant::now() + Duration::from_secs(4);
    while control_snapshot(&app, &id).run_state != RunState::Idle {
        assert!(Instant::now() < end, "initial turn should finish");
        std::thread::sleep(Duration::from_millis(5));
    }
    let attachment = fixture.0.join("message.txt");
    fs::write(&attachment, "retained attachment").unwrap();
    let edit = |operation| {
        app.execute(
            ClientViewId("control-view".into()),
            Command::EditSendQueue {
                submission_id: None,
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                operation,
            },
        )
    };
    let Response::EditSendQueue(result) = edit(Op::Add {
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        selection: native_selection(),
        turn: ComposedTurn {
            ignore_daily_limit: false,
            attachments: vec![attachment.to_string_lossy().into_owned()],
            ..control_turn("missing compatibility receipt")
        },
    })
    .unwrap() else {
        panic!("queue response")
    };
    let wait_unknown = || {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            match app.execute(
                ClientViewId("observer".into()),
                Command::ReadSnapshot {
                    runtime_id: "synthetic".into(),
                    conversation_id: id.clone(),
                },
            ) {
                Ok(Response::ReadSnapshot(result)) => {
                    let follow_up = result.snapshot.unwrap().follow_up;
                    if follow_up.paused == Some(QueuePause::DeliveryUnknown) {
                        return follow_up;
                    }
                }
                Err(error) if error.message.starts_with("运行时事件读取失败") => {}
                Err(error) => panic!("unexpected snapshot failure: {error:?}"),
                Ok(_) => panic!("unexpected snapshot response"),
            }
            assert!(Instant::now() < deadline, "missing ACK did not settle");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let follow_up = wait_unknown();
    let [head] = follow_up.queue.as_slice() else {
        panic!("retained head")
    };
    assert_eq!(
        result.submission_receipt,
        Some(SubmissionReceipt::Queued {
            queue_id: head.id.clone()
        })
    );
    assert_eq!(head.text, "missing compatibility receipt");
    assert_eq!(
        head.attachments,
        [attachment.to_string_lossy().into_owned()]
    );
    assert!(head.edit_context.is_none());
    let operation = head.operation_id.clone().unwrap();
    assert!(edit(Op::Resume).is_err());
    assert!(
        edit(Op::Remove {
            id: head.id.clone(),
            expected_revision: None,
        })
        .is_err()
    );
    assert!(
        edit(Op::RetryUnknown {
            id: head.id.clone(),
            operation_id: "stale".into()
        })
        .is_err()
    );
    let observed = control_snapshot(&app, &id).follow_up;
    assert_eq!(observed.queue[0].operation_id.as_ref(), Some(&operation));

    let deadline = Instant::now() + Duration::from_secs(4);
    while control_snapshot(&app, &id).actions.input_access
        != crate::conversation::InputAccess::Editable
    {
        assert!(
            Instant::now() < deadline,
            "Codex control did not recover after the missing receipt"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    edit(Op::RetryUnknown {
        id: head.id.clone(),
        operation_id: operation.clone(),
    })
    .unwrap();
    let retry_operation = wait_unknown().queue[0].operation_id.clone().unwrap();
    assert_ne!(retry_operation, operation);
    assert!(
        edit(Op::DiscardUnknown {
            id: head.id.clone(),
            operation_id: operation
        })
        .is_err()
    );
    edit(Op::DiscardUnknown {
        id: head.id.clone(),
        operation_id: retry_operation,
    })
    .unwrap();
    assert!(control_snapshot(&app, &id).follow_up.queue.is_empty());
    let starts = fixture
        .wire()
        .into_iter()
        .filter(|row| row["method"] == "turn/start")
        .count();
    assert_eq!(
        starts, 3,
        "one initial turn and two explicitly authorized attempts"
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while let Err(error) = app.close(true) {
        assert_eq!(error.code, "busy", "{error:?}");
        assert!(Instant::now() < deadline, "Codex attempt did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn submission_receipt_idle_queue_reports_actual_dispatch_or_retained_rejection() {
    for mode in ["send-late-echo", "send-terminal"] {
        let fixture = Fixture::codex_control(mode);
        let app = open_control_service(&fixture);
        let id = running_codex(&app, &fixture, "synthetic");
        fs::write(fixture.0.join("release-send"), []).unwrap();
        app.execute(ClientViewId("control-view".into()), next_codex_send(&id))
            .unwrap();
        let Response::EditSendQueue(result) = app
            .execute(
                ClientViewId("control-view".into()),
                Command::EditSendQueue {
                    submission_id: Some("never-model-input-token".into()),
                    runtime_id: "synthetic".into(),
                    conversation_id: id.clone(),
                    operation: crate::SendQueueOperation::Add {
                        source_runtime_id: "synthetic".into(),
                        target_runtime_id: "synthetic".into(),
                        selection: native_selection(),
                        turn: control_turn("late queue reached idle owner"),
                    },
                },
            )
            .unwrap()
        else {
            panic!("queue dispatch receipt")
        };
        let snapshot = result.snapshot.unwrap();
        if mode == "send-late-echo" {
            match result.submission_receipt {
                Some(crate::SubmissionReceipt::Sending) => {
                    assert!(snapshot.follow_up.queue.is_empty())
                }
                Some(crate::SubmissionReceipt::Queued { queue_id }) => {
                    assert_eq!(snapshot.follow_up.queue[0].id, queue_id);
                    assert_eq!(
                        snapshot.follow_up.waiting,
                        Some(crate::conversation::QueueWait::DeliveryConfirmation)
                    );
                }
                receipt => panic!("unexpected queue receipt {receipt:?}"),
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            while !control_snapshot(&app, &id).follow_up.queue.is_empty() {
                assert!(
                    Instant::now() < deadline,
                    "accepted input should leave the queue"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        } else {
            let queued = &snapshot.follow_up.queue[0];
            assert_eq!(
                result.submission_receipt,
                Some(crate::SubmissionReceipt::Queued {
                    queue_id: queued.id.clone(),
                })
            );
            assert_eq!(
                queued.submission_id.as_deref(),
                Some("never-model-input-token")
            );
            assert_eq!(
                snapshot.follow_up.paused,
                Some(crate::conversation::QueuePause::SendFailed)
            );
        }
        let wire = fixture.wire();
        assert!(
            !serde_json::to_string(&wire)
                .unwrap()
                .contains("never-model-input-token")
        );
        let starts: Vec<_> = wire
            .iter()
            .filter(|record| record["method"] == "turn/start")
            .collect();
        assert_eq!(starts.len(), if mode == "send-late-echo" { 3 } else { 2 });
        if mode == "send-late-echo" {
            assert!(
                serde_json::to_string(starts.last().unwrap())
                    .unwrap()
                    .contains("late queue reached idle owner")
            );
        }
        fs::write(fixture.0.join("release-echo"), []).unwrap();
        app.close(true).unwrap();
    }
}

#[test]
fn submission_receipt_send_falls_back_to_queue_while_background_work_holds_process() {
    let fixture = Fixture::codex_control("queue-background");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let snapshot = control_snapshot(&app, &id);
        if snapshot.run_state == crate::conversation::RunState::Idle
            && snapshot.sub_agents.len() == 2
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background-only fixture did not settle"
        );
    }
    let selection = Some(crate::ModelSelection::Native {
        provider_id: Some("different-provider".into()),
        model_id: "synthetic-native".into(),
    });
    let cancelled = app
        .submit(
            ClientView::Primary(ClientViewId("control-view".into())),
            Command::SendTurn {
                submission_id: Some("withdrawn-client".into()),
                source_runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                target_runtime_id: "synthetic".into(),
                selection: selection.clone(),
                turn: control_turn("withdrawn before admission"),
            },
            Some({
                let cancellation = crate::SubmissionCancellation::default();
                cancellation.cancel();
                cancellation
            }),
        )
        .err()
        .expect("cancelled request must not enter the queue");
    assert_eq!(cancelled.code, "submission_cancelled");
    assert!(control_snapshot(&app, &id).follow_up.queue.is_empty());
    let Response::SendTurn(result) = app
        .execute(
            ClientViewId("control-view".into()),
            Command::SendTurn {
                submission_id: Some("send-client-exact".into()),
                source_runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                target_runtime_id: "synthetic".into(),
                selection,
                turn: control_turn("send intent that actually waits"),
            },
        )
        .unwrap()
    else {
        panic!("send receipt")
    };
    let Some(crate::SubmissionReceipt::Queued { queue_id }) = result.submission_receipt else {
        panic!("OutstandingWork must report actual queue acceptance")
    };
    let snapshot = control_snapshot(&app, &id);
    assert_eq!(snapshot.follow_up.queue.len(), 1);
    let queued = &snapshot.follow_up.queue[0];
    assert_eq!(queued.id, queue_id);
    assert_eq!(queued.submission_id.as_deref(), Some("send-client-exact"));
    assert_eq!(queued.text, "send intent that actually waits");
    assert!(snapshot.messages.iter().all(|message| {
        !serde_json::to_string(message)
            .unwrap()
            .contains("send intent that actually waits")
    }));
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|record| record["method"] == "turn/start")
            .count(),
        1
    );
    app.close(true).unwrap();
}
