use super::*;

#[cfg(unix)]
#[test]
fn codex_missing_terminal_reads_the_identified_turn_once() {
    for (mode, expected) in [
        ("parent-no-terminal", Some(TurnOutcome::Completed)),
        ("parent-read-fails", None),
    ] {
        let mut fixture = CommandFixture::new(mode);
        fixture.start();
        fixture.enqueue(CodexCommand::Send(CommandFixture::input("once")));
        fixture.poll_until(|session| {
            let executions = &session.snapshot().unwrap().executions;
            executions.current.as_ref().is_some_and(|turn| {
                turn.ended
                    && executions
                        .records
                        .iter()
                        .any(|record| record.id == turn.execution_id && record.outcome == expected)
            })
        });
        let reads: Vec<_> = fixture
            .wire()
            .into_iter()
            .filter(|record| record["method"] == "thread/read")
            .map(|record| record["params"].clone())
            .collect();
        assert_eq!(reads, [json!({"threadId":"thread","includeTurns":true})]);
    }
}

#[cfg(unix)]
#[test]
fn codex_idle_followed_by_completed_keeps_projection_and_skips_read() {
    let mut fixture = CommandFixture::new("parent-normal");
    fixture.start();
    fixture.enqueue(CodexCommand::Send(CommandFixture::input("once")));
    fixture.poll_until(|session| {
        session
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|message| message.id == "test-user")
    });
    fixture
        .session
        .codex_handle_record(json!({
            "method":"thread/status/changed","params":{"threadId":"thread","status":{"type":"idle"}}
        }))
        .unwrap();
    let snapshot = fixture.session.snapshot().unwrap();
    assert_eq!(
        (&snapshot.run_state, snapshot.actions.input_access),
        (&RunState::Running, InputAccess::Editable)
    );

    fixture.session.codex_handle_record(json!({
        "method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"completed"}}
    })).unwrap();
    fixture.session.poll().unwrap();
    let snapshot = fixture.session.snapshot().unwrap();
    assert_eq!(
        (&snapshot.run_state, snapshot.actions.input_access),
        (&RunState::Idle, InputAccess::Editable)
    );
    assert!(
        !fixture
            .wire()
            .iter()
            .any(|record| record["method"] == "thread/read")
    );
}

#[cfg(unix)]
#[test]
fn codex_child_completed_releases_background_without_inactive() {
    let mut fixture = CommandFixture::new("children-hold");
    fixture.start();
    fixture.wait_for_child_turns();
    fixture
        .session
        .codex_handle_record(json!({
            "method":"turn/completed","params":{
                "threadId":"child-a","turn":{"id":"turn-child-a","status":"completed"}
            }
        }))
        .unwrap();
    let work = fixture.session.work().unwrap();
    assert_eq!(work.len(), 1);
    assert!(
        work[0]
            .conversation_id
            .as_deref()
            .unwrap()
            .ends_with(":child-b")
    );

    fixture
        .session
        .codex_handle_record(json!({
            "method":"thread/status/changed","params":{
                "threadId":"child-b","status":{"type":"idle"}
            }
        }))
        .unwrap();
    assert_eq!(
        fixture.session.work_status(),
        crate::work::WorkStatus::Settled
    );
    assert!(
        !fixture
            .wire()
            .iter()
            .any(|record| record["method"] == "thread/read")
    );
}

#[cfg(unix)]
#[test]
fn audit_codex_first_required_terminal_list_failure_keeps_lease() {
    let mut fixture = CommandFixture::new("background-terminals-first-list-fails");
    fixture.start();
    fixture.session.refresh_background_tasks(true);
    fixture.poll_until(|s| {
        s.background_tasks()
            .unwrap()
            .issue
            .as_deref()
            .is_some_and(|issue| issue.contains("清单"))
    });
    assert_eq!(
        fixture.session.work_status(),
        crate::work::WorkStatus::Settling
    );
    assert!(!fixture.session.background_tasks().unwrap().live);
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|r| r["method"] == "thread/backgroundTerminals/list")
            .count(),
        1
    );
    fixture.session.refresh_background_tasks(true);
    fixture.poll_until(|s| s.background_tasks().unwrap().tasks.len() == 2);
    assert_eq!(
        fixture.session.work_status(),
        crate::work::WorkStatus::Active
    );
}

#[cfg(unix)]
#[test]
fn audit_codex_stop_requires_an_executable_child_target() {
    let mut fixture = CommandFixture::new("child-without-turn");
    fixture.start();
    fixture.poll_until(|s| s.codex.activity.threads.contains_key("child"));
    let visible = fixture.session.can_stop_background();
    let compatible = fixture.session.stop_background();
    let typed = fixture.session.enqueue_codex_command(
        CodexCommand::StopBackground,
        std::time::Instant::now() + std::time::Duration::from_secs(2),
    );
    assert!(!visible && compatible.is_err() && typed.is_err());
    assert!(
        !fixture
            .wire()
            .iter()
            .any(|r| r["method"] == "turn/interrupt")
    );
}

