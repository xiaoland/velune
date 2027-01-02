use super::*;

fn lifecycle(peer: &mut Peer, request: &Value, state: &str) {
    peer.native(json!({
        "type": "command_lifecycle",
        "session_id": request["session_id"],
        "command_uuid": request["uuid"],
        "state": state,
    }));
}

fn running() -> (Peer<'static>, Value) {
    let mut peer = Peer::registered_with(&CLAUDE, |config| {
        config["gate"]
            .as_array_mut()
            .unwrap()
            .push(json!("cancel_async_message"));
    });
    peer.create();
    let first = peer.start_turn("foreground");
    peer.native(json!({
        "type": "system",
        "subtype": "init",
        "session_id": first["session_id"],
        "capabilities": ["msg_lifecycle_v1", "interrupt_cancel_queued_v1"],
    }));
    peer.fence();
    (peer, first)
}

fn queued(peer: &mut Peer) -> (String, Value) {
    let id = peer.queue("native head");
    let request = peer.prompt("native head");
    assert_eq!(request["priority"], "later");
    (id, request)
}

fn receipt(peer: &mut Peer, id: &str, request: &Value, history_turns: usize) -> DeliveredSnapshot {
    lifecycle(peer, request, "queued");
    let snapshot = peer.snapshot_when("native queued receipt", |s| {
        s.follow_up.waiting != Some(QueueWait::DeliveryConfirmation)
            && s.follow_up
                .queue
                .iter()
                .any(|q| q.id == id && q.edit_context.is_some() && q.operation_id.is_some())
    });
    assert_eq!(snapshot.transcript_turns.len(), history_turns);
    assert!(!snapshot.messages.iter().any(|m| request["uuid"] == m.id));
    let observed = read_snapshot(
        |command| peer.app.execute(ClientViewId("observer".into()), command),
        &peer.id,
    )
    .unwrap();
    assert_eq!(queue_ids(&observed), queue_ids(&snapshot));
    assert!(!observed.messages.iter().any(|m| request["uuid"] == m.id));
    snapshot
}

fn withdraw_receipt(peer: &mut Peer, queued: &Value) {
    let cancel = peer.read("cancel_async_message");
    assert_eq!(cancel["request"]["message_uuid"], queued["uuid"]);
    lifecycle(peer, queued, "cancelled");
    peer.native(json!({
        "type":"control_response",
        "response":{"subtype":"success","request_id":cancel["request_id"],
                    "response":{"cancelled":true,"message_uuid":queued["uuid"]}}
    }));
}

#[test]
fn claude_native_queue_before_foreground_completed() {
    let (mut peer, first) = running();
    let (id, request) = queued(&mut peer);
    receipt(&mut peer, &id, &request, 1);
    assert_eq!(request["pid"], first["pid"]);
    let tail = peer.queue("native tail");
    peer.fence();
    assert_eq!(
        peer.requests("user").len(),
        2,
        "Claude merges concurrent later inputs"
    );

    peer.signal(Signal::Completed, &first);
    lifecycle(&mut peer, &request, "started");
    let snapshot = peer.snapshot_when("native head started", |s| {
        s.transcript_turns.len() == 2 && queue_ids(s) == [tail.as_str()]
    });
    assert_eq!(
        snapshot
            .messages
            .iter()
            .filter(|m| request["uuid"] == m.id)
            .count(),
        1
    );
    let next = peer.prompt("native tail");
    assert_eq!(next["pid"], first["pid"]);
    lifecycle(&mut peer, &next, "queued");
    lifecycle(&mut peer, &request, "started");
    peer.fence();
    assert_eq!(peer.snapshot().unwrap().transcript_turns.len(), 2);
    peer.signal(Signal::Completed, &request);
    lifecycle(&mut peer, &next, "started");
    peer.signal(Signal::Completed, &next);
    peer.snapshot_when("queue drained", |s| s.follow_up.queue.is_empty());
    peer.done_retained();
}

#[test]
fn claude_native_queue_after_result_before_completion() {
    let (mut peer, first) = running();
    peer.native(json!({"type":"result","subtype":"success","is_error":false,
        "session_id":first["session_id"],"user_message_uuid":first["uuid"]}));
    let (id, request) = queued(&mut peer);
    receipt(&mut peer, &id, &request, 1);
    peer.disconnect();
}

