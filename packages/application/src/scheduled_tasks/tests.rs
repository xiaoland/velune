use super::*;
use crate::ScheduledTarget;
fn task() -> ScheduledTask {
    ScheduledTask { id:String::new(),revision:0,name:"合成任务".into(),prompt:"合成指令，不调用模型".into(),
            rrule:"DTSTART;TZID=Asia/Shanghai:20260101T090000\nRRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0;BYSECOND=0".into(),time_zone:"Asia/Shanghai".into(),
            status:ScheduledTaskStatus::Active,target:ScheduledTarget::NewConversation {runtime_id:"synthetic".into(),working_directories:vec![],worktree:false},model:None,effort:None,permission_mode:None,notify_only_failures:false,next_run_at_unix_ms:None,source:None,issue:None }
}
fn timestamp(date: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(date)
        .unwrap()
        .timestamp_millis()
}
fn home() -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("velune-schedules-{}", id().unwrap()));
    std::fs::create_dir_all(&p).unwrap();
    p
}
#[test]
fn calendar_respects_zone_and_strict_next() {
    let task = task();
    assert_eq!(
        next_occurrence(&task, timestamp("2026-11-02T09:00:00+08:00")).unwrap(),
        Some(timestamp("2026-11-03T09:00:00+08:00"))
    );
    let mut task = task;
    task.time_zone = "America/New_York".into();
    task.rrule = "DTSTART;TZID=America/New_York:20260101T090000\nRRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0;BYSECOND=0".into();
    let spring = timestamp("2026-03-07T09:00:00-05:00");
    assert_eq!(
        next_occurrence(&task, spring).unwrap(),
        Some(spring + 23 * 3600 * 1000)
    );
    let fall = timestamp("2026-10-31T09:00:00-04:00");
    assert_eq!(
        next_occurrence(&task, fall).unwrap(),
        Some(fall + 25 * 3600 * 1000)
    );
}
#[test]
fn impossible_rules_are_bounded_and_visible() {
    let mut task = task();
    task.rrule =
        "DTSTART;TZID=Asia/Shanghai:20260101T090000\nRRULE:FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30"
            .into();
    let start = std::time::Instant::now();
    assert!(matches!(next_occurrence(&task, now()), Err(_) | Ok(None)));
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
    task.time_zone = "not/a-zone".into();
    assert!(next_occurrence(&task, now()).is_err());
}
#[test]
fn claim_is_unique_and_restart_never_replays_uncertain_input() {
    let home = home();
    let mut store = Store::open(&home).unwrap();
    store.save(task()).unwrap();
    let task = store.tasks().unwrap().remove(0);
    let due = now() - 10000;
    store.claim(&task, due, Some(due + 1000)).unwrap();
    store.claim(&task, due, Some(due + 1000)).unwrap();
    assert_eq!(store.runs().unwrap().len(), 1);
    let mut run = store.runs().unwrap().remove(0);
    run.phase = ScheduledRunPhase::Dispatching;
    store.put_run(&run).unwrap();
    drop(store);
    let store = Store::open(&home).unwrap();
    assert_eq!(
        store.runs().unwrap()[0].phase,
        ScheduledRunPhase::OutcomeUnknown
    );
    let restored = &store.tasks().unwrap()[0];
    assert_eq!(restored.status, ScheduledTaskStatus::Active);
    assert!(restored.next_run_at_unix_ms.unwrap() > now());
    drop(store);
    std::fs::remove_dir_all(home).unwrap();
}
#[test]
fn running_invocation_keeps_one_pending_trigger_across_project_slots() {
    let home = home();
    let mut store = Store::open(&home).unwrap();
    let mut definition = task();
    definition.target = ScheduledTarget::NewConversation {
        runtime_id: "synthetic".into(),
        working_directories: vec!["/synthetic/a".into(), "/synthetic/b".into()],
        worktree: false,
    };
    store.save(definition).unwrap();
    let task = store.tasks().unwrap().remove(0);
    store.claim_due(&task, 1000, Some(2000)).unwrap();
    let mut running = store.runs().unwrap().remove(0);
    running.phase = ScheduledRunPhase::Running;
    store.put_run(&running).unwrap();
    store.claim_due(&task, 2000, Some(3000)).unwrap();
    assert_eq!(
        store.runs().unwrap().len(),
        4,
        "one future trigger must survive while the previous trigger runs"
    );
    store.claim_due(&task, 3000, Some(4000)).unwrap();
    assert_eq!(
        store.runs().unwrap().len(),
        4,
        "later ticks must not accumulate prompts"
    );
    assert_eq!(store.tasks().unwrap()[0].next_run_at_unix_ms, Some(4000));
    for mut run in store.runs().unwrap() {
        if run.due_at_unix_ms == 1000 {
            run.phase = ScheduledRunPhase::Completed;
            store.put_run(&run).unwrap();
        }
    }
    let mut next_running = store
        .runs()
        .unwrap()
        .into_iter()
        .find(|run| run.due_at_unix_ms == 2000)
        .unwrap();
    next_running.phase = ScheduledRunPhase::Running;
    store.put_run(&next_running).unwrap();
    store.claim_due(&task, 4000, Some(5000)).unwrap();
    assert_eq!(
        store.runs().unwrap().len(),
        6,
        "finishing the first invocation makes room for one new pending trigger"
    );
    drop(store);
    std::fs::remove_dir_all(home).unwrap();
}
#[test]
fn busy_waiting_invocation_does_not_accumulate_future_triggers() {
    let home = home();
    let mut store = Store::open(&home).unwrap();
    store.save(task()).unwrap();
    let task = store.tasks().unwrap().remove(0);
    store.claim_due(&task, 1000, Some(2000)).unwrap();
    store.claim_due(&task, 2000, Some(3000)).unwrap();
    assert_eq!(store.runs().unwrap().len(), 1);
    assert_eq!(store.runs().unwrap()[0].due_at_unix_ms, 1000);
    assert_eq!(store.tasks().unwrap()[0].next_run_at_unix_ms, Some(3000));
    drop(store);
    std::fs::remove_dir_all(home).unwrap();
}
#[test]
fn manual_intent_remains_available_with_a_waiting_run_older_than_recent_history() {
    use crate::config::{RuntimeInstance, RuntimeKind};
    use crate::{Application, Options, ScheduledTasksOperation as Operation};
    use velune_test_support::TempRoot;

    let root = TempRoot::new("scheduled-history");
    let mut application = Application::open(Options {
        home_directory: root.path().into(),
        resources_directory: root.path().into(),
    })
    .unwrap();
    application
        .runtime
        .upsert_runtime(RuntimeInstance {
            id: "synthetic".into(),
            name: "合成运行时".into(),
            enabled: true,
            type_id: RuntimeKind::Acp,
            gateway_id: "default".into(),
            settings: [("binary".into(), root.join("unused").display().to_string())].into(),
        })
        .unwrap();
    let mut store = Store::open(root.path()).unwrap();
    store.save(task()).unwrap();
    let task = store.tasks().unwrap().remove(0);
    for due in 1..=202 {
        store.claim(&task, due, None).unwrap();
    }
    for mut run in store
        .active_runs()
        .unwrap()
        .into_iter()
        .filter(|run| run.due_at_unix_ms > 1)
    {
        run.phase = ScheduledRunPhase::Completed;
        store.put_run(&run).unwrap();
    }

    let active = store.active_runs().unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].due_at_unix_ms, 1);
    let state = application
        .runtime
        .scheduled_tasks(Operation::List)
        .unwrap();
    assert_eq!(state.runs.len(), 200);
    assert_eq!(state.runs.last().unwrap().due_at_unix_ms, 3);
    assert_eq!(state.availability[0].enable_issue, None);
    assert_eq!(state.availability[0].run_issue, None);
    application
        .runtime
        .scheduled_tasks(Operation::RunNow {
            id: task.id.clone(),
            revision: task.revision,
        })
        .unwrap();
    assert_eq!(store.active_runs().unwrap().len(), 2);
}
#[test]
fn stale_definition_cannot_overwrite_and_waiting_skips_on_reopen() {
    let home = home();
    let mut store = Store::open(&home).unwrap();
    store.save(task()).unwrap();
    let task = store.tasks().unwrap().remove(0);
    store.claim(&task, now(), None).unwrap();
    store.save(task.clone()).unwrap();
    assert!(store.save(task).is_err());
    drop(store);
    let store = Store::open(&home).unwrap();
    assert_eq!(store.runs().unwrap()[0].phase, ScheduledRunPhase::Skipped);
    drop(store);
    std::fs::remove_dir_all(home).unwrap();
}
#[test]
fn pause_does_not_require_a_valid_execution_definition() {
    let home = home();
    let mut store = Store::open(&home).unwrap();
    store.save(task()).unwrap();
    let mut broken = store.tasks().unwrap().remove(0);
    broken.rrule = "invalid".into();
    broken.model = Some(crate::ModelSelection::Managed {
        model_record_key: "deleted-model".into(),
    });
    store.put_task(&broken).unwrap();
    store.pause(broken.clone()).unwrap();
    let paused = store.tasks().unwrap().remove(0);
    assert_eq!(paused.status, ScheduledTaskStatus::Paused);
    assert_eq!(paused.revision, broken.revision + 1);
    assert_eq!(paused.next_run_at_unix_ms, None);
    assert!(store.checked(&broken.id, broken.revision).is_err());
    drop(store);
    std::fs::remove_dir_all(home).unwrap();
}
#[test]
fn source_activation_and_mutation_require_handover() {
    let home = home();
    let directory = home.join("automations/task");
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("automation.toml");
    let text = "version=1\nid='synthetic'\nname='合成导入'\nprompt='不执行模型请求'\nstatus='ACTIVE'\nkind='heartbeat'\ntarget_thread_id='synthetic-thread'\nrrule='FREQ=HOURLY;INTERVAL=1'\ncreated_at=0\nupdated_at=0\n";
    std::fs::write(&path, text).unwrap();
    let (preview, issues) = preview_import(&home, "synthetic", "Asia/Shanghai").unwrap();
    assert_eq!(preview.len(), 1);
    assert!(issues.is_empty());
    let task = &preview[0];
    assert_eq!(task.status, ScheduledTaskStatus::Paused);
    assert!(!task.source.as_ref().unwrap().handover_confirmed);
    assert!(verify_source(task).is_err());
    std::fs::write(&path, text.replace("ACTIVE", "PAUSED")).unwrap();
    assert!(verify_source(task).is_ok());
    std::fs::write(
        &path,
        text.replace("ACTIVE", "PAUSED")
            .replace("不执行模型请求", "改变的指令"),
    )
    .unwrap();
    assert!(verify_source(task).is_err());
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn manual_and_periodic_intents_at_the_same_instant_have_separate_receipts() {
    let home = velune_test_support::TempRoot::new("manual-schedule-receipts");
    let mut store = Store::open(home.path()).unwrap();
    let task = store.save(task()).unwrap();
    let due = now();
    let first = store.claim_manual(&task, due, None).unwrap().remove(0);
    let second = store.claim_manual(&task, due, None).unwrap().remove(0);
    let collaborative = store
        .claim_manual(&task, due, Some("synthetic-effect"))
        .unwrap()
        .remove(0);
    let replay = store
        .claim_manual(&task, due, Some("synthetic-effect"))
        .unwrap()
        .remove(0);
    assert_eq!(collaborative.id, replay.id);
    store.claim_due(&task, due, Some(due + 1000)).unwrap();
    let waiting = store.waiting_runs().unwrap();
    assert_eq!(waiting.len(), 4);
    assert_eq!(waiting[0].id, first.id);
    assert_eq!(waiting[1].id, second.id);
    assert_eq!(waiting[2].id, collaborative.id);
    assert_eq!(
        store
            .checked(&task.id, task.revision)
            .unwrap()
            .next_run_at_unix_ms,
        Some(due + 1000)
    );
}
