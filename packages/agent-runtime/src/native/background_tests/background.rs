use super::*;

#[test]
fn background_tasks_claude_shell_and_workflow_stay_separate_from_agent_relationships() {
    let mut f = Fixture::new();
    for (id, kind) in [("shell", "local_bash"), ("workflow", "local_workflow")] {
        f.event(json!({"type":"system","subtype":"task_started","task_id":id,"task_type":kind,"description":id}));
        assert!(f.task(id).conversation_id.is_none());
    }
    assert!(f.session.sub_agents.is_empty());
    assert!(
        f.session
            .work()
            .unwrap()
            .iter()
            .all(|work| { work.kind == crate::work::BackgroundWorkKind::Task })
    );
    assert!(
        sub_agent_conversations("parent", &f.session.snapshot.as_ref().unwrap().messages)
            .next()
            .is_none()
    );

    f.event(json!({"type":"system","subtype":"task_started","task_id":"agent","task_type":"local_agent","description":"Agent task"}));
    let child = f.session.claude_agent_conversation("agent").unwrap();
    assert!(
        f.session
            .background_tasks()
            .unwrap()
            .tasks
            .iter()
            .all(|task| task.title != "Agent task"),
        "the child belongs in the Agent panel, not in both panels"
    );
    assert_eq!(
        f.session.sub_agents.iter().cloned().collect::<Vec<_>>(),
        vec![child.clone()]
    );

    assert!(f.session.work().unwrap().iter().any(|work| {
        work.conversation_id.as_deref() == Some(child.as_str())
            && work.kind == crate::work::BackgroundWorkKind::Subagent
    }));

    for id in ["shell", "workflow"] {
        f.event(json!({"type":"system","subtype":"task_notification","task_id":id,"status":"completed","summary":"Synthetic result"}));
        assert!(f.task(id).conversation_id.is_none());
    }
    assert_eq!(f.session.sub_agents.len(), 1);
    assert!(
        sub_agent_conversations("parent", &f.session.snapshot.as_ref().unwrap().messages)
            .next()
            .is_none(),
        "ordinary background completion must not create a child conversation link"
    );
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"agent","status":"completed","summary":"Agent result"}));
    assert_eq!(
        sub_agent_conversations("parent", &f.session.snapshot.as_ref().unwrap().messages)
            .collect::<Vec<_>>(),
        vec![child]
    );
}

#[test]
fn background_tasks_claude_exact_stop_preserves_parent_and_sibling_until_terminal() {
    let mut f = Fixture::new();
    f.event(
        json!({"type":"system","subtype":"background_tasks_changed","tasks":[
        {"task_id":"a","run_id":"one","task_type":"local_bash","description":"Shell A"},
        {"task_id":"b","run_id":"two","task_type":"local_bash","description":"Shell B"}]}),
    );
    let a = f.task("Shell A");
    assert!(!a.can_read_output, "description is not task output");
    assert_eq!(f.session.work().unwrap().len(), 2);
    f.session.stop_background_task(&a.id).unwrap();
    assert_eq!(f.task("Shell A").status, BackgroundTaskStatus::Stopping);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !f.session.claude.task_stops.is_empty() && std::time::Instant::now() < deadline {
        f.session.poll().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        f.session.claude.task_stops.is_empty(),
        "matching control ACK must be consumed"
    );
    assert_eq!(
        f.task("Shell A").status,
        BackgroundTaskStatus::Stopping,
        "ACK is not completion"
    );
    assert_eq!(f.task("Shell B").status, BackgroundTaskStatus::Running);
    assert!(f.session.turn_running());
    let requests: Vec<Value> = std::fs::read_to_string(f.root.join("requests.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request["request"]["subtype"] == "stop_task"
                && request["request"]["task_id"] == "a")
            .count(),
        1
    );
    assert!(
        !requests
            .iter()
            .any(|request| request["request"]["subtype"] == "interrupt")
    );
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"a","run_id":"one","status":"stopped","summary":"Stopped shell A"}));
    assert_eq!(f.task("Shell A").status, BackgroundTaskStatus::Cancelled);
    assert_eq!(f.task("Shell B").status, BackgroundTaskStatus::Running);
    assert!(f.session.turn_running());
}

#[test]
fn background_tasks_claude_full_set_run_identity_and_verified_summary() {
    let mut f = Fixture::new();
    f.event(json!({"type":"system","subtype":"task_started","task_id":"same","run_id":"old","task_type":"local_bash","description":"Old run"}));
    let old = f.task("Old run");
    f.event(json!({"type":"system","subtype":"task_started","task_id":"same","run_id":"new","task_type":"local_bash","description":"New run"}));
    f.event(json!({"type":"system","subtype":"task_progress","task_id":"same","run_id":"old","description":"Late old progress"}));
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"same","run_id":"old","status":"completed","summary":"Old result"}));
    assert_eq!(f.task("New run").status, BackgroundTaskStatus::Running);
    assert!(
        f.session.stop_background_task(&old.id).is_err(),
        "stale UI identity cannot stop reused native task ID"
    );
    let old = f.task("Old run");
    assert_eq!(old.status, BackgroundTaskStatus::Completed);
    let output = f
        .session
        .read_background_task_output(&old.id, None)
        .unwrap();
    assert_eq!(output.status, BackgroundTaskOutputStatus::Ready);
    assert_eq!(output.text, "Old result");
    let new_id = f.task("New run").map(|task| task.id);
    assert!(
        f.session
            .read_background_task_output(&new_id, Some(&output.request_id))
            .is_err()
    );
    f.event(json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
    assert_eq!(
        f.task("New run").status,
        BackgroundTaskStatus::Unknown,
        "absence proves no active work, not successful outcome"
    );
    assert!(f.session.work().unwrap().is_empty());
}