#[test]
fn claude_native_queue_edit_replaces_only_after_withdrawal() {
    let (mut peer, _first) = running();
    let (id, request) = queued(&mut peer);
    receipt(&mut peer, &id, &request, 1);
    let result = peer.begin(peer.edit_queue(SendQueueOperation::Edit {
        id: id.clone(),
        text: "edited head".into(),
    }));
    withdraw_receipt(&mut peer, &request);
    response(result).unwrap();
    let replacement = peer.prompt("edited head");
    assert_ne!(replacement["uuid"], request["uuid"]);
    receipt(&mut peer, &id, &replacement, 1);
    assert_eq!(peer.requests("user").len(), 3);
    peer.disconnect();
}

#[test]
fn claude_native_queue_withdraw_removes_without_resending() {
    let (mut peer, first) = running();
    let (id, request) = queued(&mut peer);
    let snapshot = receipt(&mut peer, &id, &request, 1);
    let revision = snapshot.follow_up.queue[0]
        .edit_context
        .as_ref()
        .unwrap()
        .revision;
    let result = peer.begin(peer.edit_queue(SendQueueOperation::Withdraw {
        id,
        expected_revision: revision,
    }));
    withdraw_receipt(&mut peer, &request);
    response(result).unwrap();
    peer.signal(Signal::Completed, &first);
    peer.snapshot_when("withdrawn queue", |s| s.follow_up.queue.is_empty());
    assert_eq!(peer.requests("user").len(), 2);
    peer.done_retained();
}

#[test]
fn claude_native_queue_stop_returns_cancelled_head() {
    let (mut peer, first) = running();
    let (id, request) = queued(&mut peer);
    receipt(&mut peer, &id, &request, 1);
    let stopped = peer.cancel();
    let interrupt = peer.read("interrupt");
    assert_eq!(interrupt["request"]["cancel_queued"], true);
    lifecycle(&mut peer, &request, "cancelled");
    peer.native(json!({"type":"control_response","response":{"subtype":"success",
        "request_id":interrupt["request_id"],"response":{"still_queued":[],"cancelled":[request["uuid"]]}}}));
    response(stopped).unwrap();
    peer.signal(Signal::Cancelled, &first);
    let snapshot = peer.snapshot_when("stopped with native head returned", |s| {
        s.follow_up.paused == Some(QueuePause::TurnStopped) && first_turn_ended(s)
    });
    assert_eq!(queue_ids(&snapshot), [id.as_str()]);
    assert_eq!(peer.requests("user").len(), 2);
    peer.done();
}

#[test]
fn claude_native_queue_lost_receipt_cannot_retry_on_reconnect() {
    let (mut peer, _first) = running();
    let (id, _request) = queued(&mut peer);
    peer.disconnect();
    let snapshot = peer.after_disconnect("unknown native input", |s| {
        s.follow_up.paused == Some(QueuePause::DeliveryUnknown)
    });
    let item = &snapshot.follow_up.queue[0];
    assert_eq!(item.id, id);
    let operation_id = item.operation_id.clone().unwrap();
    assert!(
        peer.execute(peer.edit_queue(SendQueueOperation::RetryUnknown {
            id: id.clone(),
            operation_id,
        }))
        .is_err()
    );
    let Response::OpenConversation(reopened) = peer
        .execute(Command::OpenConversation {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: peer.id.clone(),
        })
        .unwrap()
    else {
        panic!("expected reopen response");
    };
    assert_eq!(queue_ids(&reopened.snapshot.unwrap()), [id.as_str()]);
    assert_eq!(peer.requests("user").len(), 2);
    assert_eq!(queue_ids(&peer.snapshot().unwrap()), [id.as_str()]);
}

#[test]
fn claude_native_queue_configuration_barrier_preserves_order() {
    let (mut peer, first) = running();
    let (id, request) = queued(&mut peer);
    receipt(&mut peer, &id, &request, 1);
    let different = peer.queue_with("different model", Some((CLAUDE.next)()));
    let tail = peer.queue("compatible tail");
    peer.signal(Signal::Completed, &first);
    lifecycle(&mut peer, &request, "started");
    peer.fence();
    assert_eq!(peer.requests("user").len(), 2);
    assert_eq!(
        queue_ids(&peer.snapshot().unwrap()),
        [different.as_str(), tail.as_str()]
    );
    peer.execute(peer.edit_queue(SendQueueOperation::Remove {
        id: different,
        expected_revision: None,
    }))
    .unwrap();
    let compatible = peer.prompt("compatible tail");
    receipt(&mut peer, &tail, &compatible, 2);
    peer.disconnect();
}

