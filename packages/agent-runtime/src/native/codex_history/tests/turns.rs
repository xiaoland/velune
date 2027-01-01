use super::super::*;
#[test]
fn a_new_input_free_failure_does_not_overwrite_a_completed_request() {
    let items = vec![
        json!({"turnId":"one","item":{"type":"userMessage","id":"u","content":[{"type":"text","text":"task"}]}}),
        json!({"turnId":"one","item":{"type":"agentMessage","id":"a","phase":"final_answer","text":"done"}}),
        json!({"turnId":"two","item":{"type":"agentMessage","id":"b","phase":"commentary","text":"checking"}}),
    ];
    let turns = vec![
        json!({"id":"one","rootTurnId":"one","status":"completed"}),
        json!({"id":"two","rootTurnId":"two","status":"failed","error":{"message":"new task failed"}}),
    ];
    let (_, e) = project_history(&items, &turns, &HashMap::new(), "codex").unwrap();
    assert_eq!(e.records.len(), 2);
    assert_eq!(e.record("u").unwrap().outcome, Some(TurnOutcome::Completed));
}

#[test]
fn same_millisecond_agent_inputs_keep_their_order_and_cannot_answer_a_question() {
    let items = vec![
        json!({"turnId":"kept","startedAtMs":1000,"item":{"id":"q","type":"agentMessage","text":"question","questions":[{"title":"选择颜色","options":["红","蓝"]}]}}),
    ];
    let turns = vec![json!({"id":"kept","status":"completed"})];
    let mut bytes = vec![json!({"type":"turn_context","payload":{"turn_id":"kept"}})];
    for id in ["a", "b"] {
        let text = if id == "a" {
            "选择颜色\n回答：蓝"
        } else {
            "second"
        };
        bytes.push(json!({
            "timestamp":"2026-10-01T08:00:00.001Z","type":"response_item",
            "payload":{
                "type":"agent_message","id":id,"author":"/root","recipient":"/root/worker",
                "content":[{"type":"input_text","text":text}]
            }
        }));
    }
    let records = bytes
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let meta = json!({"thread":{"id":"worker","parentThreadId":"root"}});
    let before =
        history_projection("codex", "worker", &meta, &items, &turns, &HashMap::new()).unwrap();
    assert_eq!(before.pending_interactions.len(), 1);
    let rollout = read_rollout_turns(records.as_bytes(), None, false);
    let after = history_projection("codex", "worker", &meta, &items, &turns, &rollout).unwrap();
    assert_eq!(after.messages[1].id, "a");
    assert_eq!(after.messages[2].id, "b");
    assert_eq!(after.messages[2].role, MessageRole::Client);
    let source = after.messages[2].agent_source.as_ref().unwrap();
    assert_eq!(source.author, "/root");
    assert_eq!(source.recipient, "/root/worker");
    assert!(after.messages[2].branch_point.is_none());
    assert_eq!(after.pending_interactions.len(), 1);
}

#[test]
fn an_explicit_trigger_after_an_interruption_is_not_a_retry() {
    let items = vec![
        json!({"turnId":"a","item":{"type":"userMessage","id":"u","content":[{"type":"text","text":"task"}]}}),
    ];
    let turns = vec![
        json!({"id":"a","status":"interrupted"}),
        json!({"id":"b","status":"completed"}),
        json!({"id":"c","status":"interrupted"}),
    ];
    let rollout = json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"b",
        "turn_attribution":{"turn_trigger":"manual-check"}}})
    .to_string();
    let metadata = read_rollout_turns(rollout.as_bytes(), None, false);
    let (_, executions) = project_history(&items, &turns, &metadata, "codex").unwrap();
    assert_eq!(executions.records.len(), 3);
    assert_eq!(executions.records[0].outcome, Some(TurnOutcome::Cancelled));
    assert_eq!(executions.records[1].kind, ExecutionKind::Independent);
    assert_eq!(executions.records[1].outcome, Some(TurnOutcome::Completed));
}

