use super::*;

fn active() -> (Fixture, String) {
    let mut f = Fixture::with_version("2.1.327");
    f.session.settle(RunState::Idle);
    f.session.send(&composed_input()).unwrap();
    f.event(
        json!({"type":"system","subtype":"init","session_id":"parent",
        "capabilities":["interrupt_receipt_v1","interrupt_cancel_queued_v1"]}),
    );
    let id = f.session.snapshot().unwrap().messages[0].id.clone();
    lifecycle(&mut f, &id, "started");
    (f, id)
}

fn lifecycle(f: &mut Fixture, id: &str, state: &str) {
    f.event(json!({"type":"command_lifecycle","session_id":"parent",
        "command_uuid":id,"state":state}));
}

fn finish(f: &mut Fixture, id: &str) {
    f.event(json!({"type":"result","subtype":"success","user_message_uuids":[id]}));
    lifecycle(f, id, "completed");
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
}

fn hidden(f: &Fixture, id: &str) {
    let snapshot = f.session.snapshot().unwrap();
    assert!(!snapshot.messages.iter().any(|m| m.id == id));
    assert!(snapshot.executions.record(id).is_none());
}

fn facts(f: &mut Fixture, id: &str) -> Vec<ClaudeLaterState> {
    f.session
        .take_claude_later_facts()
        .into_iter()
        .filter(|fact| fact.message_id == id)
        .map(|fact| fact.state)
        .collect()
}

#[test]
fn slot_is_hidden_until_started_and_survives_previous_completion() {
    let (mut f, a) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    assert!(f.session.queue_claude_later(&composed_input()).is_err());
    f.event(
        json!({"type":"command_lifecycle","state":"started","command_uuid":b,"session_id":"other"}),
    );
    f.event(json!({"type":"command_lifecycle","session_id":"parent",
        "command_uuid":b,"state":"queued","timestamp":1234}));
    assert_eq!(
        facts(&mut f, &b),
        [ClaudeLaterState::Pending, ClaudeLaterState::Queued]
    );
    hidden(&f, &b);
    finish(&mut f, &a);
    hidden(&f, &b);
    assert!(!f.session.turn_running());
    f.session.poll().unwrap();
    assert!(!f.session.process_ended);
    lifecycle(&mut f, &b, "started");
    assert!(f.session.turn_running());
    assert!(
        f.session
            .snapshot()
            .unwrap()
            .executions
            .record(&b)
            .is_some()
    );
    finish(&mut f, &b);
    assert_eq!(
        facts(&mut f, &b),
        [ClaudeLaterState::Started, ClaudeLaterState::Completed]
    );
    let snapshot = f.session.snapshot().unwrap();
    assert_eq!(
        snapshot
            .messages
            .iter()
            .find(|message| message.id == b)
            .unwrap()
            .timestamp_unix_ms,
        Some(1234)
    );
    assert_eq!(
        snapshot.executions.record(&a).unwrap().outcome,
        Some(TurnOutcome::Completed)
    );
    assert_eq!(
        snapshot.executions.record(&b).unwrap().outcome,
        Some(TurnOutcome::Completed)
    );
}

#[test]
fn slot_batch_exposes_settled_turn_before_next_started() {
    let (mut f, a) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    lifecycle(&mut f, &b, "queued");
    f.session
        .rpc
        .claude_control(json!({"subtype":"test_emit","records":[
            {"type":"result","subtype":"success","user_message_uuids":[a]},
            {"type":"command_lifecycle","session_id":"parent","command_uuid":a,"state":"completed"},
            {"type":"system","subtype":"session_state_changed","state":"idle"},
            {"type":"command_lifecycle","session_id":"parent","command_uuid":b,"state":"started"}
        ]}))
        .unwrap();
    f.until(|session| !session.turn_running());
    hidden(&f, &b);
    assert_eq!(
        f.session
            .snapshot()
            .unwrap()
            .executions
            .record(&a)
            .unwrap()
            .outcome,
        Some(TurnOutcome::Completed)
    );
    f.until(|session| session.turn_running());
    assert!(
        f.session
            .snapshot()
            .unwrap()
            .executions
            .record(&b)
            .is_some()
    );
}

#[test]
fn slot_cancel_false_does_not_release_it_but_lifecycle_does() {
    let (mut f, _) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    lifecycle(&mut f, &b, "queued");
    f.session.cancel_claude_later(&b).unwrap();
    assert_eq!(
        facts(&mut f, &b),
        [
            ClaudeLaterState::Pending,
            ClaudeLaterState::Queued,
            ClaudeLaterState::Unknown
        ]
    );
    assert!(f.session.queue_claude_later(&composed_input()).is_err());
    lifecycle(&mut f, &b, "cancelled");
    assert_eq!(facts(&mut f, &b), [ClaudeLaterState::Cancelled]);
    hidden(&f, &b);
    assert!(f.session.queue_claude_later(&composed_input()).is_ok());
}

