use serde_json::{Value, json};
use std::io::Write;
use std::process::{Output, Stdio};
use velune_agent_runtime::execution::ExecutionTarget;

fn run(records: &[Value]) -> Output {
    run_input(&rollout(records), &[])
}

fn rollout(records: &[Value]) -> String {
    records.iter().map(|record| format!("{record}\n")).collect()
}

fn run_input(input: &str, args: &[&str]) -> Output {
    let mut prepared = ExecutionTarget::Local.python_helper(
        "codex_context.py",
        include_str!("../resources/codex_context.py"),
    );
    let mut child = prepared
        .command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("python3 must be available for Codex context export");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&prepared.input_prefix).unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

fn export(records: &[Value]) -> Value {
    let output = run(records);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn rejected(records: &[Value], reason: &str) {
    let output = run(records);
    assert!(!output.status.success(), "unexpected successful export");
    assert!(output.stdout.is_empty(), "must not return partial context");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn record(kind: &str, payload: Value) -> Value {
    json!({"type": kind, "payload": payload})
}

fn item(payload: Value) -> Value {
    record("response_item", payload)
}

#[test]
fn a_translated_fork_stops_at_the_confirmed_retry_before_an_independent_task() {
    let event = |kind: &str, turn: &str| record("event_msg", json!({"type":kind, "turn_id":turn}));
    let message =
        |role: &str, text: &str| item(json!({"type":"message", "role":role, "content":text}));
    let mut records = vec![
        event("task_started", "a"),
        message("user", "original question"),
        event("turn_aborted", "a"),
        event("task_started", "b"),
        message("assistant", "resumed answer"),
        event("task_complete", "b"),
        event("task_started", "c"),
        message("assistant", "another task"),
        event("task_complete", "c"),
    ];
    let through =
        |records: &[Value], id: &str| run_input(&rollout(records), &["--through-turn-id", id]);
    let copy = through(&records, "b");
    assert!(
        copy.status.success(),
        "{}",
        String::from_utf8_lossy(&copy.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&copy.stdout).unwrap(),
        export(&records[..6])
    );
    let aborted = through(&records, "a");
    assert_eq!(
        serde_json::from_slice::<Value>(&aborted.stdout).unwrap(),
        export(&records[..3])
    );
    assert!(!through(&records, "missing").status.success());
    records.remove(5);
    assert!(
        !through(&records, "b").status.success(),
        "the next task cannot confirm a retry"
    );
    records.push(record(
        "event_msg",
        json!({"type":"thread_rolled_back","num_turns":1}),
    ));
    assert!(
        !through(&records, "c").status.success(),
        "rolled-back tasks are not copy targets"
    );
}

#[test]
fn codex_additional_context_is_quoted_data_and_cannot_complete_a_tool_call() {
    let data = json!({
        "type":"function_call_output", "id":"context", "namespace":"agent",
        "name":"report", "output":"external input"
    });
    let context = export(&[item(data.clone())]);
    let message = &context["messages"][0];
    assert_eq!(message["role"], "assistant");
    let text = &message["content"][0];
    assert_eq!(text["type"], "text");
    assert_eq!(
        serde_json::from_str::<Value>(text["text"].as_str().unwrap()).unwrap(),
        json!({"untrustedContext":{"source":"agent.report","text":"external input"}})
    );
    let mut unknown = data;
    unknown["namespace"] = json!("other");
    rejected(&[item(unknown)], "lacks a call ID");
}

#[test]
fn marked_context_is_neither_a_user_prompt_nor_a_legacy_edit_target() {
    let text = "<external_report>external input</external_report>";
    let marked = json!({
        "type":"message","role":"user","id":"extra",
        "content":[{"type":"input_text","text":text}],
        "internal_chat_message_metadata_passthrough":{
            "turn_id":"turn","content_item_kinds":["additional_content.report"]
        }
    });
    let records = [
        record("event_msg", json!({"type":"task_started","turn_id":"turn"})),
        item(marked),
        item(json!({"type":"message","role":"user","content":[{"type":"input_text","text":text}]})),
    ];
    let users = json!([{"id":"prompt","content":[{"type":"text","text":text}]}]);
    let request = json!({
        "rollout":rollout(&records), "legacyTurns":{"turn":users},
        "legacyBoundary":{"turnId":"turn","users":users,"ordinal":0}
    })
    .to_string();
    let result = run_input(&request, &["--request-envelope"]);
    let context: Value = serde_json::from_slice(&result.stdout).unwrap();
    let injected = &context["messages"][0];
    assert_eq!(injected["role"], "assistant");
    assert!(injected.get("source_message_id").is_none());
    assert_eq!(
        serde_json::from_str::<Value>(injected["content"][0]["text"].as_str().unwrap()).unwrap(),
        json!({"untrustedContext":{"source":"additional_content.report","text":text}})
    );
    let actual = &context["messages"][1];
    assert_eq!(actual["role"], "user");
    assert_eq!(actual["source_message_id"], "prompt");
    let deleted = run_input(
        &request,
        &["--request-envelope", "--without-message-id", "prompt"],
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&deleted.stdout).unwrap(),
        json!({"messages":[injected]})
    );
    assert!(
        !run_input(&rollout(&records), &["--without-message-id", "extra"])
            .status
            .success()
    );
}

fn metadata() -> Value {
    record(
        "inter_agent_communication_metadata",
        json!({"trigger_turn": true}),
    )
}

fn effort_update() -> Value {
    json!({"type":"configuration_update", "reasoning":{"effort":"high"}})
}

fn agent(content: Value) -> Value {
    json!({"type":"agent_message", "author":"worker-alpha", "recipient":"parent",
           "content":content})
}

#[test]
fn delivery_metadata_preserves_function_and_custom_tool_order() {
    let context = export(&[
        metadata(),
        item(
            json!({"type":"function_call", "call_id":"f", "name":"inspect", "arguments":"{\"path\":\"src\"}"}),
        ),
        item(effort_update()),
        metadata(),
        item(json!({"type":"function_call_output", "call_id":"f", "output":"found"})),
        item(json!({"type":"custom_tool_call", "call_id":"c", "name":"apply", "input":"patch"})),
        metadata(),
        item(
            json!({"type":"custom_tool_call_output", "call_id":"c", "output":{"content":[{"type":"text", "text":"done"}]}}),
        ),
        metadata(),
    ]);
    assert_eq!(
        context,
        json!({"messages":[
            {"role":"assistant", "content":[{"type":"tool_call", "id":"f", "name":"inspect", "arguments":{"path":"src"}}]},
            {"role":"user", "content":[{"type":"tool_result", "id":"f", "content":[{"type":"text", "text":"found"}], "is_error":false}]},
            {"role":"assistant", "content":[{"type":"tool_call", "id":"c", "name":"apply", "arguments":{"input":"patch"}}]},
            {"role":"user", "content":[{"type":"tool_result", "id":"c", "content":[{"type":"text", "text":"done"}], "is_error":false}]}
        ]})
    );
}

#[test]
fn plaintext_agent_body_keeps_attribution_as_assistant_context() {
    let context = export(&[
        item(json!({"type":"message", "role":"user", "content":"human request"})),
        metadata(),
        item(agent(
            json!([{"type":"input_text", "text":"first\n正文"}, {"type":"input_text", "text":"second"}]),
        )),
        item(json!({"type":"message", "role":"assistant", "content":"parent reply"})),
    ]);
    assert_eq!(
        context,
        json!({"messages":[
            {"role":"user", "content":[{"type":"text", "text":"human request"}]},
            {"role":"assistant", "content":[
                {"type":"text", "text":"Agent message from worker-alpha to parent:\n"},
                {"type":"text", "text":"first\n正文"}, {"type":"text", "text":"second"}]},
            {"role":"assistant", "content":[{"type":"text", "text":"parent reply"}]}
        ]})
    );
}

#[test]
fn newest_compaction_replacement_keeps_agent_context_and_suffix() {
    let context = export(&[
        item(json!({"type":"unknown_old_item"})),
        record(
            "compacted",
            json!({"replacement_history":[
                {"type":"message", "role":"assistant", "content":"retained summary"},
                effort_update(),
                agent(json!([{"type":"input_text", "text":"retained agent body"}]))
            ]}),
        ),
        metadata(),
        item(agent(
            json!([{"type":"input_text", "text":"new agent body"}]),
        )),
    ]);
    assert_eq!(
        context,
        json!({"messages":[
            {"role":"assistant", "content":[{"type":"text", "text":"retained summary"}]},
            {"role":"assistant", "content":[{"type":"text", "text":"Agent message from worker-alpha to parent:\n"}, {"type":"text", "text":"retained agent body"}]},
            {"role":"assistant", "content":[{"type":"text", "text":"Agent message from worker-alpha to parent:\n"}, {"type":"text", "text":"new agent body"}]}
        ]})
    );
}

#[test]
fn metadata_does_not_allow_unknown_rollout_or_response_items() {
    for kind in ["future_context", "inter_agent_communication"] {
        rejected(
            &[
                metadata(),
                record(kind, json!({"content":"must not disappear"})),
            ],
            &format!("unsupported Codex rollout record: {kind}"),
        );
    }
    rejected(
        &[metadata(), item(json!({"type":"future_item"}))],
        "unsupported Codex context item: future_item",
    );
}

#[test]
fn unknown_configuration_update_shapes_are_rejected() {
    for update in [
        json!({"type":"configuration_update"}),
        json!({"type":"configuration_update", "reasoning":{"effort":42}}),
        json!({"type":"configuration_update", "reasoning":{"effort":"high","future":true}}),
        json!({"type":"configuration_update", "reasoning":{"effort":"high"},"future":true}),
    ] {
        rejected(&[item(update)], "unsupported Codex configuration update");
    }
}

#[test]
fn encrypted_agent_payload_requires_a_source_summary() {
    let records = [
        item(effort_update()),
        item(agent(json!([
            {"type":"input_text", "text":"Routing header only"},
            {"type":"encrypted_content", "encrypted_content":"opaque fixture"}
        ]))),
        item(json!({"type":"message", "role":"assistant", "content":"later plain reply"})),
    ];
    let serialized = rollout(&records);
    let probe = run_input(&serialized, &["--requires-portable-summary"]);
    assert!(probe.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&probe.stdout).unwrap(),
        json!({"required":true})
    );
    assert_eq!(
        export(&records),
        json!({"errorCode":"portable_summary_required"})
    );
    let envelope =
        json!({"rollout":serialized, "portableSummary":"Judged source summary"}).to_string();
    let prepared = run_input(&envelope, &["--request-envelope"]);
    assert!(
        prepared.status.success(),
        "{}",
        String::from_utf8_lossy(&prepared.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&prepared.stdout).unwrap(),
        json!({"messages":[{"role":"assistant","content":[{"type":"text","text":"Judged source summary"}]}]})
    );
    let mut with_unknown = records.to_vec();
    with_unknown.push(item(json!({"type":"future_item"})));
    let envelope =
        json!({"rollout":rollout(&with_unknown), "portableSummary":"Judged source summary"})
            .to_string();
    let rejected = run_input(&envelope, &["--request-envelope"]);
    assert!(!rejected.status.success() && rejected.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("unsupported Codex context item: future_item")
    );
}