#[test]
fn external_context_breaks_an_untagged_retry_but_an_ordinary_tool_result_does_not() {
    let items = [
        json!({"turnId":"a","item":{"type":"userMessage","id":"u","content":[{"type":"text","text":"task"}]}}),
        json!({"turnId":"b","item":{"type":"agentMessage","id":"r","text":"result","phase":"final_answer"}}),
    ];
    let turns = [
        json!({"id":"a","status":"interrupted"}),
        json!({"id":"b","status":"completed"}),
    ];
    let mut context = json!({"type":"response_item","payload":{
        "type":"function_call_output","namespace":"agent","name":"memo","output":"separate task",
        "internal_chat_message_metadata_passthrough":{"turn_id":"b"}
    }});
    let project = |record: &Value| {
        let rollout = read_rollout_turns(record.to_string().as_bytes(), None, false);
        project_history(&items, &turns, &rollout, "codex")
            .unwrap()
            .1
    };
    let separate = project(&context);
    assert_eq!(
        separate.record("u").unwrap().outcome,
        Some(TurnOutcome::Cancelled)
    );
    assert_eq!(
        separate.record("r").unwrap().kind,
        ExecutionKind::Independent
    );
    context["payload"]["call_id"] = json!("call");
    assert_eq!(
        project(&context).record("u").unwrap().outcome,
        Some(TurnOutcome::Completed)
    );
    // Codex 0.166 marks untrusted context on user messages. Application
    // context still uses the same metadata on developer messages in 0.180.
    for role in ["user", "developer"] {
        let mut message = json!({"type":"response_item","payload":{
            "type":"message","role":role,
            "content":[{"type":"input_text","text":"<external_memo>note</external_memo>"}],
            "internal_chat_message_metadata_passthrough":{
                "turn_id":"b","content_item_kinds":["additional_content.memo"]
            }
        }});
        assert_eq!(project(&message).records, separate.records);
        message["payload"]["internal_chat_message_metadata_passthrough"]["content_item_kinds"] =
            json!(["environments.environment_context"]);
        assert_eq!(
            project(&message).record("u").unwrap().outcome,
            Some(TurnOutcome::Completed)
        );
    }
}

#[test]
fn only_a_confirmed_retry_can_change_an_interruption_without_new_items() {
    let items = vec![
        json!({"turnId":"a","item":{"type":"userMessage","id":"u","content":[{"type":"text","text":"task"}]}}),
    ];
    let turns = vec![
        json!({"id":"a","status":"interrupted"}),
        json!({"id":"b","status":"completed"}),
    ];
    let (_, unknown) = project_history(&items, &turns, &HashMap::new(), "codex").unwrap();
    assert_eq!(unknown.records.len(), 2);
    assert_eq!(
        unknown.record("u").unwrap().outcome,
        Some(TurnOutcome::Cancelled)
    );
    let rollout = json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"b",
        "turn_attribution":{"turn_trigger":"velune-resume"}}})
    .to_string();
    let metadata = read_rollout_turns(rollout.as_bytes(), None, false);
    let (_, retried) = project_history(&items, &turns, &metadata, "codex").unwrap();
    assert_eq!(retried.records.len(), 1);
    let result = retried.record("u").unwrap();
    assert_eq!(result.outcome, Some(TurnOutcome::Completed));
    assert_eq!(result.runs[0].outcome, Some(TurnOutcome::Cancelled));
    assert_eq!(result.runs[1].native_id, "b");
}

#[test]
fn paged_parent_history_uses_the_native_author_even_when_input_was_listed_as_user() {
    let items = vec![
        json!({"turnId":"kept","item":{"id":"q","type":"agentMessage","text":"question","questions":[{"title":"选择颜色","options":["红","蓝"]}]}}),
        json!({"turnId":"kept","item":{"id":"input","type":"userMessage","content":[{"type":"text","text":"选择颜色\n回答：蓝"}]}}),
    ];
    let turns = vec![json!({"id":"kept","status":"completed"})];
    let records = [
        json!({"type":"turn_context","payload":{"turn_id":"older"}}),
        json!({"type":"inter_agent_communication","payload":{"id":"old","author":"/root/worker","recipient":"/root","content":"another task"}}),
        json!({"type":"turn_context","payload":{"turn_id":"kept"}}),
        json!({"type":"response_item","payload":{"type":"agent_message","id":"input","author":"/root/worker","recipient":"/root","content":[{"type":"input_text","text":"选择颜色\n回答：蓝"}]}}),
    ].iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
    let metadata = json!({"thread":{"id":"parent"}});
    let rollout = read_rollout_turns(records.as_bytes(), Some(&HashSet::from(["kept"])), true);
    let h = history_projection("codex", "parent", &metadata, &items, &turns, &rollout).unwrap();
    assert_eq!(h.messages.len(), 2);
    assert_eq!(h.messages[1].role, MessageRole::Client);
    assert_eq!(
        h.messages[1].agent_source.as_ref().unwrap().author,
        "/root/worker"
    );
    assert!(h.messages[1].branch_point.is_none());
    assert_eq!(h.executions.records[0].kind, ExecutionKind::Independent);
    assert_eq!(h.pending_interactions.len(), 1);
    let source = h.pending_interactions[0].source.as_ref().unwrap();
    assert_eq!(source.conversation_id, "codex:parent");
    assert_eq!(source.turn_id.as_deref(), Some("kept"));
    assert!(!source.sub_agent);
}