#[test]
fn slot_stop_with_missing_queued_receipt_during_handoff() {
    let (mut f, a) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    finish(&mut f, &a);
    f.session.cancel().unwrap();
    let requests = std::fs::read_to_string(f.root.join("requests.jsonl")).unwrap();
    let interrupt = requests
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|r| r["request"]["subtype"] == "interrupt")
        .expect("interrupt during handoff");
    assert_eq!(interrupt["request"]["cancel_queued"], true);
    lifecycle(&mut f, &b, "cancelled");
    hidden(&f, &b);
}

#[test]
fn slot_replay_later_is_not_steer() {
    let (mut f, a) = active();
    f.session.detached.replaying = true;
    let b = "9e17c86b-c292-44b7-9b05-c669755bc1fd";
    f.session.claude_detached_input(json!({"type":"user","uuid":b,
        "priority":"later","session_id":"parent","message":{"content":[{"type":"text","text":"next"}]}})).unwrap();
    lifecycle(&mut f, b, "queued");
    hidden(&f, b);
    finish(&mut f, &a);
    lifecycle(&mut f, b, "started");
    assert!(f.session.turn_running());
    assert!(f.session.snapshot().unwrap().executions.record(b).is_some());
}

#[test]
fn slot_cancel_true_releases_only_the_requested_uuid() {
    let (mut f, _) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    lifecycle(&mut f, &b, "queued");
    std::fs::write(f.root.join("cancel-true"), &b).unwrap();
    f.session
        .cancel_claude_later("9e17c86b-c292-44b7-9b05-c669755bc1fd")
        .unwrap();
    assert!(f.session.claude_later_pending());
    f.session.cancel_claude_later(&b).unwrap();
    assert_eq!(
        facts(&mut f, &b),
        [
            ClaudeLaterState::Pending,
            ClaudeLaterState::Queued,
            ClaudeLaterState::Cancelled
        ]
    );
    hidden(&f, &b);
    assert!(f.session.queue_claude_later(&composed_input()).is_ok());
}

#[test]
fn slot_stop_interrupts_a_racing_start() {
    let (mut f, a) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    f.session.cancel().unwrap();
    finish(&mut f, &a);
    lifecycle(&mut f, &b, "started");
    assert_eq!(f.session.snapshot().unwrap().run_state, RunState::Stopping);
    let requests = std::fs::read_to_string(f.root.join("requests.jsonl")).unwrap();
    assert_eq!(
        requests
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|r| r["request"]["subtype"] == "interrupt")
            .count(),
        2
    );
}

#[test]
fn slot_image_is_sent_once_and_preserved_at_start() {
    let (mut f, a) = active();
    let path = f.root.join("image.png");
    std::fs::write(&path, b"\x89PNG\r\n\x1a\n").unwrap();
    let mut input = composed_input();
    input
        .images
        .push(crate::TurnImage::read(&path, crate::ImageType::Png).unwrap());
    let b = f.session.queue_claude_later(&input).unwrap();
    f.session
        .rpc
        .claude_control(json!({"subtype":"get_settings"}))
        .unwrap();
    let requests = std::fs::read_to_string(f.root.join("requests.jsonl")).unwrap();
    let frames = requests
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|r| r["uuid"] == b)
        .collect::<Vec<_>>();
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0]["priority"], "later");
    assert_eq!(
        frames[0]["message"]["content"][0]["source"]["data"],
        "iVBORw0KGgo="
    );
    hidden(&f, &b);
    finish(&mut f, &a);
    lifecycle(&mut f, &b, "started");
    lifecycle(&mut f, &b, "started");
    f.session.cancel_claude_later(&b).unwrap();
    assert_eq!(
        facts(&mut f, &b),
        [ClaudeLaterState::Pending, ClaudeLaterState::Started]
    );
    let snapshot = f.session.snapshot().unwrap();
    let messages = snapshot
        .messages
        .iter()
        .filter(|m| m.id == b)
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    assert!(matches!(messages[0].blocks[0], MessageBlock::Image { .. }));
}

#[test]
fn slot_replay_after_previous_completion_waits_for_native_start() {
    let (mut f, a) = active();
    f.session.detached.replaying = true;
    finish(&mut f, &a);
    let b = "9e17c86b-c292-44b7-9b05-c669755bc1fd";
    f.session.claude_detached_input(json!({"type":"user","uuid":b,
        "priority":"later","session_id":"parent","message":{"content":[{"type":"text","text":"next"}]}})).unwrap();
    hidden(&f, b);
    assert!(f.session.claude_later_pending());
    assert_eq!(
        f.session.claude_later_state(b),
        Some(ClaudeLaterState::Unknown)
    );
    lifecycle(&mut f, b, "started");
    assert!(f.session.snapshot().unwrap().executions.record(b).is_some());
}

