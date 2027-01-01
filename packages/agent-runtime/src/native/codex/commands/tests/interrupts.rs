use super::*;

#[cfg(unix)]
#[test]
fn codex_integration_late_reply_fact_survives_consumed_failure_receipt() {
    use std::time::{Duration, Instant};
    let mut fixture = CommandFixture::new("reject");
    fixture.start();
    let first = fixture.enqueue(CodexCommand::Send(CommandFixture::input("rejected")));
    fixture.poll_until(|session| !session.codex.commands.pending());
    let rejected = fixture.session.take_codex_receipt().unwrap();
    assert_eq!(rejected.ticket, *first);
    assert!(matches!(rejected.delivery, CodexDelivery::Rejected { .. }));
    let d = Instant::now() - Duration::from_millis(1);
    let (sender, write) = crate::transport::WriteReceipt::test_pending(d);
    let ticket = fixture.session.codex_install_operation(
        100,
        json!("synthetic-reply"),
        d,
        CommandOperationKind::Reply {
            interaction_id: "synthetic".into(),
            write,
        },
    );
    assert!(fixture.session.codex_harvest_commands().is_err());
    fixture.session.fail_connection("test");
    while fixture.session.take_codex_receipt().is_some() {}
    sender
        .send(crate::transport::WriteOutcome::Written(
            crate::WriteCompletion {
                started_at: d - Duration::from_millis(1),
                completed_at: d + Duration::from_millis(1),
                deadline: d,
            },
        ))
        .unwrap();
    fixture.session.poll().unwrap();
    let receipt = fixture.session.take_codex_receipt().unwrap();
    assert_eq!(receipt.ticket, ticket);
    assert!(matches!(
        receipt.delivery,
        CodexDelivery::Indeterminate { .. }
    ));
    assert!(
        matches!(receipt.physical_write,Some(crate::WriteFact::Written(c)) if !c.met_deadline())
    );
    assert!(fixture.session.requires_failure_cleanup());
}