#[test]
fn background_tasks_claude_late_negative_stop_ack_cannot_revive_terminal_run() {
    let mut f = Fixture::new();
    f.event(json!({"type":"system","subtype":"task_started","task_id":"a","run_id":"one","task_type":"local_bash","description":"Shell A"}));
    let task = f.task("Shell A");
    f.session.stop_background_task(&task.id).unwrap();
    let request = f.session.claude.task_stops.keys().next().unwrap().clone();
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"a","run_id":"one","status":"completed","summary":"Completed before stop was accepted"}));
    f.event(json!({"type":"control_response","response":{"request_id":request,"subtype":"error","error":"already terminal"}}));
    assert_eq!(f.task("Shell A").status, BackgroundTaskStatus::Completed);
    assert!(!f.task("Shell A").can_stop);
    assert!(f.session.work().unwrap().is_empty());
}

#[test]
fn background_tasks_claude_terminal_cache_and_stop_timeout_keep_live_work() {
    let mut f = Fixture::new();
    f.event(json!({"type":"system","subtype":"task_started","task_id":"active","run_id":"one","task_type":"local_bash","description":"Active shell"}));
    let active = f.task("Active shell");
    for index in 0..140 {
        f.event(json!({"type":"system","subtype":"task_notification","task_id":format!("done-{index}"),"run_id":"done","task_type":"local_bash","status":"completed","summary":"x".repeat(70_000)}));
    }
    assert!(f.session.claude.task_infos.len() <= 128);
    assert!(f.session.claude.task_outputs.len() <= 127);
    assert!(
        f.session
            .claude
            .task_outputs
            .values()
            .all(|(value, truncated)| value.len() <= 65_536 && *truncated)
    );
    assert_eq!(f.task("Active shell").status, BackgroundTaskStatus::Running);
    f.session.stop_background_task(&active.id).unwrap();
    for (_, started) in f.session.claude.task_stops.values_mut() {
        *started = std::time::Instant::now() - std::time::Duration::from_secs(11);
    }
    f.session.claude_expire_background_controls();
    assert_eq!(
        f.task("Active shell").status,
        BackgroundTaskStatus::Stopping
    );
    assert!(f.session.background_tasks().unwrap().issue.is_some());
    assert_eq!(
        f.session.work().unwrap().len(),
        1,
        "unconfirmed stop cannot release the live process"
    );
}

#[test]
fn background_tasks_claude_old_cli_observes_without_unproven_stop_capability() {
    let mut f = Fixture::with_version("2.1.286");
    f.event(json!({"type":"system","subtype":"task_started","task_id":"a","task_type":"local_bash","description":"Observed shell"}));
    let task = f.task("Observed shell");
    assert!(!task.can_stop);
    assert_eq!(task.status, BackgroundTaskStatus::Running);
    assert!(f.session.stop_background_task(&task.id).is_err());
}

#[test]
fn claude_task_list_distinguishes_idle_release_from_connection_loss() {
    let mut f = Fixture::new();
    f.event(json!({"type":"system","subtype":"background_tasks_changed","tasks":[]}));
    f.session.settle(RunState::Idle);
    f.session.claude.session_state = claude::SessionState::Idle;
    f.session.claude.idle_since =
        Some(std::time::Instant::now() - claude::wakeups::idle_duration());
    f.session.end_spent_process();
    assert!(f.session.process_ended);
    let empty = f.session.background_tasks().unwrap();
    assert!(
        empty.live && empty.tasks.is_empty() && empty.issue.is_none(),
        "reclaiming a Claude process after confirming it has no work must preserve the empty task list"
    );

    let mut f = Fixture::new();
    f.session.fail_connection("synthetic connection failure");
    let unavailable = f.session.background_tasks().unwrap();
    assert!(
        !unavailable.live && unavailable.issue.is_some(),
        "a failed connection must report why the inventory is unavailable"
    );
}