#[test]
fn claude_native_queue_insert_withdraws_before_steering() {
    let (mut peer, _first) = running();
    let (id, request) = queued(&mut peer);
    receipt(&mut peer, &id, &request, 1);
    let result = peer.begin(peer.edit_queue(SendQueueOperation::Steer {
        id,
        expected_revision: None,
    }));
    withdraw_receipt(&mut peer, &request);
    let inserted = peer.prompt("native head");
    assert_ne!(inserted["uuid"], request["uuid"]);
    assert_ne!(inserted["priority"], "later");
    response(result).unwrap();
    lifecycle(&mut peer, &inserted, "started");
    peer.snapshot_when("steered queue empty", |s| s.follow_up.queue.is_empty());
    assert_eq!(peer.requests("user").len(), 3);
    peer.disconnect();
}

#[test]
fn claude_native_queue_stale_edit_does_not_withdraw() {
    let (mut peer, _) = running();
    let (id, request) = queued(&mut peer);
    let snapshot = receipt(&mut peer, &id, &request, 1);
    let revision = snapshot.follow_up.queue[0]
        .edit_context
        .as_ref()
        .unwrap()
        .revision;
    let error = peer
        .execute(peer.edit_queue(SendQueueOperation::Remove {
            id: id.clone(),
            expected_revision: Some(revision + 1),
        }))
        .err()
        .expect("stale edit rejected");
    assert_eq!(error.code, "queued_message_changed");
    peer.fence();
    assert!(peer.requests("cancel_async_message").is_empty());
    assert_eq!(queue_ids(&peer.snapshot().unwrap()), [id.as_str()]);
    peer.disconnect();
}

#[test]
fn claude_native_queue_stop_racing_start_keeps_tail_paused() {
    let (mut peer, first) = running();
    let (id, request) = queued(&mut peer);
    receipt(&mut peer, &id, &request, 1);
    let tail = peer.queue("paused tail");
    let stopped = peer.cancel();
    let interrupt = peer.read("interrupt");
    assert_eq!(interrupt["request"]["cancel_queued"], true);
    peer.native(
        json!({"type":"control_response","response":{"subtype":"success",
        "request_id":interrupt["request_id"],"response":{"still_queued":[],"cancelled":[]}}}),
    );
    response(stopped).unwrap();
    peer.signal(Signal::Completed, &first);
    lifecycle(&mut peer, &request, "started");
    let second = peer.read("racing start interrupt");
    assert_eq!(second["request"]["subtype"], "interrupt");
    peer.native(
        json!({"type":"control_response","response":{"subtype":"success",
        "request_id":second["request_id"],"response":{"still_queued":[],"cancelled":[]}}}),
    );
    peer.signal(Signal::Cancelled, &request);
    let snapshot = peer.snapshot_when("paused after racing start", |s| {
        s.follow_up.paused == Some(QueuePause::TurnStopped)
            && s.transcript_turns.len() == 2
            && s.transcript_turns.iter().all(|turn| !turn.is_running)
    });
    assert_eq!(queue_ids(&snapshot), [tail.as_str()]);
    assert_eq!(peer.requests("user").len(), 2);
    peer.done();
}