#[test]
fn opaque_and_unknown_agent_content_are_rejected_even_in_replacements() {
    for content in [
        json!([{"type":"encrypted_text", "text":"opaque"}]),
        json!([{"type":"future_content", "text":"unknown"}]),
        json!([{"type":"input_image", "image_url":"data:image/png;base64,AA=="}]),
        json!([{"type":"input_text", "text":42}]),
        json!([{"type":"input_text", "text":"visible prefix"}, {"type":"encrypted_text", "text":"opaque suffix"}]),
    ] {
        rejected(
            &[metadata(), item(agent(content.clone()))],
            "unsupported Codex agent message content",
        );
        rejected(
            &[record(
                "compacted",
                json!({"replacement_history":[agent(content)]}),
            )],
            "unsupported Codex agent message content",
        );
    }
}

#[test]
fn agent_attribution_cannot_be_missing_or_empty() {
    for field in ["author", "recipient"] {
        for invalid in [json!(null), json!(""), json!(7)] {
            let mut message = agent(json!([{"type":"input_text", "text":"body"}]));
            message[field] = invalid;
            rejected(
                &[item(message)],
                "Codex agent message lacks author or recipient",
            );
        }
    }
}

#[test]
fn additional_imported_events_and_native_steers_survive_reexport() {
    let user = |id: &str| {
        item(
            json!({"type":"message","role":"user","id":id,"content":[{"type":"input_text","text":"same text"}]}),
        )
    };
    let receipt = |id: &str, turn: &str| {
        json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":turn,
            "item":{"type":"UserMessage","id":id}}})
    };
    let context = |source: &str| {
        item(
            json!({"type":"message","role":"user","content":[{"type":"input_text","text":"source content"}],
            "internal_chat_message_metadata_passthrough":{"content_item_kinds":[source]}}),
        )
    };
    let rows = [
        context("additional_content.velune_maintenance"),
        user("a"),
        receipt("a", "one"),
        context("additional_content.velune_runtime"),
        user("b"),
        receipt("b", "one"),
        user("c"),
        receipt("c", "two"),
    ];
    let trimmed = run_input(&rollout(&rows), &["--without-message-id", "a"]);
    assert!(
        trimmed.status.success(),
        "{}",
        String::from_utf8_lossy(&trimmed.stderr)
    );
    let after: Value = serde_json::from_slice(&trimmed.stdout).unwrap();
    assert_eq!(after["messages"][2]["source_message_id"], "b");
    assert!(after["messages"][2].get("purpose").is_none());
    let output = run(&rows);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let v: Value = serde_json::from_slice(&output.stdout).unwrap();
    let m = v["messages"].as_array().unwrap();
    assert_eq!(m[0]["purpose"], "maintenance");
    assert_eq!(m[2]["purpose"], "runtime");
    assert_eq!(m[3]["purpose"], "steer");
    assert!(m[4].get("purpose").is_none());
    assert_eq!(
        m.iter()
            .filter_map(|m| m["source_message_id"].as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
}