#[cfg(unix)]
#[test]
fn codex_commands_child_interrupts_keep_approvals_live_and_preserve_partial_delivery() {
    for mode in ["children-reject", "children-disconnect", "children-hold"] {
        let mut f = CommandFixture::new(mode);
        f.start();
        f.wait_for_child_turns();
        let ticket = f
            .session
            .enqueue_codex_command(
                CodexCommand::StopBackground,
                std::time::Instant::now() + std::time::Duration::from_millis(300),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut replied = false;
        while f.session.codex.commands.receipts.is_empty() {
            assert!(std::time::Instant::now() < deadline);
            let _ = f.session.poll();
            if !replied && let Some(id) = f.session.interactions.keys().next().cloned() {
                f.enqueue(CodexCommand::Reply {
                    interaction_id: id,
                    reply: RuntimeInteractionReply::Decision {
                        option_id: "accept".into(),
                    },
                });
                replied = true;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        while f
            .session
            .codex
            .commands
            .pending
            .contains_key(&ticket.sequence)
        {
            assert!(std::time::Instant::now() < deadline);
            let _ = f.session.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let receipts: Vec<_> = std::iter::from_fn(|| f.session.take_codex_receipt()).collect();
        let receipt = receipts.into_iter().find(|r| r.ticket == *ticket).unwrap();
        let CodexDelivery::Interrupts { children } = &receipt.delivery else {
            panic!("aggregate receipt")
        };
        assert_eq!(children.len(), 2);
        assert!(
            children.iter().any(|r| r.thread_id == "child-a"
                && matches!(r.delivery, CodexInterruptDelivery::Accepted))
        );
        let b = children.iter().find(|r| r.thread_id == "child-b").unwrap();
        if mode == "children-reject" {
            assert!(matches!(
                b.delivery,
                CodexInterruptDelivery::Rejected { .. }
            ));
            assert!(replied);
            assert_eq!(
                f.session.work().unwrap().len(),
                2,
                "interrupt ACK does not remove native work"
            );
        } else {
            assert!(matches!(
                b.delivery,
                CodexInterruptDelivery::Indeterminate { .. }
            ));
            assert!(
                !f.session.process_ended,
                "failed group retains its process owner"
            );
        }
        let wire = f.wire();
        let interrupts: Vec<_> = wire
            .iter()
            .filter(|r| r["method"] == "turn/interrupt")
            .collect();
        assert_eq!(interrupts.len(), 2);
        assert!(
            interrupts
                .iter()
                .all(|r| r["params"]["threadId"] != "thread")
        );
    }
}

#[cfg(unix)]
#[test]
fn codex_commands_expired_send_blocks_longer_lived_child_interrupts() {
    let mut f = CommandFixture::new("children-deadline");
    f.start();
    f.wait_for_child_turns();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(150);
    let send = f
        .session
        .enqueue_codex_command(CodexCommand::Send(CommandFixture::input("once")), deadline)
        .unwrap();
    let stop = f.enqueue(CodexCommand::StopBackground);
    std::thread::sleep(
        deadline.saturating_duration_since(std::time::Instant::now())
            + std::time::Duration::from_millis(20),
    );
    assert!(f.session.poll().is_err());
    assert!(f.session.failed);
    assert!(
        !f.session.process_ended,
        "failure barrier must not perform cleanup"
    );
    let receipts: Vec<_> = std::iter::from_fn(|| f.session.take_codex_receipt()).collect();
    assert!(receipts.iter().any(
            |r| r.ticket == *send && matches!(r.delivery, CodexDelivery::Indeterminate { .. })
        ));
    let receipt = receipts.into_iter().find(|r| r.ticket == *stop).unwrap();
    let CodexDelivery::Interrupts { children } = &receipt.delivery else {
        panic!()
    };
    assert_eq!(children.len(), 2);
    assert!(children.iter().all(|child| child.request_id.is_none()
        && matches!(child.delivery, CodexInterruptDelivery::NotDispatched)));
    std::thread::sleep(std::time::Duration::from_millis(30));
    let wire = f.wire();
    assert_eq!(
        wire.iter().filter(|r| r["method"] == "turn/start").count(),
        1
    );
    assert!(!wire.iter().any(|r| r["method"] == "turn/interrupt"));
    f.session.shutdown().unwrap();
    assert!(f.session.process_ended);
}

#[cfg(unix)]
#[test]
fn codex_commands_stop_child_accepts_only_the_runtime_prefix_published_by_work() {
    for remap in [false, true] {
        let mut f = CommandFixture::new("children-reject");
        f.start();
        f.wait_for_child_turns();
        let prefix = if remap {
            let source = f.session.owned_snapshot().unwrap().map(|source| {
                let mut conversation = source.conversation;
                conversation.runtime_id = "source-runtime".into();
                conversation
            });
            f.session.set_conversation(source);
            "source-runtime"
        } else {
            "codex"
        };
        assert_eq!(f.session.snapshot().unwrap().context_runtime_id, "codex");
        let work = f.session.work().unwrap();
        let expected_id = format!("{prefix}:child-a");
        let child = work
            .iter()
            .filter_map(|task| task.conversation_id.as_ref())
            .find(|id| *id == &expected_id)
            .expect("work publishes the target's full runtime identity");
        let foreign = if remap { "codex" } else { "other" };
        for (invalid, cause) in [
            (
                format!("{foreign}:child-a"),
                "does not belong to this execution",
            ),
            (
                format!("{prefix}:thread"),
                "does not belong to this execution",
            ),
            (
                format!("{prefix}:not-owned"),
                "no longer belongs to this live work ledger",
            ),
        ] {
            let error = f
                .session
                .enqueue_codex_command(
                    CodexCommand::StopChild {
                        conversation_id: invalid.clone(),
                    },
                    std::time::Instant::now() + std::time::Duration::from_secs(1),
                )
                .expect_err("invalid child accepted");
            assert!(error.to_string().contains(cause), "{invalid}: {error}");
        }
        f.enqueue(CodexCommand::StopChild {
            conversation_id: child.clone(),
        });
        f.poll_until(|s| !s.codex.commands.pending());
        let receipt = f.session.take_codex_receipt().unwrap();
        let CodexDelivery::Interrupts { children } = &receipt.delivery else {
            panic!()
        };
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].thread_id, "child-a");
        assert!(matches!(
            children[0].delivery,
            CodexInterruptDelivery::Accepted
        ));
        let wire = f.wire();
        let interrupts: Vec<_> = wire
            .iter()
            .filter(|r| r["method"] == "turn/interrupt")
            .collect();
        assert_eq!(interrupts.len(), 1);
        assert_eq!(interrupts[0]["params"]["threadId"], "child-a");
        assert_eq!(
            f.session.codex.activity.threads["child-a"].state,
            BackgroundState::Stopping
        );
        assert_eq!(f.session.work().unwrap().len(), 2);
        assert_eq!(
            f.session.codex.activity.threads["child-b"].state,
            BackgroundState::Running
        );
    }
}

#[cfg(unix)]
#[test]
fn codex_commands_interrupt_batch_deadline_preserves_undispatched_targets_and_reply_capacity() {
    let mut f = CommandFixture::new("block-input");
    f.start();
    f.enqueue(CodexCommand::Send(CommandFixture::input(
        &"x".repeat(2 * 1024 * 1024),
    )));
    for index in 0..40 {
        f.session
            .codex_handle_record(json!({"method":"thread/started","params":{
                "thread":{"id":format!("child-{index}"),"parentThreadId":"thread"}
            }}))
            .unwrap();
        f.session
            .codex_handle_record(json!({"method":"turn/started","params":{
                "threadId":format!("child-{index}"),"turn":{"id":format!("turn-{index}")}
            }}))
            .unwrap();
    }
    let ticket = f
        .session
        .enqueue_codex_command(
            CodexCommand::StopBackground,
            std::time::Instant::now() + std::time::Duration::from_millis(150),
        )
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !f.session.failed {
        assert!(std::time::Instant::now() < deadline);
        let _ = f.session.poll();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let receipt = std::iter::from_fn(|| f.session.take_codex_receipt())
        .find(|r| r.ticket == *ticket)
        .unwrap();
    let CodexDelivery::Interrupts { children } = &receipt.delivery else {
        panic!()
    };
    assert_eq!(children.len(), 40);
    let dispatched = children.iter().filter(|r| r.request_id.is_some()).count();
    assert!(
        dispatched > 0 && dispatched < COMMAND_CAPACITY - REPLY_RESERVE,
        "one blocked send plus child batches must leave four ordinary writer slots free"
    );
    assert!(
        children
            .iter()
            .any(|r| matches!(r.delivery, CodexInterruptDelivery::NotDispatched))
    );
    assert!(
        children
            .iter()
            .any(|r| matches!(r.delivery, CodexInterruptDelivery::Indeterminate { .. }))
    );
    assert!(!f.session.process_ended);
}

#[cfg(unix)]
#[test]
fn codex_commands_unknown_request_does_not_wait_for_blocked_stdin_or_cleanup() {
    let mut f = CommandFixture::new("block-input");
    f.start();
    f.session
        .enqueue_codex_command(
            CodexCommand::Send(CommandFixture::input(&"x".repeat(2 * 1024 * 1024))),
            std::time::Instant::now() + std::time::Duration::from_millis(250),
        )
        .unwrap();
    std::fs::write(f.root.join("send-enqueued"), []).unwrap();
    let began = std::time::Instant::now();
    while !f.session.failed {
        let _ = f.session.poll();
        assert!(
            began.elapsed() < std::time::Duration::from_secs(2),
            "poll waited for stdin or cleanup"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        f.session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|message| message.blocks.iter().any(
                |block| matches!(block, MessageBlock::Notice { text } if text.contains("尚未支持"))
            ))
    );
    assert!(!f.session.process_ended);
    f.session.shutdown().unwrap();
    assert!(f.session.process_ended);
}

#[cfg(unix)]
#[test]
fn codex_commands_rejected_cancel_preserves_running_turn_and_steering() {
    let mut f = CommandFixture::new("cancel-reject");
    f.start();
    f.enqueue(CodexCommand::Send(CommandFixture::input("continue")));
    f.poll_until(|s| s.turn_id.as_deref() == Some("turn"));
    let cancel = f.enqueue(CodexCommand::Cancel);
    assert!(
        f.session.can_steer(),
        "local cancel admission cannot assert Stopping"
    );
    f.poll_until(|s| !s.codex.commands.receipts.is_empty());
    let receipt = f.session.take_codex_receipt().unwrap();
    assert_eq!(receipt.ticket, *cancel);
    assert!(matches!(receipt.delivery, CodexDelivery::Rejected { .. }));
    assert!(f.session.can_steer());
    let steer = f.enqueue(CodexCommand::Steer(CommandFixture::input(
        "still steerable",
    )));
    f.poll_until(|s| !s.codex.commands.receipts.is_empty());
    assert_eq!(f.session.take_codex_receipt().unwrap().ticket, *steer);
    assert!(f.session.can_steer());
    assert!(f.session.snapshot().unwrap().messages.iter().any(|message|
            message.blocks.iter().any(|block| matches!(block, MessageBlock::Text { text } if text.contains("still running")))));
    std::fs::write(f.root.join("mode"), "gated").unwrap();
    f.enqueue(CodexCommand::Cancel);
    f.poll_until(|s| s.snapshot().unwrap().run_state == RunState::Stopping);
    std::fs::write(f.root.join("mode"), "cancel-reject").unwrap();
    f.enqueue(CodexCommand::Cancel);
    f.poll_until(|s| s.codex.commands.receipts.len() == 2);
    assert_eq!(
        f.session.snapshot().unwrap().run_state,
        RunState::Stopping,
        "another rejected cancel cannot undo an already accepted one"
    );
}