#[test]
fn claude_native_queue_uncertain_image_recovers_after_host_restart() {
    let (mut peer, _) = running();
    let image = peer.root.write("native.png", b"\x89PNG\r\n\x1a\nsynthetic");
    let mut turn = input("image head");
    turn.attachments.push(image.display().to_string());
    let id = Peer::queued(
        "image-head",
        peer.execute(peer.add_input(turn, "image-head", None))
            .unwrap(),
    );
    let request = peer.read("native image head");
    assert_eq!(request["priority"], "later");
    assert_eq!(
        request["message"]["content"][0]["source"]["data"],
        "iVBORw0KGgpzeW50aGV0aWM="
    );
    receipt(&mut peer, &id, &request, 1);
    let saved: Value = serde_json::from_str(&peer.root.read(super::lifecycle::LEDGER)).unwrap();
    assert_eq!(
        saved["turns"][0]["queue"][0]["delivery"]["operationId"],
        request["uuid"]
    );
    peer.disconnect();
    peer.after_disconnect("unknown after disconnect", |s| {
        s.follow_up.paused == Some(QueuePause::DeliveryUnknown)
    });
    peer.app.close(false).unwrap();
    peer.app = Peer::open(&peer.root);
    assert!(
        velune_test_support::wait_until(LIMIT, || {
            peer.snapshot().is_ok_and(|s| {
                s.follow_up.paused == Some(QueuePause::DeliveryUnknown)
                    && queue_ids(&s) == [id.as_str()]
            })
        }),
        "recovered unknown image"
    );
    let snapshot = peer.snapshot().unwrap();
    assert_eq!(
        snapshot.follow_up.queue[0].operation_id.as_deref(),
        request["uuid"].as_str()
    );
    assert_eq!(
        snapshot.follow_up.queue[0].attachments,
        [image.display().to_string()]
    );
    assert_eq!(peer.requests("user").len(), 2);
    peer.app.close(false).unwrap();
}

#[test]
fn claude_native_queue_pending_handoff_can_stop() {
    let (mut peer, first) = running();
    let (id, request) = queued(&mut peer);
    peer.signal(Signal::Completed, &first);
    let snapshot = peer.snapshot_when("pending handoff", |s| {
        first_turn_ended(s) && s.follow_up.waiting == Some(QueueWait::DeliveryConfirmation)
    });
    assert_ne!(snapshot.follow_up.paused, Some(QueuePause::DeliveryUnknown));
    assert!(snapshot.actions.can_cancel);
    let target = snapshot
        .stop_target
        .expect("native queue must have a scoped stop target");
    let stopped = peer.begin(Command::CancelObservedTurn {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: peer.id.clone(),
        turn_id: target,
    });
    let interrupt = peer.read("interrupt in handoff");
    assert_eq!(interrupt["request"]["cancel_queued"], true);
    peer.native(json!({"type":"control_response","response":{"subtype":"success",
        "request_id":interrupt["request_id"],"response":{"still_queued":[],"cancelled":[request["uuid"]]}}}));
    response(stopped).unwrap();
    let snapshot = peer.snapshot_when("handoff withdrawn", |s| {
        s.follow_up.paused == Some(QueuePause::TurnStopped)
            && s.follow_up.queue[0].operation_id.is_none()
    });
    assert_eq!(queue_ids(&snapshot), [id.as_str()]);
    assert_eq!(peer.requests("user").len(), 2);
    peer.done_retained();
}

#[test]
fn claude_native_queue_move_withdraws_before_new_head() {
    let (mut peer, _) = running();
    let (id, request) = queued(&mut peer);
    receipt(&mut peer, &id, &request, 1);
    let tail = peer.queue("new head");
    let moved = peer.begin(peer.edit_queue(SendQueueOperation::Move {
        id: id.clone(),
        index: 1,
        expected_revision: None,
    }));
    withdraw_receipt(&mut peer, &request);
    response(moved).unwrap();
    let next = peer.prompt("new head");
    assert_eq!(next["priority"], "later");
    let snapshot = receipt(&mut peer, &tail, &next, 1);
    assert_eq!(queue_ids(&snapshot), [tail.as_str(), id.as_str()]);
    assert_eq!(peer.requests("user").len(), 3);
    peer.disconnect();
}

#[test]
fn claude_native_queue_delayed_receipt_is_waiting_until_disconnect() {
    let (mut peer, _) = running();
    let (id, request) = queued(&mut peer);
    for _ in 0..5 {
        peer.fence();
        let snapshot = peer.snapshot().unwrap();
        assert_ne!(snapshot.follow_up.paused, Some(QueuePause::DeliveryUnknown));
        assert_eq!(
            snapshot.follow_up.waiting,
            Some(QueueWait::DeliveryConfirmation)
        );
        let head = &snapshot.follow_up.queue[0];
        assert_eq!(head.id, id);
        assert_eq!(head.operation_id.as_deref(), request["uuid"].as_str());
        assert!(!head.actions.retry_unknown.enabled);
        assert!(!head.actions.discard_unknown.enabled);
        assert!(head.actions.withdraw.enabled);
        assert!(snapshot.actions.can_cancel);
    }
    peer.disconnect();
    let snapshot = peer.after_disconnect("native receipt lost", |s| {
        s.follow_up.paused == Some(QueuePause::DeliveryUnknown)
    });
    assert_eq!(
        snapshot.follow_up.queue[0].operation_id.as_deref(),
        request["uuid"].as_str()
    );
    assert!(snapshot.follow_up.queue[0].delivery_locked);
    assert_eq!(peer.requests("user").len(), 2);
}