#[test]
fn slot_stop_unconfirmed_receipt_waits_then_terminates() {
    let (mut f, a) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    finish(&mut f, &a);
    f.session.cancel().unwrap();
    assert!(f.session.claude_later_pending());
    f.session.claude.cancel.deadline = Some(std::time::Instant::now());
    f.session.poll().unwrap();
    assert!(f.session.process_ended);
    assert!(!f.session.claude_later_pending());
    hidden(&f, &b);
    assert_eq!(
        facts(&mut f, &b),
        [ClaudeLaterState::Pending, ClaudeLaterState::Unknown]
    );
}

#[test]
fn slot_regression_not_written_releases_slot() {
    let (mut f, _) = active();
    let (writer, receipt) = crate::transport::WriteReceipt::test_pending(
        std::time::Instant::now() + std::time::Duration::from_secs(1),
    );
    let id = f
        .session
        .claude_test_track_later(&composed_input(), receipt);
    writer
        .send(crate::transport::WriteOutcome::NotWritten(
            std::io::Error::new(std::io::ErrorKind::TimedOut, "write expired in queue"),
        ))
        .unwrap();
    f.session.claude_poll_later_write();
    hidden(&f, &id);
    assert!(!f.session.claude_later_pending());
    assert_eq!(
        facts(&mut f, &id),
        [ClaudeLaterState::Pending, ClaudeLaterState::NotWritten]
    );
    assert!(f.session.queue_claude_later(&composed_input()).is_ok());
}

#[test]
fn slot_regression_completed_without_started_preserves_input() {
    let (mut f, a) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    lifecycle(&mut f, &b, "queued");
    finish(&mut f, &a);
    lifecycle(&mut f, &b, "completed");
    let snapshot = f.session.snapshot().unwrap();
    assert_eq!(snapshot.messages.iter().filter(|m| m.id == b).count(), 1);
    assert!(snapshot.executions.record(&b).is_some());
    assert!(!f.session.claude_later_pending());
    assert!(!f.session.turn_running());
}

#[test]
fn slot_regression_result_without_started_preserves_outcome() {
    let (mut f, a) = active();
    let b = f.session.queue_claude_later(&composed_input()).unwrap();
    finish(&mut f, &a);
    finish(&mut f, &b);
    let snapshot = f.session.snapshot().unwrap();
    assert_eq!(snapshot.messages.iter().filter(|m| m.id == b).count(), 1);
    assert_eq!(
        snapshot.executions.record(&b).unwrap().outcome,
        Some(TurnOutcome::Completed)
    );
    assert!(!f.session.turn_running());
}

#[test]
fn slot_regression_indeterminate_holds_until_connection_ends() {
    let (mut f, _) = active();
    let (writer, receipt) = crate::transport::WriteReceipt::test_pending(
        std::time::Instant::now() + std::time::Duration::from_secs(1),
    );
    let id = f
        .session
        .claude_test_track_later(&composed_input(), receipt);
    writer
        .send(crate::transport::WriteOutcome::Indeterminate(
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "partial write"),
        ))
        .unwrap();
    f.session.claude_poll_later_write();
    assert!(f.session.claude_later_pending());
    assert_eq!(
        facts(&mut f, &id),
        [ClaudeLaterState::Pending, ClaudeLaterState::Unknown]
    );
    assert_eq!(
        f.session.claude_later_state(&id),
        Some(ClaudeLaterState::Unknown)
    );
    f.session.claude_unconfirm_inputs();
    assert!(!f.session.claude_later_pending());
    assert_eq!(facts(&mut f, &id), [ClaudeLaterState::Unknown]);
}

#[test]
fn slot_write_observation_timeout_and_written_wait_for_receipt() {
    let (mut f, _) = active();
    let deadline = std::time::Instant::now();
    let (writer, receipt) = crate::transport::WriteReceipt::test_pending(deadline);
    let id = f
        .session
        .claude_test_track_later(&composed_input(), receipt);
    f.session.claude_poll_later_write();
    assert_eq!(facts(&mut f, &id), [ClaudeLaterState::Pending]);
    assert_eq!(
        f.session.claude_later_state(&id),
        Some(ClaudeLaterState::Pending)
    );
    writer
        .send(crate::transport::WriteOutcome::Written(
            crate::transport::WriteCompletion {
                started_at: deadline - std::time::Duration::from_millis(1),
                completed_at: std::time::Instant::now(),
                deadline,
            },
        ))
        .unwrap();
    f.session.claude_poll_later_write();
    assert!(facts(&mut f, &id).is_empty());
    assert_eq!(
        f.session.claude_later_state(&id),
        Some(ClaudeLaterState::Pending)
    );
    lifecycle(&mut f, &id, "queued");
    assert_eq!(facts(&mut f, &id), [ClaudeLaterState::Queued]);
}
