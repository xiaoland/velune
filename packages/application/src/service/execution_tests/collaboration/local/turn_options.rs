use super::*;
use crate::{ScheduledTarget, ScheduledTask, ScheduledTaskStatus, ScheduledTasksOperation};

#[tokio::test]
async fn ordinary_queue_schedule_and_mcp_deliver_the_same_explicit_choices() {
    let fixture = mcp_codex_fixture("turn-options-across-entrypoints");
    let app = open_control_service(&fixture);
    app.bind_mcp_device("fixture-device".into()).unwrap();
    let selection = native_selection();
    let id = created_codex(&app, &fixture, "synthetic", selection.clone());
    let execute = |command| {
        app.execute(ClientViewId("control-view".into()), command)
            .unwrap()
    };
    let turn = |text| crate::ComposedTurn {
        effort: Some("high".into()),
        permission_mode: Some("full-access".into()),
        ..control_turn(text)
    };
    execute(Command::SendTurn {
        submission_id: None,
        source_runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        target_runtime_id: "synthetic".into(),
        selection: selection.clone(),
        turn: turn("await caller release"),
    });
    let wire = &fixture.0.join("mcp-turns.jsonl");
    let await_wire = |count| async move {
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let rows = fs::read_to_string(wire).unwrap_or_default();
                let rows: Vec<Value> = rows
                    .lines()
                    .filter_map(|line| serde_json::from_str(line).ok())
                    .collect();
                if rows.len() >= count {
                    break rows;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("expected native turn writes")
    };
    await_wire(1).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while control_snapshot(&app, &id).run_state != crate::conversation::RunState::Running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ordinary turn running");
    execute(Command::EditSendQueue {
        submission_id: None,
        runtime_id: "synthetic".into(),
        conversation_id: id,
        operation: crate::SendQueueOperation::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection: selection.clone(),
            turn: turn("matrix queue"),
        },
    });
    fs::write(fixture.0.join("release-caller"), "").unwrap();
    await_wire(2).await;
    let Response::ManageScheduledTasks(saved) = execute(Command::ManageScheduledTasks {
        operation: ScheduledTasksOperation::Save {
            task: ScheduledTask {
                id: String::new(),
                revision: 0,
                name: "Matrix schedule".into(),
                prompt: "matrix schedule".into(),
                rrule: "FREQ=DAILY".into(),
                time_zone: "Asia/Shanghai".into(),
                status: ScheduledTaskStatus::Paused,
                target: ScheduledTarget::NewConversation {
                    runtime_id: "synthetic".into(),
                    working_directories: vec![fixture.0.to_string_lossy().into_owned()],
                    worktree: false,
                },
                model: selection,
                effort: Some("high".into()),
                permission_mode: Some("full-access".into()),
                notify_only_failures: false,
                next_run_at_unix_ms: None,
                source: None,
                issue: None,
            },
        },
    }) else {
        panic!("scheduled task state")
    };
    let task = &saved.tasks[0];
    execute(Command::ManageScheduledTasks {
        operation: ScheduledTasksOperation::RunNow {
            id: task.id.clone(),
            revision: task.revision,
        },
    });
    await_wire(3).await;
    let socket = fixture.0.join("ipc/mcp.sock");
    app.start_local_mcp(Some(socket.clone())).unwrap();
    let mut client = Client::connect(&socket).await;
    let receipt = client.tool("velune_submit", json!({
        "target":{"runtime_ref":"velune://devices/fixture-device/runtimes/synthetic","cwd":&fixture.0},
        "input":{"text":"matrix mcp"},
        "options":{"model":"synthetic-native","effort":"high","permission_mode":"full-access"},
        "idempotency_key":"matrix-mcp"
    })).await;
    assert!(receipt["result"]["turn_ref"].is_string(), "{receipt}");
    let rows = await_wire(4).await;
    assert_eq!(rows.len(), 4);
    for (row, text) in rows.iter().zip([
        "await caller release",
        "matrix queue",
        "matrix schedule",
        "matrix mcp",
    ]) {
        assert!(row["text"].as_str().unwrap().contains(text), "{row}");
        assert_eq!(row["model"], "synthetic-native", "{row}");
        assert_eq!(row["effort"], "high", "{row}");
        assert_eq!(row["permission"], "never", "{row}");
    }
    app.close(true).unwrap();
}