#[test]
fn claude_native_queue_edit_before_receipt_requires_withdrawal() {
    let (mut peer, _) = running();
    let (id, request) = queued(&mut peer);
    peer.fence();
    let snapshot = peer.snapshot().unwrap();
    assert_eq!(
        snapshot.follow_up.waiting,
        Some(QueueWait::DeliveryConfirmation)
    );
    assert!(snapshot.follow_up.queue[0].actions.edit.enabled);
    let result = peer.begin(peer.edit_queue(SendQueueOperation::Edit {
        id: id.clone(),
        text: "edited before receipt".into(),
    }));
    withdraw_receipt(&mut peer, &request);
    response(result).unwrap();
    let replacement = peer.prompt("edited before receipt");
    assert_ne!(replacement["uuid"], request["uuid"]);
    receipt(&mut peer, &id, &replacement, 1);
    assert_eq!(peer.requests("user").len(), 3);
    peer.disconnect();
}

#[test]
fn claude_native_queue_unconfirmed_withdrawal_is_unknown() {
    let (mut peer, _) = running();
    let (id, request) = queued(&mut peer);
    let result = peer.begin(peer.edit_queue(SendQueueOperation::Remove {
        id: id.clone(),
        expected_revision: None,
    }));
    let cancel = peer.read("cancel_async_message");
    assert_eq!(cancel["request"]["message_uuid"], request["uuid"]);
    peer.native(json!({"type":"control_response","response":{"subtype":"success",
        "request_id":cancel["request_id"],"response":{"cancelled":false,"message_uuid":request["uuid"]}}}));
    assert!(response(result).is_err());
    let snapshot = peer.snapshot_when("withdrawal unconfirmed", |s| {
        s.follow_up.paused == Some(QueuePause::DeliveryUnknown)
    });
    assert_ne!(
        snapshot.follow_up.waiting,
        Some(QueueWait::DeliveryConfirmation)
    );
    assert_eq!(queue_ids(&snapshot), [id.as_str()]);
    assert!(snapshot.follow_up.queue[0].delivery_locked);
    assert_eq!(peer.requests("user").len(), 2);
    peer.disconnect();
}

#[test]
fn claude_native_queue_persist_failure_falls_back_without_retrying_prequeue() {
    let (mut peer, first) = running();
    let ledger = peer.root.write(super::lifecycle::LEDGER, b"invalid ledger");
    let id = peer.queue("local fallback");
    peer.fence();
    let snapshot = peer.snapshot().unwrap();
    assert_eq!(queue_ids(&snapshot), [id.as_str()]);
    assert!(snapshot.follow_up.queue[0].operation_id.is_none());
    assert!(snapshot.follow_up.queue[0].actions.edit.enabled);
    assert_eq!(std::fs::read(&ledger).unwrap(), b"invalid ledger");
    std::fs::remove_file(ledger).unwrap();
    // Even when persistence becomes available, this item stays on the ordinary queue path.
    for _ in 0..5 {
        peer.fence();
        assert!(
            peer.snapshot().unwrap().follow_up.queue[0]
                .operation_id
                .is_none()
        );
        assert_eq!(peer.requests("user").len(), 1);
    }
    peer.signal(Signal::Completed, &first);
    let next = peer.prompt("local fallback");
    assert_eq!(next["pid"], first["pid"]);
    // Ordinary Claude submission also uses priority "later". Its queued receipt
    // settles the local item immediately, even before the command starts.
    lifecycle(&mut peer, &next, "queued");
    peer.snapshot_when("fallback accepted", |s| {
        s.follow_up.queue.is_empty() && s.messages.iter().any(|m| next["uuid"] == m.id)
    });
    peer.signal(Signal::Completed, &next);
    peer.snapshot_when("fallback executed", |s| s.follow_up.queue.is_empty());
    assert_eq!(peer.requests("user").len(), 2);
    peer.done_retained();
}