#[test]
fn child_streams_never_replace_a_parent_message_or_supply_parent_text() {
    let mut f = Fixture::new();
    let chunk = |tool: Option<&str>, event: Value| json!({"type":"stream_event","parent_tool_use_id":tool,"event":event});
    let start = |id: &str| json!({"type":"message_start","message":{"id":id,"role":"assistant","model":"test"}});
    let delta = |text: &str| json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}});
    f.event(chunk(None, start("parent-answer")));
    f.event(chunk(None, delta("first ")));
    f.event(chunk(Some("child-tool"), start("child-answer")));
    f.event(chunk(Some("child-tool"), delta("child only")));
    f.event(
        json!({"type":"assistant","parent_tool_use_id":"child-tool","message":{
        "id":"child-answer","role":"assistant","content":[{"type":"text","text":"child only"}]}}),
    );
    f.event(chunk(None, delta("last")));
    let messages = &f.session.snapshot().unwrap().messages;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, "parent-answer");
    assert_eq!(
        messages[0].blocks,
        [MessageBlock::Text {
            text: "first last".into()
        }]
    );
}

#[test]
fn nested_agent_keeps_its_host_for_replies_and_direct_parent_for_work() {
    let mut f = Fixture::with_version("2.1.327");
    for (id, parent) in [("inner", Some("outer")), ("outer", None)] {
        f.event(
            json!({"type":"system","subtype":"task_started","task_id":id,
            "task_type":"local_agent","run_id":format!("run-{id}"),"parent_task_id":parent}),
        );
        f.event(json!({"type":"control_request","request_id":format!("rpc-{id}"),
            "request":{"subtype":"can_use_tool","agent_id":id,"tool_name":"Write","input":{"path":"same"}}}));
    }
    let inner = "runtime:parent/agent-inner";
    let outer = "runtime:parent/agent-outer";
    let work = f.session.work().unwrap();
    assert_eq!(
        work.iter()
            .find(|task| task.conversation_id.as_deref() == Some(inner))
            .unwrap()
            .parent_conversation_id
            .as_deref(),
        Some(outer)
    );
    let live = f.session.sub_agent_live();
    assert!(live.iter().all(|agent| agent.waiting.is_some()));
    assert_eq!(
        live.iter()
            .find(|agent| agent.conversation_id == inner)
            .unwrap()
            .parent_conversation_id
            .as_deref(),
        Some(outer)
    );
    let pending = f.session.snapshot().unwrap().pending_interactions.clone();
    for (request, child) in pending.iter().rev().zip([outer, inner]) {
        assert_eq!(request.source.as_ref().unwrap().conversation_id, child);
        f.session
            .reply(
                &request.id,
                RuntimeInteractionReply::Decision {
                    option_id: "deny".into(),
                },
            )
            .unwrap();
        assert!(
            !f.session
                .sub_agent_live()
                .iter()
                .any(|agent| agent.conversation_id == child && agent.waiting.is_some())
        );
    }
    let read = || std::fs::read_to_string(f.root.join("requests.jsonl")).unwrap_or_default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let requests = loop {
        let data = read();
        let ids = data
            .lines()
            .filter_map(|row| serde_json::from_str::<Value>(row).ok())
            .filter_map(|record| record["response"]["request_id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        if ids.len() == 2 {
            break ids;
        }
        assert!(std::time::Instant::now() < deadline, "missing replies");
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(requests, ["rpc-outer", "rpc-inner"]);
}

#[test]
fn restarting_a_child_preserves_the_old_outcome_but_drops_old_steps_and_tool_ids() {
    let mut f = Fixture::with_version("2.1.327");
    let start = |run: &str| {
        json!({"type":"system","subtype":"task_started","task_id":"worker",
        "task_type":"local_agent","run_id":run,"description":run,"tool_use_id":format!("launch-{run}")})
    };
    let progress = |run: &str, count: u64| {
        json!({"type":"system","subtype":"task_progress","task_id":"worker",
        "description":format!("step {run}"),"run_id":run,"usage":{"total_tokens":count}})
    };
    let old_tool = json!({"type":"assistant","parent_tool_use_id":"launch-old","message":{"id":"child",
        "content":[{"type":"tool_use","id":"tool","name":"Read","input":{"file_path":"old.txt"}}]}});
    f.event(start("old"));
    f.event(old_tool.clone());
    f.event(json!({"type":"system","subtype":"task_notification","task_id":"worker","run_id":"old","status":"completed"}));
    f.event(start("new"));
    // Sub-agents stay in the agents panel; the runtime still keeps each run's outcome.
    assert!(f.session.background_tasks().unwrap().tasks.is_empty());
    let old = f
        .session
        .claude
        .task_infos
        .values()
        .find(|task| task.title == "old");
    assert_eq!(old.unwrap().status, BackgroundTaskStatus::Completed);
    assert!(f.session.sub_agent_live()[0].step.is_none());
    f.event(progress("new", 211));
    f.event(progress("old", 19));
    f.event(start("old"));
    f.event(old_tool);
    f.event(json!({"type":"system","subtype":"task_updated","task_id":"worker","run_id":"old","patch":{"status":"running"}}));
    let live = f.session.sub_agent_live();
    assert_eq!(live[0].title.as_deref(), Some("new"));
    assert_eq!(live[0].total_tokens, Some(211));
    assert_eq!(
        live[0].step,
        Some(MessageBlock::Notice {
            text: "step new".into()
        })
    );
    assert_eq!(f.session.work().unwrap().len(), 1);
}
