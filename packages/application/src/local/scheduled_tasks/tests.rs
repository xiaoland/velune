use super::*;
use crate::TurnOutcome;
use velune_test_support::TempRoot;

fn paused_schedule(core: &mut CoreRuntime) -> ScheduledTask {
    let task = ScheduledTask {
        id: String::new(),
        revision: 0,
        name: "Synthetic previously scheduled work".into(),
        prompt: "This fixture does not send input".into(),
        rrule: "FREQ=DAILY".into(),
        time_zone: "Asia/Shanghai".into(),
        status: Status::Paused,
        target: Target::ExistingConversation {
            runtime_id: "synthetic".into(),
            conversation_id: "synthetic:closed".into(),
        },
        model: None,
        effort: None,
        permission_mode: None,
        notify_only_failures: true,
        next_run_at_unix_ms: None,
        source: None,
        issue: None,
    };
    core.scheduled_tasks.save(task).unwrap();
    core.scheduled_tasks.tasks().unwrap().remove(0)
}

fn running_schedule(core: &mut CoreRuntime, task: &ScheduledTask, due: i64) -> ScheduledRun {
    core.scheduled_tasks.claim(task, due, None).unwrap();
    let mut run = core
        .scheduled_tasks
        .runs()
        .unwrap()
        .into_iter()
        .find(|run| run.due_at_unix_ms == due)
        .unwrap();
    run.phase = Phase::Running;
    run.conversation_id = Some("synthetic:closed".into());
    core.scheduled_tasks.put_run(&run).unwrap();
    run
}

