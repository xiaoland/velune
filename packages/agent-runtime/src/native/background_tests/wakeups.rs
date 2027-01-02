use super::*;

fn idle(f: &mut Fixture) {
    f.session.claude.bound_session_id = f.session.native_id.clone();
    f.session.settle(RunState::Idle);
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
}

fn callback(f: &mut Fixture) {
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"running"}));
    assert!(
        f.session.turn_running(),
        "native wakeup must be visible before text arrives"
    );
    f.event(json!({"type":"assistant","uuid":"callback","message":{"id":"callback","role":"assistant","model":"haiku","content":[{"type":"text","text":"woken"}]}}));
    f.event(json!({"type":"result","subtype":"success"}));
    f.event(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    assert!(!f.session.turn_running());
    assert!(
        f.session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.id == "callback")
    );
}

#[test]
fn wakeups_terminal_notification_preserves_process() {
    for status in ["killed", "completed", "failed"] {
        let mut f = Fixture::with_version("2.1.358");
        idle(&mut f);
        f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"task","task_type":"local_bash","is_backgrounded":true}));
        f.event(json!({"type":"system","subtype":"task_notification","task_id":"shell","run_id":"task","status":status}));
        assert!(f.session.claude.task_notifications.pending(), "{status}");
        f.session.poll().unwrap();
        assert!(!f.session.process_ended, "{status}");
        callback(&mut f);
    }
}

#[test]
fn wakeups_unsolicited_turn_without_inventory() {
    let mut f = Fixture::with_version("2.1.358");
    idle(&mut f);
    f.session.poll().unwrap();
    assert!(
        !f.session.process_ended,
        "unreported native work may wake the session"
    );
    callback(&mut f);
}

#[test]
fn wakeups_idle_limit_does_not_reclaim_unanswered_or_registered_work() {
    let mut f = Fixture::with_version("2.1.358");
    idle(&mut f);
    f.session.claude.idle_since =
        Some(std::time::Instant::now() - claude::wakeups::idle_duration());
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"task","task_type":"local_bash","is_backgrounded":true}));
    f.session.end_spent_process();
    assert!(!f.session.process_ended);
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"shell","run_id":"task","status":"killed"}));
    f.session.end_spent_process();
    assert!(!f.session.process_ended);
    f.event(json!({"type":"result","subtype":"success","origin":{"kind":"task-notification","runId":"task"}}));
    f.session.claude_observe_work_in_flight(
        &json!({"work_in_flight":{"session_crons":1,"background_tasks":0}}),
    );
    f.session.end_spent_process();
    assert!(!f.session.process_ended);
    f.session.claude_observe_work_in_flight(
        &json!({"work_in_flight":{"session_crons":0,"background_tasks":0}}),
    );
    f.session.end_spent_process();
    assert!(f.session.process_ended);
}

#[test]
fn wakeups_background_timeout_is_default_only() {
    let mut cmd = velune_process::command("claude");
    cmd.env("BASH_DEFAULT_BACKGROUND_TIMEOUT_MS", "12345678");
    claude::wakeups::configure_background_timeout(&mut cmd);
    assert_eq!(
        cmd.get_envs()
            .find(|(k, _)| *k == "BASH_DEFAULT_BACKGROUND_TIMEOUT_MS")
            .unwrap()
            .1
            .unwrap(),
        "12345678"
    );
    let mut cmd = velune_process::command("claude");
    claude::wakeups::configure_background_timeout(&mut cmd);
    if std::env::var_os("BASH_DEFAULT_BACKGROUND_TIMEOUT_MS").is_none() {
        assert_eq!(
            cmd.get_envs()
                .find(|(k, _)| *k == "BASH_DEFAULT_BACKGROUND_TIMEOUT_MS")
                .unwrap()
                .1
                .unwrap(),
            "7200000"
        );
    }
}

#[test]
fn wakeups_external_transcript_releases_owned_process() {
    let mut f = Fixture::with_version("2.1.358");
    idle(&mut f);
    f.session
        .claude_observe_owner(&json!({"pid": std::process::id()}));
    f.session
        .claude_observe_transcript(&json!({"type":"assistant","uuid":"owned"}));
    let directory = crate::import::claude_project_directory(
        &f.session.config.execution,
        &f.session.config.agent_dir,
        f.root.path(),
    );
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("parent.jsonl"),
        concat!(
            "{\"type\":\"assistant\",\"uuid\":\"owned\"}\n",
            "{\"type\":\"user\",\"uuid\":\"external-input\"}\n",
            "{\"type\":\"assistant\",\"uuid\":\"external-reply\"}\n",
        ),
    )
    .unwrap();
    assert!(f.session.claude_check_owner(true).is_err());
    assert!(f.session.claude_yielded_to_external());
    assert!(f.session.process_ended);
}

#[test]
fn wakeups_interrupted_notification_leaves_notice() {
    let mut f = Fixture::with_version("2.1.358");
    idle(&mut f);
    f.event(json!({"type":"system","subtype":"task_started","task_id":"shell","run_id":"task","task_type":"local_bash","is_backgrounded":true}));
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"shell","run_id":"task","status":"killed"}));
    f.session.claude_pending_wakeup_notice("connection lost");
    assert!(
        f.session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|message| message.blocks.iter().any(|block| matches!(block,
            MessageBlock::Notice { text } if text.contains("回应尚未完成"))))
    );
}
