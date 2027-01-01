use serde_json::{Value, json};
use std::collections::BTreeSet;
use velune_agent_runtime::{
    execution::ExecutionTarget,
    history::{HistoryConfig, export_context, export_context_before},
    import::*,
    version::RuntimeKind,
};
use velune_test_support::TempRoot;

const SESSION: &str = "00000000-0000-4000-8000-000000000001";

struct Fixture(TempRoot);
impl Fixture {
    fn new() -> Self {
        Self(TempRoot::new("claude-handoff"))
    }
    fn config(&self) -> HistoryConfig {
        HistoryConfig {
            kind: RuntimeKind::ClaudeCode,
            execution: ExecutionTarget::Local,
            environment_settings: Default::default(),
            os_home: Some(self.0.to_path_buf()),
            binary: self.0.join("unused-cli"),
            node_binary: self.0.join("unused-node"),
            resources_directory: self.0.to_path_buf(),
            root: self.0.to_path_buf(),
            home: self.0.to_path_buf(),
        }
    }
    fn save(&self, records: &[Value]) {
        std::fs::write(
            self.0.join(format!("{SESSION}.jsonl")),
            records.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
    }
}

fn completed_parallel_calls() -> Vec<Value> {
    vec![
        json!({"type":"user","uuid":"u","parentUuid":null,"message":{"content":"question"}}),
        json!({"type":"assistant","uuid":"a1","parentUuid":"u","message":{"id":"api-1","content":[{"type":"tool_use","id":"t1","name":"Read","input":{"path":"synthetic-a"}}]}}),
        json!({"type":"assistant","uuid":"a2","parentUuid":"a1","message":{"id":"api-1","content":[{"type":"tool_use","id":"t2","name":"Read","input":{"path":"synthetic-b"}}]}}),
        json!({"type":"user","uuid":"r1","parentUuid":"a1","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"result-a-preserved"}]}}),
        json!({"type":"user","uuid":"r2","parentUuid":"a2","message":{"content":[{"type":"tool_result","tool_use_id":"t2","content":"result-b-preserved","is_error":true},{"type":"text","text":"follow-up-preserved"}]}}),
        json!({"type":"assistant","uuid":"answer","parentUuid":"r2","message":{"id":"api-2","content":"answer-preserved"}}),
    ]
}

fn native_tool_ids(value: &Value, calls: &mut BTreeSet<String>, results: &mut BTreeSet<String>) {
    let kind = value["type"].as_str();
    if matches!(kind, Some("tool_use" | "toolCall" | "function_call")) {
        calls.insert(
            value["call_id"]
                .as_str()
                .or_else(|| value["id"].as_str())
                .unwrap()
                .into(),
        );
    }
    if kind == Some("tool_result")
        || kind == Some("function_call_output")
        || value["role"] == "toolResult"
    {
        results.insert(
            value["tool_use_id"]
                .as_str()
                .or_else(|| value["call_id"].as_str())
                .or_else(|| value["toolCallId"].as_str())
                .unwrap()
                .into(),
        );
    }
    match value {
        Value::Array(values) => values
            .iter()
            .for_each(|v| native_tool_ids(v, calls, results)),
        Value::Object(values) => values
            .values()
            .for_each(|v| native_tool_ids(v, calls, results)),
        _ => {}
    }
}

#[test]
fn sibling_claude_results_export_and_write_all_native_targets() {
    let f = Fixture::new();
    f.save(&completed_parallel_calls());
    let context = export_context(&f.config(), SESSION).unwrap();
    let results: Vec<_> = context
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|b| {
            if let Block::ToolResult { id, is_error, .. } = b {
                Some((id.as_str(), *is_error))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(results, [("t1", false), ("t2", true)]);
    let execution = ExecutionTarget::Local;
    let OwnedImport {
        ownership: claude, ..
    } = import_claude_conversation_owned(
        &execution,
        &f.0.join("claude-target"),
        &f.0,
        &context,
        "synthetic",
    )
    .unwrap();
    let OwnedImport {
        ownership: codex, ..
    } = import_codex_conversation_owned(
        &execution,
        &f.0.join("codex-target"),
        &f.0,
        &context,
        "0.159.3",
        "synthetic",
    )
    .unwrap();
    let ImportedConversation::Pi { path: pi } =
        import_pi_conversation(&execution, &f.0.join("pi-target"), None, &f.0, &context).unwrap()
    else {
        panic!()
    };
    for path in [claude.source_path(), codex.source_path(), pi.as_path()] {
        let text = std::fs::read_to_string(path).unwrap();
        for preserved in [
            "synthetic-a",
            "synthetic-b",
            "result-a-preserved",
            "result-b-preserved",
            "follow-up-preserved",
            "answer-preserved",
        ] {
            assert!(text.contains(preserved), "missing {preserved} in {path:?}");
        }
        let mut calls = BTreeSet::new();
        let mut results = BTreeSet::new();
        for line in text.lines() {
            native_tool_ids(
                &serde_json::from_str::<Value>(line).unwrap(),
                &mut calls,
                &mut results,
            );
        }
        assert_eq!(calls.len(), 2);
        assert_eq!(calls, results);
        assert!(
            !calls.contains("t1") && !calls.contains("t2"),
            "target must own its tool IDs"
        );
    }
}

#[test]
fn genuinely_missing_claude_result_is_rejected_at_source_export() {
    let f = Fixture::new();
    let mut records = completed_parallel_calls();
    records.remove(4);
    records[3]["parentUuid"] = json!("a2");
    records.last_mut().unwrap()["parentUuid"] = json!("r1");
    f.save(&records);
    let error = export_context(&f.config(), SESSION).unwrap_err();
    assert!(error.to_string().contains("工具结果不完整"));
}

#[test]
fn edited_fork_prefix_preserves_tool_search_results_as_portable_content() {
    let f = Fixture::new();
    let mut records = completed_parallel_calls();
    records[3]["message"]["content"][0]["content"] = json!([
        {"type":"text","text":"matching tool"},
        {"type":"tool_reference","tool_name":"mcp__synthetic__lookup"}
    ]);
    f.save(&records);
    let ctx = export_context_before(&f.config(), SESSION, "r2").unwrap();
    let result = ctx
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .find_map(|block| match block {
            Block::ToolResult { id, content, .. } if id == "t1" => Some(content),
            _ => None,
        })
        .expect("the exact earlier tool result must survive the fork cut");
    assert_eq!(
        result,
        &vec![
            Block::Text {
                text: "matching tool".into()
            },
            Block::Text {
                text: "Tool reference: mcp__synthetic__lookup".into()
            },
        ]
    );
    assert!(
        !ctx.messages
            .iter()
            .any(|message| { message.source_message_id.as_deref() == Some("r2") })
    );
}

#[test]
fn abandoned_tool_results_do_not_repair_a_rewound_branch() {
    let f = Fixture::new();
    let mut records = completed_parallel_calls();
    records.push(json!({"type":"user","uuid":"replacement","parentUuid":"a2","message":{"content":"different branch"}}));
    records.push(json!({"type":"assistant","uuid":"replacement-answer","parentUuid":"replacement","message":{"id":"api-replacement","content":"new answer"}}));
    f.save(&records);
    assert_eq!(
        export_context(&f.config(), SESSION)
            .unwrap_err()
            .to_string(),
        "原生上下文的工具结果不完整，未交接"
    );
}

#[test]
fn compaction_does_not_resurrect_summarized_away_sibling_results() {
    let f = Fixture::new();
    let mut records = completed_parallel_calls();
    records.extend([
        json!({"type":"system","subtype":"compact_boundary","uuid":"compact","parentUuid":null,"logicalParentUuid":"answer","compactMetadata":{"preservedMessages":{"uuids":["a1","a2","r2"],"anchorUuid":"summary"}}}),
        json!({"type":"user","uuid":"summary","parentUuid":"compact","isCompactSummary":true,"message":{"content":"summary"}}),
        json!({"type":"assistant","uuid":"after-compact","parentUuid":"summary","message":{"id":"api-after-compact","content":"answer"}}),
    ]);
    f.save(&records);
    assert_eq!(
        export_context(&f.config(), SESSION)
            .unwrap_err()
            .to_string(),
        "原生上下文的工具结果不完整，未交接"
    );
    records[6]["compactMetadata"]["preservedMessages"]["uuids"] = json!(["a1", "a2", "r1", "r2"]);
    f.save(&records);
    export_context(&f.config(), SESSION).unwrap();
}

#[test]
fn foreign_late_and_ambiguous_siblings_remain_excluded() {
    for mode in ["sidechain", "late", "ambiguous"] {
        let f = Fixture::new();
        let mut records = completed_parallel_calls();
        match mode {
            "sidechain" => records[3]["isSidechain"] = json!(true),
            "late" => {
                let result = records.remove(3);
                records.insert(4, result);
            }
            "ambiguous" => {
                let mut duplicate = records[3].clone();
                duplicate["uuid"] = json!("ambiguous-result");
                records.insert(4, duplicate);
            }
            _ => unreachable!(),
        }
        f.save(&records);
        assert_eq!(
            export_context(&f.config(), SESSION)
                .unwrap_err()
                .to_string(),
            "原生上下文的工具结果不完整，未交接",
            "{mode}"
        );
    }
}

#[test]
fn recovered_results_do_not_revive_off_branch_human_text() {
    let f = Fixture::new();
    let mut records = completed_parallel_calls();
    records[3]["message"]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"text","text":"abandoned-human-prompt"}));
    f.save(&records);
    let context = export_context(&f.config(), SESSION).unwrap();
    assert!(
        !context
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .any(|b| { matches!(b, Block::Text { text } if text == "abandoned-human-prompt") })
    );
    assert!(
        !context
            .messages
            .iter()
            .any(|m| m.source_message_id.as_deref() == Some("r1"))
    );
}

fn transferred_context() -> Context {
    serde_json::from_value(json!({"messages":[
        {"role":"user","purpose":"maintenance","content":[{"type":"text","text":"previous summary"}]},
        {"role":"user","source_message_id":"a","content":[{"type":"text","text":"actual prompt"}]},
        {"role":"user","purpose":"runtime","content":[{"type":"text","text":"internal event"}]},
        {"role":"user","purpose":"steer","source_message_id":"b","content":[{"type":"text","text":"more input"}]},
        {"role":"assistant","content":[{"type":"text","text":"actual answer"}]}
    ]})).unwrap()
}

#[test]
fn handoff_preserves_non_human_context_without_manufacturing_users_or_turns() {
    use velune_agent_runtime::history::read;
    let f = Fixture::new();
    let context = transferred_context();
    let execution = ExecutionTarget::Local;
    let claude =
        import_claude_conversation_owned(&execution, &f.0, &f.0, &context, "2.1.327").unwrap();
    let ImportedConversation::ClaudeCode { session_id } = claude.conversation else {
        panic!()
    };
    let cold = read(&f.config(), "claude", &session_id).unwrap();
    assert_eq!(cold.executions.records.len(), 1);
    assert_eq!(cold.messages.len(), 3);
    let restored = export_context(&f.config(), &session_id).unwrap();
    assert_eq!(
        restored
            .messages
            .iter()
            .map(|m| m.purpose)
            .collect::<Vec<_>>(),
        context
            .messages
            .iter()
            .map(|m| m.purpose)
            .collect::<Vec<_>>()
    );
    let codex = import_codex_conversation_owned(
        &execution,
        &f.0.join("codex"),
        &f.0,
        &context,
        "0.166.0",
        "test",
    )
    .unwrap();
    for origins in [&claude.origins, &codex.origins] {
        assert_eq!(origins.len(), 2);
        for id in ["a", "b"] {
            assert_eq!(origins[id].len(), 1);
        }
    }
    let rows = |path: &std::path::Path| -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|row| serde_json::from_str(row).unwrap())
            .collect()
    };
    let rollout = rows(codex.ownership.source_path());
    assert_eq!(
        rollout
            .iter()
            .filter(|row| row["payload"]["type"] == "task_started")
            .count(),
        1
    );
    assert_eq!(
        rollout
            .iter()
            .filter(|row| row["payload"]["item"]["type"] == "UserMessage")
            .count(),
        2
    );
    let ImportedConversation::Pi { path } =
        import_pi_conversation(&execution, &f.0.join("pi"), None, &f.0, &context).unwrap()
    else {
        panic!()
    };
    let pi = rows(&path);
    assert_eq!(
        pi.iter()
            .filter(|row| row["message"]["role"] == "user")
            .count(),
        2
    );
    assert_eq!(
        pi.iter()
            .filter(|row| row["type"] == "custom_message" && row["display"] == false)
            .count(),
        2
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires VELUNE_TEST_PI_BINARY and VELUNE_TEST_NODE_BINARY"]
fn real_pi_sdk_keeps_runtime_events_out_of_a_second_handoff() {
    let f = Fixture::new();
    let binary = std::env::var("VELUNE_TEST_PI_BINARY").unwrap();
    let node = std::env::var("VELUNE_TEST_NODE_BINARY").unwrap();
    let resources = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
    let config: velune_agent_runtime::Config = serde_json::from_value(json!({
        "execution":{"kind":"local"},"os_home":f.0.path(),"binary":binary,"node_binary":node,
        "sdk_helper":resources.join("pi_sessions.mjs"),"agent_dir":f.0.path(),"session_dir":f.0.join("sessions")
    })).unwrap();
    let mut context = transferred_context();
    // An interrupted prompt can be followed by an ordinary prompt with identical text.
    context.messages.insert(
        1,
        serde_json::from_value(json!({
            "role":"user","source_message_id":"interrupted",
            "content":[{"type":"text","text":"actual prompt"}]
        }))
        .unwrap(),
    );
    let ImportedConversation::Pi { path } = import_pi_conversation(
        &ExecutionTarget::Local,
        &f.0,
        Some(&f.0.join("sessions")),
        &f.0,
        &context,
    )
    .unwrap() else {
        panic!()
    };
    let exported = velune_agent_runtime::history::export_pi_context(&config, &path).unwrap();
    assert_eq!(exported.messages.len(), context.messages.len());
    let mut origins = BTreeSet::new();
    for (actual, source) in exported.messages.iter().zip(&context.messages) {
        assert_eq!(actual.source_message_id.is_some(), source.user_input());
        if let Some(id) = &actual.source_message_id {
            assert!(
                origins.insert(id),
                "Repeated inputs need distinct native IDs"
            );
        }
        assert_eq!(actual.purpose, source.purpose);
        assert_eq!(actual.content, source.content);
    }
}
