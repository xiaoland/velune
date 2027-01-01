use super::*;

#[test]
fn scheduled_intents_survive_a_busy_target_without_blocking_another() {
    let fixture = Fixture::new();
    let schedules = |operation| {
        let Response::ManageScheduledTasks(state) =
            fixture.execute(Command::ManageScheduledTasks { operation })
        else {
            panic!("expected scheduled task state")
        };
        state
    };
    let run_now = |conversation_id: &str, prompt: &str| {
        let state = schedules(ScheduledTasksOperation::Save {
            task: ScheduledTask {
                id: String::new(),
                revision: 0,
                name: prompt.into(),
                prompt: prompt.into(),
                rrule: "FREQ=DAILY".into(),
                time_zone: "Asia/Shanghai".into(),
                status: ScheduledTaskStatus::Paused,
                target: ScheduledTarget::ExistingConversation {
                    runtime_id: "synthetic".into(),
                    conversation_id: conversation_id.into(),
                },
                model: None,
                effort: None,
                permission_mode: None,
                notify_only_failures: false,
                next_run_at_unix_ms: None,
                source: None,
                issue: None,
            },
        });
        let task = state
            .tasks
            .into_iter()
            .find(|task| task.name == prompt)
            .unwrap();
        schedules(ScheduledTasksOperation::RunNow {
            id: task.id.clone(),
            revision: task.revision,
        });
        task
    };
    let check_run = |state: &ScheduledTasksState, id: &str, phase| {
        state
            .runs
            .iter()
            .any(|run| run.task_id == id && run.phase == phase)
    };

    fixture.snapshot_when(|snapshot| snapshot.actions.can_send);
    fixture.execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        conversation_id: CONVERSATION.into(),
        selection: None,
        turn: ComposedTurn {
            ignore_daily_limit: false,
            text: "hold echo for queue".into(),
            effort: None,
            permission_mode: None,
            attachments: vec![],
        },
    });
    fixture.snapshot_when(|snapshot| snapshot.run_state == RunState::Running);
    let blocked = run_now(CONVERSATION, "scheduled in busy conversation");
    assert!(
        wait_until(Duration::from_secs(5), || {
            schedules(ScheduledTasksOperation::List)
                .runs
                .iter()
                .any(|run| {
                    run.task_id == blocked.id
                        && run.phase == ScheduledRunPhase::Waiting
                        && run.detail.is_some()
                })
        }),
        "scheduler never observed the busy target"
    );

    let repeated = schedules(ScheduledTasksOperation::RunNow {
        id: blocked.id.clone(),
        revision: blocked.revision,
    });
    assert_eq!(
        repeated
            .runs
            .iter()
            .filter(|run| run.task_id == blocked.id && run.phase == ScheduledRunPhase::Waiting)
            .count(),
        2
    );

    let ready = run_now("synthetic:cdef", "scheduled in idle conversation");
    assert!(
        wait_until(Duration::from_secs(5), || {
            let state = schedules(ScheduledTasksOperation::List);
            check_run(&state, &ready.id, ScheduledRunPhase::Completed)
        }),
        "independent run did not complete: {:?}",
        schedules(ScheduledTasksOperation::List).runs
    );
    let state = schedules(ScheduledTasksOperation::List);
    assert!(check_run(&state, &blocked.id, ScheduledRunPhase::Waiting));
    fs::write(fixture.root.join("release-first-turn"), []).unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || {
            schedules(ScheduledTasksOperation::List)
                .runs
                .iter()
                .filter(|run| {
                    run.task_id == blocked.id && run.phase == ScheduledRunPhase::Completed
                })
                .count()
                == 2
        }),
        "both retained runs should complete: {:?}",
        schedules(ScheduledTasksOperation::List).runs
    );
    let wire = fixture.root.read("turns.jsonl");
    let requests = wire
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[1]["params"]["threadId"], "cdef");
    for request in &requests[2..] {
        assert_eq!(request["params"]["threadId"], "abcd");
        assert_eq!(
            request["params"]["input"][0]["text"],
            "scheduled in busy conversation"
        );
    }
    assert_eq!(
        requests[1]["params"]["input"][0]["text"],
        "scheduled in idle conversation"
    );
}
