use super::*;

#[test]
fn scheduled_tasks_new_conversation_records_automation() {
    use crate::{
        ScheduledRunPhase, ScheduledTarget, ScheduledTask, ScheduledTaskStatus,
        ScheduledTasksOperation,
    };

    let fixture = mcp_codex_fixture("scheduled-initiator");
    let app = open_control_service(&fixture);
    let runtime = "synthetic";
    let human = created_codex(&app, &fixture, runtime, None);
    let execute = |operation| {
        let Response::ManageScheduledTasks(state) = app
            .execute(
                ClientViewId("schedule-initiator".into()),
                Command::ManageScheduledTasks { operation },
            )
            .unwrap()
        else {
            panic!("expected scheduled task state")
        };
        state
    };
    let task = execute(ScheduledTasksOperation::Save {
        task: ScheduledTask {
            id: String::new(),
            revision: 0,
            name: "Synthetic initiator".into(),
            prompt: "Start scheduled work".into(),
            rrule: "FREQ=DAILY".into(),
            time_zone: "Asia/Shanghai".into(),
            status: ScheduledTaskStatus::Paused,
            target: ScheduledTarget::NewConversation {
                runtime_id: runtime.into(),
                working_directories: vec![fixture.0.to_string_lossy().into_owned()],
                worktree: false,
            },
            model: None,
            effort: None,
            permission_mode: None,
            notify_only_failures: false,
            next_run_at_unix_ms: None,
            source: None,
            issue: None,
        },
    })
    .tasks
    .remove(0);
    use velune_application_api::{DataCursor, DataTopic};
    let await_topic = |cursor| {
        let Response::AwaitChanges(notice) = app
            .execute(
                ClientViewId("schedule-observer".into()),
                Command::AwaitChanges {
                    list: None,
                    composer: None,
                    conversations: Vec::new(),
                    topics: vec![DataCursor {
                        topic: DataTopic::ScheduledTasks,
                        cursor,
                    }],
                    wait_ms: 2500,
                },
            )
            .unwrap()
        else {
            panic!("expected scheduled change notice")
        };
        notice.topics.into_iter().next().map(|next| next.cursor)
    };
    let mut cursor = await_topic(0).expect("initial cursor");
    execute(ScheduledTasksOperation::RunNow {
        id: task.id.clone(),
        revision: task.revision,
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let id = loop {
        assert!(
            std::time::Instant::now() < deadline,
            "scheduled run did not notify"
        );
        let Some(next) = await_topic(cursor) else {
            continue;
        };
        cursor = next;
        let state = execute(ScheduledTasksOperation::List);
        if let Some(run) = state.runs.iter().find(|run| run.task_id == task.id) {
            assert_ne!(run.phase, ScheduledRunPhase::Failed, "{run:?}");
            if run.phase == ScheduledRunPhase::Completed {
                break run.conversation_id.clone().expect("completed conversation");
            }
        }
    };
    assert_ne!(id, human);
    let marks: serde_json::Value = serde_json::from_slice(
        &fs::read(fixture.0.join("app/conversation-organization.json")).unwrap(),
    )
    .unwrap();
    assert!(
        marks["organization"]["conversations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["conversationID"] == id && entry["initiator"] == "automation")
    );
    app.close(false).unwrap();
}