#[cfg(unix)]
#[test]
fn codex_compat_stop_continues_after_one_child_rejects() {
    let mut fixture = CommandFixture::new("children-compat-partial");
    fixture.start();
    fixture.wait_for_child_turns();
    let children = fixture.session.stop_codex_background_compat().unwrap();
    assert_eq!(children.len(), 2);
    assert!(children.iter().any(|child| child.thread_id == "child-a"
        && matches!(child.delivery, CodexInterruptDelivery::Rejected { .. })));
    assert!(children.iter().any(|child| child.thread_id == "child-b"
        && matches!(child.delivery, CodexInterruptDelivery::Accepted)));
}

#[cfg(unix)]
#[test]
fn codex_spawn_ack_keeps_connection_when_parent_finishes_before_child_starts() {
    let mut fixture = CommandFixture::new("spawn-before-active");
    fixture.start();
    fixture.enqueue(CodexCommand::Send(CommandFixture::input("spawn")));
    fixture.poll_until(|s| !s.turn_running() && s.codex.activity.threads.contains_key("new-child"));
    assert_eq!(
        fixture.session.work_status(),
        crate::work::WorkStatus::Active
    );
    assert_eq!(fixture.session.codex.activity.threads.len(), 1);
    assert!(!fixture.session.can_stop_background());
    std::fs::write(fixture.root.join("start-child"), []).unwrap();
    fixture.poll_until(|s| s.can_stop_background());
    assert_eq!(
        fixture.session.work_status(),
        crate::work::WorkStatus::Active
    );
    std::fs::write(fixture.root.join("finish-child"), []).unwrap();
    fixture.poll_until(|s| s.work_status() == crate::work::WorkStatus::Settled);
    assert!(
        !fixture
            .wire()
            .iter()
            .any(|record| record["method"] == "thread/read")
    );
}

#[cfg(unix)]
#[test]
fn codex_background_terminals_use_live_inventory_and_exact_stop() {
    let mut fixture = CommandFixture::new("background-terminals");
    fixture.start();
    fixture.session.poll().unwrap();
    assert_eq!(
        fixture.session.work_status(),
        crate::work::WorkStatus::Settled
    );
    assert!(!fixture.session.background_tasks().unwrap().live);
    fixture.enqueue(CodexCommand::Send(CommandFixture::input("synthetic")));
    fixture.poll_until(|session| {
        !session.turn_running() && session.background_tasks().unwrap().tasks.len() == 1
    });
    assert!(
        !fixture
            .wire()
            .iter()
            .any(|r| r["method"] == "thread/backgroundTerminals/list")
    );
    std::fs::write(fixture.root.join("refresh-terminal"), "").unwrap();
    fixture.session.refresh_background_tasks(true);
    fixture.poll_until(|session| session.background_tasks().unwrap().tasks.len() == 2);
    let tasks = fixture.session.background_tasks().unwrap();
    assert!(
        tasks.live
            && tasks.tasks.iter().all(|task| {
                task.kind == "shell"
                    && task.can_stop
                    && !task.can_read_output
                    && task.conversation_id.is_none()
            })
    );
    assert_eq!(
        fixture.session.work_status(),
        crate::work::WorkStatus::Active
    );
    assert!(
        fixture
            .session
            .enqueue_codex_command(
                CodexCommand::StopBackground,
                std::time::Instant::now() + std::time::Duration::from_secs(1),
            )
            .is_err(),
        "the sub-agent batch must not acknowledge a terminal stop"
    );
    let a = tasks
        .tasks
        .iter()
        .find(|task| task.title == "shell-a updated")
        .unwrap()
        .id
        .clone();
    let b = tasks
        .tasks
        .iter()
        .find(|task| task.title == "shell-b updated")
        .unwrap()
        .id
        .clone();
    assert!(
        fixture
            .session
            .stop_background_task("foreign-task")
            .is_err()
    );
    fixture.session.stop_background_task(&a).unwrap();
    let status = |session: &NativeSession, id: &str| {
        session
            .background_tasks()
            .unwrap()
            .tasks
            .iter()
            .find(|task| task.id == id)
            .unwrap()
            .status
    };
    assert_eq!(status(&fixture.session, &a), BackgroundTaskStatus::Stopping);
    fixture.poll_until(|session| status(session, &a) == BackgroundTaskStatus::Unknown);
    assert_eq!(status(&fixture.session, &b), BackgroundTaskStatus::Running);
    std::fs::write(fixture.root.join("finish-terminal"), "").unwrap();
    fixture.poll_until(|session| status(session, &a) == BackgroundTaskStatus::Cancelled);
    let wire = std::fs::read_to_string(fixture.root.join("wire")).unwrap();
    let stops: Vec<Value> = wire
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|record: &Value| record["method"] == "thread/backgroundTerminals/terminate")
        .collect();
    assert_eq!(stops.len(), 1);
    assert_eq!(
        stops[0]["params"],
        json!({"threadId":"thread","processId":"11"})
    );
}
