use super::*;

#[test]
fn send_intent_while_a_prompt_is_running_reports_queue_receipt_and_sends_afterward() {
    let peer = AcpControlPeer::new(crate::conversation::RuntimeKind::Acp, false);
    peer.send("hold until released").unwrap();
    peer.fixture.wait("prompt-entered");

    let blank = peer.send("  ").err().expect("blank input must be rejected");
    assert!(blank.message.contains("请输入消息"));
    assert!(peer.snapshot().follow_up.queue.is_empty());

    let Response::SendTurn(result) = peer.send("send when the prompt finishes").unwrap() else {
        panic!("send receipt");
    };
    let Some(crate::SubmissionReceipt::Queued { queue_id }) = result.submission_receipt else {
        panic!("running prompt must leave an accepted queue item");
    };
    let snapshot = peer.snapshot();
    let [queued] = snapshot.follow_up.queue.as_slice() else {
        panic!("expected one queued message");
    };
    assert_eq!(queued.id, queue_id);
    assert_eq!(queued.text, "send when the prompt finishes");
    let prompt_count = || {
        peer.wire()
            .iter()
            .filter(|record| record["method"] == "session/prompt")
            .count()
    };
    assert_eq!(prompt_count(), 1);

    fs::write(peer.fixture.0.join("release-prompt"), []).unwrap();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let snapshot = peer.snapshot();
        if snapshot.follow_up.queue.is_empty() && prompt_count() == 2 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the queued send did not dispatch"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    peer.app.close(true).unwrap();
}

#[test]
fn acp_queue_waits_for_prompt_evidence() {
    rpc_queue_waits_for_prompt_evidence(crate::conversation::RuntimeKind::Acp, false, None);
    rpc_queue_waits_for_prompt_evidence(crate::conversation::RuntimeKind::Acp, true, None);
}

#[test]
fn deepseek_queue_waits_for_prompt_evidence() {
    rpc_queue_waits_for_prompt_evidence(crate::conversation::RuntimeKind::DeepSeek, false, None);
    rpc_queue_waits_for_prompt_evidence(crate::conversation::RuntimeKind::DeepSeek, true, None);
}

#[test]
fn acp_prompt_outcome_controls_queue_continuation() {
    use crate::conversation::RuntimeKind::Acp;
    for reason in ["max_turn_requests", "refusal"] {
        rpc_queue_waits_for_prompt_evidence(Acp, true, Some(reason));
    }
}

fn rpc_queue_waits_for_prompt_evidence(
    kind: crate::conversation::RuntimeKind,
    accept_before_error: bool,
    stop_reason: Option<&str>,
) {
    use crate::{
        SendQueueOperation as Op,
        conversation::{QueuePause, QueueWait},
    };
    let fixture = Fixture(TempRoot::new("acp-prompt-peer"));
    let binary = fixture.0.join("prompt-peer");
    fs::write(&binary, include_str!("../fixtures/acp_prompt.py")).unwrap();
    let AcpControlPeer {
        fixture,
        app,
        id,
        selection,
    } = AcpControlPeer::launch(fixture, &binary, kind);
    let execute = |command| app.execute(ClientViewId("control-view".into()), command);
    let Response::EditSendQueue(queued) = execute(Command::EditSendQueue {
        submission_id: Some("rpc-queue".into()),
        runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        operation: Op::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection,
            turn: control_turn("keep the original"),
        },
    })
    .unwrap() else {
        panic!("queue response")
    };
    if let Some(reason) = stop_reason {
        fs::write(fixture.0.join("stop-reason"), reason).unwrap();
    }
    fixture.wait("entered-prompt");
    let pending = control_snapshot(&app, &id).follow_up;
    if accept_before_error {
        fs::write(fixture.0.join("accept-before-error"), []).unwrap();
    }
    fs::write(fixture.0.join("release-prompt"), []).unwrap();
    assert_eq!(
        pending.waiting,
        Some(QueueWait::DeliveryConfirmation),
        "{kind:?}"
    );
    let [head] = pending.queue.as_slice() else {
        panic!("pending head")
    };
    assert_eq!(
        queued.submission_receipt,
        Some(crate::SubmissionReceipt::Queued {
            queue_id: head.id.clone()
        })
    );
    let deadline = Instant::now() + Duration::from_secs(4);
    if accept_before_error {
        loop {
            let snapshot = control_snapshot(&app, &id);
            if snapshot.follow_up.queue.is_empty() {
                assert_eq!(snapshot.run_state, crate::conversation::RunState::Running);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{kind:?} did not attribute the update"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        if stop_reason.is_some() {
            execute(Command::EditSendQueue {
                submission_id: None,
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                operation: Op::Add {
                    source_runtime_id: "synthetic".into(),
                    target_runtime_id: "synthetic".into(),
                    selection: None,
                    turn: control_turn("next prompt"),
                },
            })
            .unwrap();
        }
        fs::write(fixture.0.join("release-error"), []).unwrap();
    }
    if let Some(reason) = stop_reason {
        if reason == "end_turn" {
            fixture.wait("entered-next-prompt");
            assert_eq!(control_snapshot(&app, &id).follow_up.paused, None);
        } else {
            loop {
                let follow = control_snapshot(&app, &id).follow_up;
                assert!(!fixture.0.join("entered-next-prompt").exists(), "{reason}");
                if follow.paused == Some(QueuePause::TurnStopped) {
                    assert_eq!(follow.queue[0].text, "next prompt");
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "{reason} did not pause the queue"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        app.close(true).unwrap();
        return;
    }
    loop {
        let snapshot = control_snapshot(&app, &id);
        let follow = snapshot.follow_up;
        if accept_before_error && snapshot.run_state == crate::conversation::RunState::Failed {
            assert!(follow.queue.is_empty(), "late error reversed acceptance");
            if kind == crate::conversation::RuntimeKind::Acp {
                let [turn] = snapshot.transcript_turns.as_slice() else {
                    panic!("late error removed the accepted input");
                };
                assert_eq!(turn.outcome, Some(crate::TurnOutcome::Failed));
            }
            break;
        }
        if follow.paused == Some(QueuePause::SendFailed) {
            assert_eq!(follow.queue[0].id, head.id);
            assert_eq!(follow.queue[0].text, "keep the original");
            assert_eq!(follow.queue[0].operation_id, head.operation_id);
            if kind == crate::conversation::RuntimeKind::Acp {
                assert!(snapshot.transcript_turns.is_empty());
            }
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{kind:?} did not settle the rejection"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    app.close(true).unwrap();
}
