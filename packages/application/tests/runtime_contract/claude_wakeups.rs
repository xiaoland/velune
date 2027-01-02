use super::*;
use velune_agent_runtime::native::override_claude_idle_timeout_for_test;

const SHORT_IDLE: Duration = Duration::from_secs(2);

fn idle(peer: &mut Peer) {
    peer.native(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
}

fn ended(peer: &Peer, count: usize) {
    peer.snapshot_when("turns completed", |s| {
        s.run_state == RunState::Idle
            && s.transcript_turns.len() == count
            && s.transcript_turns.last().unwrap().outcome == Some(TurnOutcome::Completed)
    });
}

fn assert_resumed(first: &Value, next: &Value) {
    assert_ne!(next["pid"], first["pid"]);
    assert_eq!(next["session_id"], first["session_id"]);
    assert!(
        next["argv"]
            .as_array()
            .unwrap()
            .windows(2)
            .any(|args| args[0] == "--resume" && args[1] == first["session_id"])
    );
}

#[test]
fn claude_idle_reuse_then_expiry_resumes_same_session() {
    let mut peer = Peer::new(&CLAUDE);
    let first = peer.start_turn("first");
    peer.signal(Signal::Completed, &first);
    ended(&peer, 1);
    peer.claude_idle_retained();

    let second = peer.start_turn("second");
    assert_eq!(second["pid"], first["pid"]);
    assert_eq!(second["session_id"], first["session_id"]);
    let timeout = override_claude_idle_timeout_for_test(peer.root.path(), SHORT_IDLE);
    let started = Instant::now();
    peer.signal(Signal::Completed, &second);
    ended(&peer, 2);
    peer.claude_idle_retained();
    // No client command wakes the owner after this marker.
    peer.expect_eof();
    assert!(
        started.elapsed() >= SHORT_IDLE,
        "released before idle deadline"
    );
    drop(timeout);

    let third = peer.start_turn("after expiry");
    assert_resumed(&first, &third);
    peer.signal(Signal::Completed, &third);
    ended(&peer, 3);
    assert_eq!(
        history::texts(&peer.snapshot().unwrap()),
        ["first", "second", "after expiry"]
    );
    peer.done_retained();
    assert_eq!(peer.requests("user").len(), 3);
}

#[test]
fn claude_cancelled_and_failed_connections_release_and_resume() {
    for (signal, outcome) in [
        (Signal::Cancelled, TurnOutcome::Cancelled),
        (Signal::NonSuccess, TurnOutcome::Failed),
    ] {
        let mut peer = Peer::new(&CLAUDE);
        let first = peer.start_turn("interrupted");
        peer.signal(signal, &first);
        idle(&mut peer);
        peer.snapshot_when("non-success outcome", |s| {
            s.transcript_turns
                .last()
                .is_some_and(|t| t.outcome == Some(outcome))
        });
        peer.expect_eof();
        let next = peer.start_turn("continue");
        assert_resumed(&first, &next);
        peer.signal(Signal::Completed, &next);
        ended(&peer, 2);
        peer.done_retained();
        assert_eq!(peer.requests("user").len(), 2);
    }
}

fn callback(peer: &mut Peer, session: &Value, origin: Option<Value>) {
    peer.native(json!({"type":"system","subtype":"session_state_changed","state":"running"}));
    peer.snapshot_when("unsolicited native execution running", |s| {
        s.run_state == RunState::Running
    });
    peer.native(json!({"type":"assistant","uuid":"callback","session_id":session,
        "message":{"id":"callback","role":"assistant","model":"haiku","content":[{"type":"text","text":"native reminder"}]}}));
    peer.native(json!({"type":"result","subtype":"success","session_id":session,"origin":origin}));
    idle(peer);
    peer.snapshot_when("unsolicited native execution ended", |s| {
        s.run_state == RunState::Idle && s.messages.iter().any(|m| m.id == "callback")
    });
}

#[test]
fn claude_expired_idle_waits_for_background_and_notification() {
    let mut peer = Peer::new(&CLAUDE);
    let _timeout = override_claude_idle_timeout_for_test(peer.root.path(), SHORT_IDLE);
    let first = peer.start_turn("start task");
    peer.native(
        json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"task",
        "task_type":"local_bash","description":"shell","is_backgrounded":true}),
    );
    peer.signal(Signal::Completed, &first);
    ended(&peer, 1);
    peer.claude_idle_retained();
    thread::sleep(SHORT_IDLE + Duration::from_millis(200));
    peer.fence();
    assert!(
        peer.tasks(false)
            .tasks
            .iter()
            .any(|task| task.title == "shell"
                && task.status == velune_conversation::BackgroundTaskStatus::Running)
    );
    peer.native(
        json!({"type":"system","subtype":"task_notification","task_id":"shell",
        "run_id":"task","status":"killed"}),
    );
    peer.fence();
    assert!(!peer.snapshot().unwrap().follow_up.can_stop_sub_agents);
    // The deadline has passed, and the task has stopped. Its unanswered
    // notification alone must still protect the same live native connection.
    callback(
        &mut peer,
        &first["session_id"],
        Some(json!({"kind":"task-notification","runId":"task"})),
    );
    peer.expect_eof();
    assert_eq!(peer.requests("user").len(), 1);
    peer.done();
}

#[test]
fn claude_expired_idle_waits_for_registered_reminders() {
    let mut peer = Peer::registered_with(&CLAUDE, |config| {
        config["fixture"]["workInFlight"] = json!(true)
    });
    let _timeout = override_claude_idle_timeout_for_test(peer.root.path(), SHORT_IDLE);
    peer.root.write(
        "work-in-flight",
        r#"{"session_crons":1,"background_tasks":0}"#,
    );
    peer.create();
    let first = peer.start_turn("register reminder");
    peer.signal(Signal::Completed, &first);
    ended(&peer, 1);
    peer.claude_idle_retained();
    thread::sleep(SHORT_IDLE + Duration::from_millis(200));
    peer.fence();
    assert!(!peer.snapshot().unwrap().follow_up.can_stop_sub_agents);
    peer.root.write(
        "work-in-flight",
        r#"{"session_crons":0,"background_tasks":0}"#,
    );
    callback(&mut peer, &first["session_id"], None);
    peer.expect_eof();
    assert_eq!(peer.requests("user").len(), 1);
    peer.done();
}