#[test]
fn cohub_cannot_create_a_scheduled_worktree_on_the_bridge_host() {
    let root = TempRoot::new("cohub-worktree");
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.dir("app"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut application.runtime;
    core.upsert_legacy_harness(
            serde_json::from_value(json!({
                "id":"cloud", "name":"Cloud", "typeId":"cohub-10", "enabled":true,
                "gatewayId":"default", "settings":{
                    "binary":"/usr/bin/false", "nodeBinary":"/usr/bin/false", "agentDir":root.dir("cohub")
                }
            }))
            .unwrap(),
        )
        .unwrap();
    let cwd = root.dir("repo");
    let result = velune_process::command("git")
        .arg("init")
        .arg(&cwd)
        .output()
        .unwrap();
    assert!(result.status.success());
    let mut task = paused_schedule(core);
    task.target = Target::NewConversation {
        runtime_id: "cloud".into(),
        working_directories: vec![cwd.display().to_string()],
        worktree: true,
    };
    assert!(matches!(
        core.validate_scheduled_target(&task),
        Err(RuntimeError::Unsupported(..))
    ));
    let mut run = running_schedule(core, &task, now());
    run.cwd = Some(cwd.display().to_string());
    assert!(matches!(
        core.schedule_worktree("cloud", &run),
        Err(RuntimeError::Unsupported(..))
    ));
    assert!(!root.join("app/scheduled-worktrees").exists());
}

#[test]
fn known_scheduled_result_survives_a_failed_sqlite_write_without_rebinding_to_the_session() {
    let temp = TempRoot::new("scheduled-result-retry");
    let home = temp.dir("home");
    let mut application = crate::Application::open(crate::Options {
        home_directory: home.clone(),
        resources_directory: temp.dir("resources"),
    })
    .unwrap();
    let core = &mut application.runtime;
    let task = paused_schedule(core);
    let run = running_schedule(core, &task, now());

    let fault = rusqlite::Connection::open(home.join("scheduled-tasks.sqlite3")).unwrap();
    fault
        .execute_batch(
            "
            CREATE TRIGGER reject_completed BEFORE UPDATE ON runs
            WHEN NEW.phase = 'Completed'
            BEGIN SELECT RAISE(FAIL, 'synthetic write failure'); END;
        ",
        )
        .unwrap();
    core.session.scheduled_run = Some((run.id.clone(), task.notify_only_failures));
    assert!(core.settle_scheduled_turn(TurnOutcome::Completed));
    assert!(core.session.scheduled_run.is_none());
    assert!(
        !core.settle_scheduled_turn(TurnOutcome::Failed),
        "manual turn is not scheduled"
    );

    core.scheduled_tasks
        .put_dispatch_result(&run.id, DispatchReceipt::Unconfirmed("late result".into()))
        .unwrap();
    core.sweep_scheduled_tasks().unwrap();
    let during = core.scheduled_tasks.run(&run.id).unwrap().unwrap();
    assert_eq!(during.phase, Phase::Running);
    assert_eq!(during.turn_outcome, None);

    fault
        .execute_batch("DROP TRIGGER reject_completed")
        .unwrap();
    core.sweep_scheduled_tasks().unwrap();
    let after = core.scheduled_tasks.run(&run.id).unwrap().unwrap();
    assert_eq!(after.phase, Phase::Completed);
    assert_eq!(after.turn_outcome, Some(TurnOutcome::Completed));
    assert_eq!(core.scheduled_tasks.runs().unwrap().len(), 1);
    drop(fault);
    drop(application);

    let reopened = crate::scheduled_tasks::Store::open(&home).unwrap();
    let restored = reopened.run(&run.id).unwrap().unwrap();
    assert_eq!(restored.phase, Phase::Completed);
    assert_eq!(restored.turn_outcome, Some(TurnOutcome::Completed));
}

#[test]
fn known_running_results_settle_after_session_closure_or_restart() {
    let temp = TempRoot::new("scheduled-result-orphan");
    let home = temp.dir("home");
    let mut application = crate::Application::open(crate::Options {
        home_directory: home.clone(),
        resources_directory: temp.dir("resources"),
    })
    .unwrap();
    let core = &mut application.runtime;
    let task = paused_schedule(core);
    let expected = [
        (Some(TurnOutcome::Completed), Phase::Completed),
        (Some(TurnOutcome::Failed), Phase::Failed),
        (Some(TurnOutcome::Cancelled), Phase::Failed),
        (None, Phase::OutcomeUnknown),
    ];
    let mut after_restart = Vec::new();
    let mut after_sweep = Vec::new();
    for (index, (outcome, phase)) in expected.iter().cloned().enumerate() {
        let due = i64::try_from(index).unwrap() * 2;
        let run = running_schedule(core, &task, due);
        if let Some(outcome) = outcome {
            core.scheduled_tasks
                .note_turn_result(run.id.clone(), outcome, true);
        }
        let stored = core.scheduled_tasks.run(&run.id).unwrap().unwrap();
        assert_eq!(stored.phase, Phase::Running);
        assert_eq!(stored.turn_outcome, outcome);
        after_sweep.push((run.id, phase, outcome));
    }
    core.sweep_scheduled_tasks().unwrap();
    for (id, phase, outcome) in &after_sweep {
        let stored = core.scheduled_tasks.run(id).unwrap().unwrap();
        assert_eq!((&stored.phase, stored.turn_outcome), (phase, *outcome));
    }
    for (index, (outcome, phase)) in expected.iter().cloned().enumerate() {
        let due = i64::try_from(index).unwrap() * 2 + 1;
        let run = running_schedule(core, &task, due);
        if let Some(outcome) = outcome {
            core.scheduled_tasks
                .note_turn_result(run.id.clone(), outcome, true);
        }
        after_restart.push((run.id, phase, outcome));
    }
    drop(application);

    let reopened = crate::scheduled_tasks::Store::open(&home).unwrap();
    for (id, phase, outcome) in after_restart {
        let stored = reopened.run(&id).unwrap().unwrap();
        assert_eq!((stored.phase, stored.turn_outcome), (phase, outcome));
    }
    assert_eq!(reopened.runs().unwrap().len(), 8);
}

#[test]
fn scheduled_dispatch_retries_its_receipt_and_preserves_an_accepted_turn() {
    for terminal_before_retry in [false, true] {
        let temp = TempRoot::new("scheduled-dispatch-retry");
        let home = temp.dir("home");
        let mut application = crate::Application::open(crate::Options {
            home_directory: home.clone(),
            resources_directory: temp.dir("resources"),
        })
        .unwrap();
        let core = &mut application.runtime;
        let task = paused_schedule(core);
        let mut run = running_schedule(core, &task, now());
        run.phase = Phase::Dispatching;
        core.scheduled_tasks.put_run(&run).unwrap();
        let fault = rusqlite::Connection::open(home.join("scheduled-tasks.sqlite3")).unwrap();
        fault
            .execute_batch(
                "
                CREATE TABLE applied(phase TEXT NOT NULL);
                CREATE TRIGGER audit_update AFTER UPDATE ON runs
                BEGIN INSERT INTO applied VALUES (NEW.phase); END;
                CREATE TRIGGER reject_receipt BEFORE UPDATE ON runs
                WHEN NEW.phase IN ('Running', 'Completed')
                BEGIN SELECT RAISE(FAIL, 'synthetic write failure'); END;
            ",
            )
            .unwrap();

        core.session.scheduled_run = Some((run.id.clone(), task.notify_only_failures));
        let accepted = || Err(RuntimeError::after_delivery("synthetic snapshot failure"));
        assert!(core.record_scheduled_dispatch(&run.id, accepted()).is_err());
        assert_eq!(
            core.session
                .scheduled_run
                .as_ref()
                .map(|(id, _)| id.as_str()),
            Some(run.id.as_str()),
        );
        assert_eq!(
            core.scheduled_tasks.run(&run.id).unwrap().unwrap().phase,
            Phase::Dispatching
        );
        if terminal_before_retry {
            assert!(core.settle_scheduled_turn(TurnOutcome::Completed));
        }

        fault.execute_batch("DROP TRIGGER reject_receipt").unwrap();
        core.scheduled_tasks.retry_run_updates();
        if !terminal_before_retry {
            assert_eq!(
                core.scheduled_tasks.run(&run.id).unwrap().unwrap().phase,
                Phase::Running
            );
            assert!(core.settle_scheduled_turn(TurnOutcome::Completed));
        }
        core.record_scheduled_dispatch(&run.id, accepted()).unwrap();
        core.sweep_scheduled_tasks().unwrap();
        let finished = core.scheduled_tasks.run(&run.id).unwrap().unwrap();
        assert_eq!(
            (finished.phase, finished.turn_outcome),
            (Phase::Completed, Some(TurnOutcome::Completed))
        );
        assert_eq!(core.scheduled_tasks.runs().unwrap().len(), 1);
        let writes = fault
            .prepare("SELECT phase FROM applied ORDER BY rowid")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            writes,
            if terminal_before_retry {
                vec!["Completed"]
            } else {
                vec!["Running", "Completed"]
            },
        );
    }
}
