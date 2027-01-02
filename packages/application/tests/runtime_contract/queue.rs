use super::*;

pub(super) fn c02_idle_send(runtime: &Runtime) {
    let mut peer = Peer::new(runtime);
    let result = peer.send("direct");
    let turn = peer.prompt("direct");
    // ACP projects a local echo on dispatch. A foreign receipt must not add a user turn.
    let before = runtime
        .inspect_pending
        .then(|| peer.snapshot().unwrap().transcript_turns.len());
    peer.foreign_receipt(&turn);
    if let Some(before) = before {
        assert_eq!(
            peer.snapshot().unwrap().transcript_turns.len(),
            before,
            "C02 unrelated frame published a user turn"
        );
    }
    assert!(
        matches!(result.try_recv(), Err(TryRecvError::Empty)),
        "C02 unrelated frame completed direct send"
    );
    peer.signal(Signal::Accepted, &turn);
    let Response::SendTurn(sent) = response(result).unwrap() else {
        panic!("send response")
    };
    assert_eq!(sent.submission_receipt, Some(SubmissionReceipt::Sending));
    peer.signal(Signal::Echo, &turn);
    peer.signal(Signal::Completed, &turn);
    peer.snapshot_when("direct turn ended", first_turn_ended);
    if runtime.kind == velune_conversation::RuntimeKind::ClaudeCode {
        peer.claude_idle_retained();
        let next = peer.start_turn("next idle input");
        assert_eq!(next["pid"], turn["pid"]);
        assert_eq!(next["session_id"], turn["session_id"]);
        peer.signal(Signal::Completed, &next);
        peer.snapshot_when("second turn ended", |s| {
            s.run_state == RunState::Idle && history::texts(s) == ["direct", "next idle input"]
        });
    }
    peer.done_retained();
}

pub(super) fn c03_c04_fifo_waits_for_receipt(runtime: &Runtime) {
    let mut peer = Peer::new(runtime);
    let first = peer.start_turn("foreground");
    if let Some(server) = runtime.server_queue {
        return (server.fifo)(peer, &first);
    }
    let head = peer.queue("head");
    let tail = peer.queue("tail");
    // C03/C05: the TCP peer must see both sends without another client
    // command after each native terminal. In particular, do not read a snapshot.
    peer.signal(Signal::Completed, &first);
    let queued = peer.prompt("head");
    if runtime.kind == velune_conversation::RuntimeKind::ClaudeCode {
        assert_eq!(queued["pid"], first["pid"]);
    }
    peer.foreign_receipt(&queued);
    let pending = peer.snapshot().unwrap();
    assert_eq!(
        queue_ids(&pending),
        [head.as_str(), tail.as_str()],
        "C04 unconfirmed head must remain queued"
    );
    assert_eq!(
        pending.follow_up.waiting,
        Some(QueueWait::DeliveryConfirmation)
    );
    assert!(pending.follow_up.queue[0].edit_context.is_none());
    let attempt = pending.follow_up.queue[0].operation_id.as_deref();
    assert!(attempt.is_some());
    peer.signal(Signal::Accepted, &queued);
    peer.snapshot_when("only the accepted head is removed", |snapshot| {
        queue_ids(snapshot) == [tail.as_str()]
    });
    peer.signal(Signal::Echo, &queued);
    peer.signal(Signal::Completed, &queued);
    let queued = peer.prompt("tail");
    if runtime.kind == velune_conversation::RuntimeKind::ClaudeCode {
        assert_eq!(queued["pid"], first["pid"]);
    }
    peer.signal(Signal::Accepted, &queued);
    peer.signal(Signal::Echo, &queued);
    peer.signal(Signal::Completed, &queued);
    peer.snapshot_when("FIFO drained after the tail ended", |snapshot| {
        snapshot.follow_up.queue.is_empty() && snapshot.run_state == RunState::Idle
    });
    peer.done_retained();
}

