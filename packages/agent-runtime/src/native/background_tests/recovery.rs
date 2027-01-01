use super::*;
use std::time::{Duration, Instant};

fn requests(f: &Fixture) -> Vec<Value> {
    std::fs::read_to_string(f.root.join("requests.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn wait_for_request(f: &mut Fixture, found: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        // No session poll here: the stub's own empty receipt would race the recorded one.
        if let Some(request) = requests(f).into_iter().find(|r| found(r)) {
            return request;
        }
        assert!(
            Instant::now() < deadline,
            "Claude did not receive the frame"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn queued_prompt(f: &mut Fixture, capable: bool) -> String {
    f.session.settle(RunState::Idle);
    let id = f.session.send_claude_composed(&composed_input()).unwrap();
    // Shapes recorded from Claude 2.1.292 (oar claude-cancel-queued-before-start).
    let capabilities = if capable {
        json!(["interrupt_receipt_v1", "interrupt_cancel_queued_v1"])
    } else {
        json!(["interrupt_receipt_v1"])
    };
    f.event(
        json!({"type":"system","subtype":"init","session_id":"parent","capabilities":capabilities}),
    );
    f.event(json!({"type":"command_lifecycle","state":"queued","command_uuid":id,"session_id":"parent"}));
    assert!(f.session.take_claude_composed_acceptance().is_some());
    id
}

#[test]
fn claude_cancel_withdraws_queued_input_and_hands_it_back_when_declared() {
    let mut f = Fixture::with_version("2.1.327");
    let id = queued_prompt(&mut f, true);
    f.session.cancel().unwrap();
    let interrupt = wait_for_request(&mut f, |r| r["request"]["subtype"] == "interrupt");
    assert_eq!(interrupt["request"]["cancel_queued"], true);
    f.event(
        json!({"type":"control_response","response":{"subtype":"success",
        "request_id":interrupt["request_id"],"response":{"still_queued":[],"cancelled":[id]}}}),
    );
    f.event(json!({"type":"command_lifecycle","state":"cancelled","command_uuid":id,"session_id":"parent"}));
    assert_eq!(
        f.session.take_claude_returned_inputs(),
        vec![ClaudeReturnedInput {
            message_id: id,
            text: "composed prompt".into(),
            unconfirmed: false,
        }]
    );
    assert!(f.session.take_claude_returned_inputs().is_empty());
}

#[test]
fn claude_cancel_without_capability_says_the_queued_input_will_still_run() {
    let mut f = Fixture::with_version("2.1.327");
    let id = queued_prompt(&mut f, false);
    f.session.cancel().unwrap();
    let interrupt = wait_for_request(&mut f, |r| r["request"]["subtype"] == "interrupt");
    assert!(interrupt["request"].get("cancel_queued").is_none());
    f.session
        .claude_interrupt_receipt(&json!({"still_queued":[id]}));
    assert!(f.session.take_claude_returned_inputs().is_empty());
    let notices = format!("{:?}", f.session.snapshot().unwrap().messages);
    assert!(notices.contains("继续执行"), "{notices}");
}

#[test]
fn claude_started_input_is_not_handed_back_by_a_later_cancel() {
    let mut f = Fixture::with_version("2.1.327");
    let id = queued_prompt(&mut f, true);
    f.event(json!({"type":"command_lifecycle","state":"started","command_uuid":id,"session_id":"parent"}));
    f.event(json!({"type":"command_lifecycle","state":"cancelled","command_uuid":id,"session_id":"parent"}));
    assert!(f.session.take_claude_returned_inputs().is_empty());
}

#[test]
fn claude_steer_carries_a_uuid_and_an_echo_after_the_result_starts_a_new_turn() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.settle(RunState::Idle);
    f.session.send(&composed_input()).unwrap();
    f.session.steer(&composed_input()).unwrap();
    let steer = wait_for_request(&mut f, |r| {
        r["type"] == "user" && r.get("priority").is_none()
    });
    let id = steer["uuid"].as_str().unwrap().to_owned();
    assert!(
        f.session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.id == id)
    );
    f.event(json!({"type":"result","subtype":"success","is_error":false,"result":""}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    assert!(!f.session.turn_running());
    // An echo of some other uuid is not ours.
    f.event(json!({"type":"user","isReplay":true,"uuid":"someone-else","message":{"role":"user","content":"x"}}));
    assert!(!f.session.turn_running());
    f.event(json!({"type":"user","isReplay":true,"uuid":id,"message":{"role":"user","content":[{"type":"text","text":"composed prompt"}]}}));
    assert!(f.session.turn_running());
    assert_eq!(
        f.session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.id == id)
            .count(),
        1
    );
}

#[test]
fn claude_silent_idle_after_result_is_read_back_instead_of_failing() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.running();
    f.session.claude.result = Some((
        TurnOutcome::Completed,
        Instant::now() - Duration::from_secs(601),
    ));
    f.until(|session| !session.turn_running());
    assert!(!f.session.failed);
    let notices = format!("{:?}", f.session.snapshot().unwrap().messages);
    assert!(notices.contains("仍有响应"), "{notices}");
}

#[test]
fn claude_unanswered_read_back_fails_with_a_state_specific_reason() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.running();
    f.session.claude.result = Some((
        TurnOutcome::Completed,
        Instant::now() - Duration::from_secs(601),
    ));
    f.session.claude.cancel.probe = Some((
        "never-answered".into(),
        Instant::now() - Duration::from_secs(1),
    ));
    f.session.poll().unwrap();
    assert!(f.session.failed);
    let notices = format!("{:?}", f.session.snapshot().unwrap().messages);
    assert!(notices.contains("无应答"), "{notices}");
}

fn delivery_of(f: &Fixture, id: &str) -> MessageDelivery {
    f.session
        .snapshot()
        .unwrap()
        .messages
        .iter()
        .find(|message| message.id == id)
        .unwrap()
        .delivery
}

#[test]
fn claude_steer_is_written_until_echoed_then_confirmed() {
    let mut f = Fixture::with_version("2.1.327");
    f.session.settle(RunState::Idle);
    f.session.send(&composed_input()).unwrap();
    f.session.steer(&composed_input()).unwrap();
    let steer = wait_for_request(&mut f, |r| {
        r["type"] == "user" && r.get("priority").is_none()
    });
    let id = steer["uuid"].as_str().unwrap().to_owned();
    assert_eq!(delivery_of(&f, &id), MessageDelivery::Written);
    f.event(
        json!({"type":"user","isReplay":true,"uuid":id,"message":{"role":"user","content":"x"}}),
    );
    assert_eq!(delivery_of(&f, &id), MessageDelivery::Confirmed);
}

#[test]
fn claude_connection_loss_marks_written_inputs_unconfirmed_and_hands_them_back() {
    let mut f = Fixture::with_version("2.1.327");
    let prompt = queued_prompt(&mut f, true);
    f.session.steer(&composed_input()).unwrap();
    f.session.fail_connection("synthetic connection loss");
    assert_eq!(delivery_of(&f, &prompt), MessageDelivery::Unconfirmed);
    let returned = f.session.take_claude_returned_inputs();
    assert_eq!(returned.len(), 2, "{returned:?}");
    assert!(returned.iter().all(|input| input.unconfirmed));
    assert!(returned.iter().any(|input| input.message_id == prompt));
}

fn written_steer(f: &mut Fixture) -> (String, String) {
    f.session.settle(RunState::Idle);
    f.session.send(&composed_input()).unwrap();
    f.session.steer(&composed_input()).unwrap();
    let s = f.session.snapshot().unwrap();
    (s.messages[0].id.clone(), s.messages[1].id.clone())
}

#[test]
fn claude_late_steer_failure_does_not_change_the_first_result_or_disappear_after_start() {
    for version in ["2.1.286", "2.1.327"] {
        let mut f = Fixture::with_version(version);
        let (a, b) = written_steer(&mut f);
        f.event(json!({"type":"result","subtype":"success","user_message_uuids":[a]}));
        f.event(json!({"type":"command_lifecycle","state":"completed","command_uuid":a}));
        assert!(
            f.session
                .snapshot()
                .unwrap()
                .executions
                .record(&b)
                .is_none()
        );
        f.event(json!({"type":"command_lifecycle","state":"started","command_uuid":b}));
        f.event(
            json!({"type":"user","isReplay":true,"uuid":b,"message":{"role":"user","content":"x"}}),
        );
        assert!(f.session.turn_running());
        let s = f.session.snapshot().unwrap();
        assert_eq!(s.executions.records.len(), 2);
        assert_eq!(
            s.executions.record(&a).unwrap().outcome,
            Some(TurnOutcome::Completed)
        );
        assert_eq!(s.executions.record(&b).unwrap().outcome, None);
        f.event(json!({"type":"result","subtype":"error_during_execution","is_error":true,"user_message_uuids":[b]}));
        f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        let s = f.session.snapshot().unwrap();
        assert_eq!(
            s.executions.record(&a).unwrap().outcome,
            Some(TurnOutcome::Completed)
        );
        assert_eq!(
            s.executions.record(&b).unwrap().outcome,
            Some(TurnOutcome::Failed)
        );
        assert!(s.follow_up.can_resume);
        assert!(f.session.take_claude_returned_inputs().is_empty());
    }
}

#[test]
fn claude_result_can_confirm_both_inputs_with_or_without_an_early_echo() {
    for echo in [true, false] {
        let mut f = Fixture::with_version("2.1.327");
        let (a, b) = written_steer(&mut f);
        if echo {
            f.event(json!({"type":"user","isReplay":true,"uuid":b,"message":{"role":"user","content":"x"}}));
            f.event(json!({"type":"command_lifecycle","state":"started","command_uuid":b}));
        }
        f.event(json!({"type":"result","subtype":"success","user_message_uuids":[a,b]}));
        f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        f.event(json!({"type":"command_lifecycle","state":"started","command_uuid":b}));
        assert!(!f.session.turn_running());
        assert_eq!(delivery_of(&f, &b), MessageDelivery::Confirmed);
        let s = f.session.snapshot().unwrap();
        let record = s.executions.record(&a).unwrap();
        assert_eq!(record.message_ids, [a, b]);
        assert_eq!(record.outcome, Some(TurnOutcome::Completed));
        assert!(record.has_native_membership());
    }
}

#[test]
fn only_a_correlated_second_result_can_reopen_a_steer_without_a_start() {
    for early_echo in [true, false] {
        for idle in [true, false] {
            let mut f = Fixture::with_version("2.1.327");
            let (a, b) = written_steer(&mut f);
            if early_echo {
                f.event(json!({"type":"user","isReplay":true,"uuid":b}));
            }
            f.event(json!({"type":"result","subtype":"success","user_message_uuids":[a]}));
            if idle {
                f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
            }
            f.event(json!({"type":"result","subtype":"success","user_message_uuid":"stray"}));
            f.event(json!({"type":"stream_event","user_message_uuid":b,
                "origin":{"kind":"task-notification","runId":"background"},
                "event":{"type":"message_start","message":{"id":"notification"}}}));
            f.event(
                json!({"type":"result","subtype":"success","user_message_uuids":[b],
                "origin":{"kind":"task-notification","runId":"background"}}),
            );
            assert!(
                f.session
                    .snapshot()
                    .unwrap()
                    .executions
                    .record(&b)
                    .is_none()
            );
            f.event(
                json!({"type":"result","subtype":"error_during_execution","is_error":true,
                "user_message_uuid":b}),
            );
            f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
            f.event(json!({"type":"user","uuid":b,"isReplay":true}));
            assert!(!f.session.turn_running());
            let snapshot = f.session.snapshot().unwrap();
            assert_eq!(snapshot.executions.records.len(), 2);
            assert_eq!(
                snapshot.executions.record(&a).unwrap().outcome,
                Some(TurnOutcome::Completed)
            );
            assert_eq!(
                snapshot.executions.record(&b).unwrap().outcome,
                Some(TurnOutcome::Failed)
            );
            assert_eq!(delivery_of(&f, &b), MessageDelivery::Confirmed);
        }
    }
}

#[test]
fn a_combined_result_preserves_the_steer_before_its_answer() {
    let mut f = Fixture::with_version("2.1.327");
    let (a, b) = written_steer(&mut f);
    f.event(json!({"type":"assistant","message":{"id":"answer",
        "content":[{"type":"text","text":"I used both inputs"}],"stop_reason":"end_turn"}}));
    f.event(json!({"type":"result","subtype":"success","user_message_uuids":[a,b]}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    let snapshot = f.session.snapshot().unwrap();
    assert_eq!(
        snapshot
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        [a.as_str(), b.as_str(), "answer"]
    );
    assert_eq!(
        snapshot.executions.record(&a).unwrap().message_ids,
        [a.as_str(), b.as_str(), "answer"]
    );
    assert_eq!(
        snapshot
            .execution_ends()
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [b.as_str()]
    );
}

#[test]
fn reply_stamp_reopens_the_consuming_command_before_projecting_its_output() {
    for partial in [false, true] {
        let mut f = Fixture::with_version("2.1.327");
        let (a, b) = written_steer(&mut f);
        f.event(json!({"type":"result","subtype":"success","user_message_uuids":[a]}));
        let mut answer = json!({"type":"assistant","message":{"id":"answer",
            "content":[{"type":"text","text":"second reply"}],"stop_reason":"end_turn"}});
        if partial {
            f.event(
                json!({"type":"stream_event","user_message_uuid":b,"user_message_uuids":[b],
                "event":{"type":"message_start","message":{"id":"answer"}}}),
            );
            f.event(
                json!({"type":"stream_event","event":{"type":"content_block_delta",
                "delta":{"type":"text_delta","text":"second"}}}),
            );
        } else {
            answer["user_message_uuid"] = json!(b);
        }
        f.event(answer);
        let snapshot = f.session.snapshot().unwrap();
        assert_eq!(
            snapshot.executions.record(&a).unwrap().outcome,
            Some(TurnOutcome::Completed)
        );
        assert_eq!(
            snapshot.executions.record(&b).unwrap().message_ids,
            [b.as_str(), "answer"]
        );
        assert_eq!(delivery_of(&f, &b), MessageDelivery::Confirmed);
        f.event(json!({"type":"result","subtype":"success","user_message_uuid":b}));
        f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        let snapshot = f.session.snapshot().unwrap();
        assert_eq!(snapshot.execution_ends().len(), 2);
    }
}

#[test]
fn capped_result_keeps_started_inputs_without_claiming_unacknowledged_writes() {
    for started in [true, false] {
        let mut f = Fixture::with_version("2.1.327");
        let (a, b) = written_steer(&mut f);
        if started {
            f.event(json!({"type":"user","isReplay":true,"uuid":b}));
        }
        let ids = std::iter::once(a.clone())
            .chain((1..64).map(|i| format!("other-{i}")))
            .collect::<Vec<_>>();
        f.event(
            json!({"type":"result","subtype":"success","user_message_uuid":a,
            "user_message_uuids":ids}),
        );
        f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
        let snapshot = f.session.snapshot().unwrap();
        assert_eq!(
            snapshot
                .executions
                .record(&a)
                .unwrap()
                .message_ids
                .contains(&b),
            started
        );
        assert_eq!(snapshot.executions.record(&b).is_some(), started);
    }
}

#[test]
fn a_malformed_result_cannot_confirm_or_close_a_queued_command() {
    let mut f = Fixture::with_version("2.1.327");
    let a = queued_prompt(&mut f, true);
    for invalid in [json!([a, null]), json!(["foreign"]), json!(42)] {
        f.event(
            json!({"type":"result","subtype":"success","user_message_uuid":a,
            "user_message_uuids":invalid}),
        );
        assert_eq!(delivery_of(&f, &a), MessageDelivery::Written);
        assert!(f.session.turn_running());
        assert!(
            f.session
                .snapshot()
                .unwrap()
                .executions
                .record(&a)
                .unwrap()
                .outcome
                .is_none()
        );
    }
    f.event(json!({"type":"result","subtype":"success","user_message_uuid":a}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    assert_eq!(delivery_of(&f, &a), MessageDelivery::Confirmed);
    assert!(!f.session.turn_running());
}
