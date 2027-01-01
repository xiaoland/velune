use super::*;
use serde_json::json;
use std::{fs, io::Write};
use velune_test_support::TempRoot;

#[test]
fn background_tasks_long_history_keeps_old_running_tasks_and_clears_repaired_damage() {
    let root = TempRoot::new("claude-background-long");
    let config = HistoryConfig {
        kind: crate::version::RuntimeKind::ClaudeCode,
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        binary: Default::default(),
        node_binary: Default::default(),
        resources_directory: root.to_path_buf(),
        root: root.to_path_buf(),
        home: root.to_path_buf(),
    };
    let session = "01234567-89ab-4cde-8fab-0123456789ab";
    let attachment = |id: &str, status: &str| {
        json!({"type":"attachment", "sessionId":session, "timestamp":"2027-01-01T00:00:00Z",
               "attachment":{"type":"task_status","taskType":"local_bash","taskId":id,"status":status}})
    };
    let mut transcript = format!("{}\n", attachment("bold", "running"));
    let damage = transcript.len();
    transcript.push_str("!}\n");
    for id in 0..4100 {
        transcript.push_str(&format!(
            "{}\n",
            attachment(&format!("bdone{id}"), "completed")
        ));
    }
    let path = root.write(format!("projects/synthetic/{session}.jsonl"), &transcript);
    let mut history = ClaudeTasks::default();
    let observe = |history: &mut ClaudeTasks| {
        history.refresh(&config, session).unwrap();
        // The independent owner probe is already covered; here supply a living owner's epoch.
        history.owner_started_at = Some(1);
        history.merge(BackgroundTaskList::default(), false)
    };
    let damaged = observe(&mut history);
    assert_eq!(damaged.issue.as_deref(), Some(PARTIAL));
    assert!(
        damaged
            .tasks
            .iter()
            .any(|task| task.id == "history:bold" && task.status == Status::Running)
    );
    assert_eq!(damaged.tasks.len(), LIMIT + 1);
    assert_eq!(observe(&mut history).issue.as_deref(), Some(PARTIAL));

    transcript.replace_range(damage..damage + 2, "{}");
    transcript.push_str(&format!("{}\n", attachment("bnew", "running")));
    fs::write(&path, &transcript).unwrap();
    let repaired = observe(&mut history);
    assert_eq!(repaired.issue, None);
    assert!(repaired.tasks.iter().any(|task| task.id == "history:bold"));
    assert!(repaired.tasks.iter().any(|task| task.id == "history:bnew"));

    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{}",
        attachment("bold", "completed")
    )
    .unwrap();
    let completed = observe(&mut history);
    assert_eq!(completed.issue, None);
    assert!(
        completed
            .tasks
            .iter()
            .any(|task| task.id == "history:bold" && task.status == Status::Completed)
    );
}

#[test]
fn background_tasks_task_stop_settles_only_the_successfully_stopped_shell() {
    let mut history = ClaudeTasks {
        readable: true,
        owner_started_at: Some(100),
        ..Default::default()
    };
    for id in ["bstopped", "bfailure", "bunrelated", "bwrong"] {
        history.observe_receipt(&json!({
            "at":200,
            "receipt":{"backgroundTaskId":id},
            "blocks":[{"type":"tool_result","tool_use_id":"toolu_shell"}]
        }));
    }
    for (tool, target, result, is_error) in [
        ("TaskStop", "bstopped", "bstopped", false),
        ("TaskStop", "bfailure", "bfailure", true),
        ("Bash", "bunrelated", "bunrelated", false),
        ("TaskStop", "bstopped", "bwrong", false),
    ] {
        history.observe_tools(&json!([
            {"type":"tool_use","id":"toolu_stop","name":tool,"task_id":target}
        ]));
        history.observe_receipt(&json!({
            "receipt":{"task_id":result,"task_type":"local_bash"},
            "blocks":[{"type":"tool_result","tool_use_id":"toolu_stop","is_error":is_error}]
        }));
    }
    let list = history.merge(BackgroundTaskList::default(), false);
    let status = |id: &str| list.tasks.iter().find(|task| task.id == id).unwrap().status;
    assert_eq!(status("history:bstopped"), Status::Cancelled);
    for id in ["history:bfailure", "history:bunrelated", "history:bwrong"] {
        assert_eq!(status(id), Status::Running);
    }
}

#[test]
fn background_tasks_empty_live_inventory_does_not_hide_unreadable_history() {
    let observed = ClaudeTasks::default().merge(
        BackgroundTaskList {
            live: true,
            ..Default::default()
        },
        false,
    );
    assert_eq!(observed.issue.as_deref(), Some(UNREADABLE));
}

#[test]
fn background_tasks_merge_monitor_end_without_duplicating_or_preserving_stop() {
    let mut history = ClaudeTasks {
        readable: true,
        ..Default::default()
    };
    history.observe_tools(&json!([
        {"type":"tool_use","name":"Monitor","id":"toolu_monitor","description":"Synthetic monitor"}
    ]));
    history.observe_receipt(&json!({
        "receipt":{"taskId":"bfixture2"},
        "blocks":[{"type":"tool_result","tool_use_id":"toolu_monitor","content":"Monitor started (task bfixture2)."}]
    }));
    let live = || BackgroundTaskList {
        live: true,
        tasks: vec![BackgroundTaskInfo {
            id: "1:9:bfixture2run".into(),
            kind: "local_bash".into(),
            title: "Synthetic monitor".into(),
            status: Status::Running,
            conversation_id: None,
            child_session_id: None,
            can_stop: true,
            can_read_output: false,
        }],
        ..Default::default()
    };
    let running = history.merge(live(), false);
    assert_eq!(running.tasks.len(), 1);
    assert_eq!(running.tasks[0].kind, "monitor");
    assert!(running.tasks[0].can_stop);
    let notice = "<task-notification>\n<task-id>bfixture2</task-id>\n<tool-use-id>toolu_monitor</tool-use-id>\n<status>completed</status>\n<summary>Monitor \"Synthetic monitor\" stream ended</summary>\n<event>synthetic output</event>\n</task-notification>";
    history.observe_notice(notice);
    history.observe_notice(notice);
    let done = history.merge(live(), false);
    assert_eq!(done.tasks.len(), 1);
    assert_eq!(done.tasks[0].id, running.tasks[0].id);
    assert_eq!(done.tasks[0].status, Status::Completed);
    assert!(!done.tasks[0].can_stop);
    assert!(done.tasks[0].can_read_output);
}

#[test]
fn background_tasks_do_not_resurrect_an_old_receipt_with_a_new_session_owner() {
    let mut history = ClaudeTasks {
        readable: true,
        owner_started_at: Some(100),
        ..Default::default()
    };
    history.observe_receipt(&json!({
        "at":200,
        "receipt":{"backgroundTaskId":"bfixture1"},
        "blocks":[{"type":"tool_result","tool_use_id":"toolu_shell"}]
    }));
    let observe = |history: &ClaudeTasks| {
        history.merge(BackgroundTaskList::default(), false).tasks[0].clone()
    };
    assert_eq!(observe(&history).status, Status::Running);
    assert!(!observe(&history).can_stop);
    history.owner_started_at = None;
    assert_eq!(observe(&history).status, Status::Unknown);
    history.owner_started_at = Some(300);
    assert_eq!(observe(&history).status, Status::Unknown);
}