pub(super) fn c04_rejection(runtime: &Runtime) {
    let mut peer = Peer::new(runtime);
    let (pending, queued) = peer.dispatch_head("rejected", runtime.reject_model);
    let attempt = match &pending {
        Pending::Local(head) => {
            let waiting = peer.snapshot().unwrap().follow_up;
            assert_eq!(waiting.waiting, Some(QueueWait::DeliveryConfirmation));
            let [slot] = waiting.queue.as_slice() else {
                panic!("expected one pending head");
            };
            assert_eq!(&slot.id, head);
            assert!(slot.edit_context.is_none());
            Some(slot.operation_id.clone().expect("pending attempt identity"))
        }
        Pending::Server(_) => None,
    };
    peer.signal(Signal::Rejected, &queued);
    let head = match pending {
        Pending::Server(result) => {
            let failure = response(result).err().expect("expected rejection");
            assert_eq!(failure.class(), velune_application::FailureClass::Defect);
            assert!(failure.message.contains("Space rejected the prompt"));
            peer.done();
            return;
        }
        Pending::Local(id) => id,
    };
    peer.foreign_receipt(&queued);
    let settled = peer.snapshot_when("explicit rejection settled", |snapshot| {
        snapshot.follow_up.paused == Some(QueuePause::SendFailed)
    });
    assert_eq!(
        queue_ids(&settled),
        [head.as_str()],
        "C04 explicit rejection must retain the original head"
    );
    let slot = &settled.follow_up.queue[0];
    assert_eq!(slot.text, "rejected");
    assert_eq!(slot.submission_id.as_deref(), Some("rejected"));
    assert_eq!(slot.operation_id, attempt);
    assert!(slot.edit_context.is_some());
    if runtime.kind == velune_application::conversation::RuntimeKind::Pi {
        assert_eq!(settled.run_state, RunState::Failed);
    }
    peer.done_retained();
}

pub(super) fn c04_disconnect_leaves_delivery_unknown(runtime: &Runtime) {
    let mut peer = Peer::new(runtime);
    let (pending, queued) = peer.dispatch_head("lost receipt", None);
    let head = match pending {
        Pending::Server(result) => {
            peer.disconnect();
            let failure = response(result).err().expect("expected lost receipt");
            assert_eq!(failure.code, "runtime_operation_indeterminate");
            peer.done();
            return;
        }
        Pending::Local(id) => id,
    };
    peer.foreign_receipt(&queued);
    let pending = peer.snapshot().unwrap();
    let attempt = pending.follow_up.queue[0].operation_id.as_ref().unwrap();
    peer.disconnect();
    let settled = peer.after_disconnect("disconnect settled the attempt", |snapshot| {
        snapshot.follow_up.paused == Some(QueuePause::DeliveryUnknown)
    });
    assert_eq!(queue_ids(&settled), [head.as_str()]);
    assert_eq!(
        settled.follow_up.queue[0].operation_id.as_ref(),
        Some(attempt)
    );
    peer.done();
}

pub(super) const UNPROVEN: (Option<TurnOutcome>, QueuePause) = (None, QueuePause::TurnStopped);

pub(super) const FAILED: (Option<TurnOutcome>, QueuePause) =
    (Some(TurnOutcome::Failed), QueuePause::TurnFailed);

pub(super) fn c05_non_success(
    runtime: &Runtime,
    (outcome, pause): (Option<TurnOutcome>, QueuePause),
) {
    let mut peer = Peer::new(runtime);
    let turn = peer.start_turn("foreground");
    let head = peer.queue(AFTER_FAILURE);
    let before = peer.requests(runtime.prompt).len();
    peer.signal(Signal::NonSuccess, &turn);
    let ended = peer.snapshot_when("foreground ended", first_turn_ended);
    assert_eq!(ended.transcript_turns[0].outcome, outcome);
    assert_eq!(
        ended.follow_up.paused,
        runtime.server_queue.is_none().then_some(pause),
        "C05 only local tails need Velune's pause decision"
    );
    assert_eq!(queue_ids(&ended), [head.as_str()]);
    peer.done();
    assert_eq!(
        peer.requests(runtime.prompt).len(),
        before,
        "C05 failed work must not send the tail"
    );
}

pub(super) fn c06_stop(runtime: &Runtime, force: bool) -> DeliveredSnapshot {
    let mut peer = Peer::new(runtime);
    let turn = peer.start_turn("foreground");
    let head = peer.queue(AFTER_STOP);
    let stopping = peer.stop();
    let outcome = if force {
        response(peer.cancel()).unwrap();
        peer.expect_eof();
        None
    } else {
        peer.signal(Signal::Cancelled, &turn);
        Some(TurnOutcome::Cancelled)
    };
    let ended = peer.snapshot_when("stop ended the turn", first_turn_ended);
    assert_eq!(ended.transcript_turns[0].outcome, outcome);
    assert_eq!(
        ended.follow_up.paused,
        runtime
            .server_queue
            .is_none()
            .then_some(QueuePause::TurnStopped)
    );
    assert_eq!(queue_ids(&ended), [head.as_str()]);
    peer.done();
    stopping
}
