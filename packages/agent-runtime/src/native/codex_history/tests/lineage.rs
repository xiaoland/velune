use super::super::*;
use crate::execution::ExecutionTarget;
use velune_test_support::TempRoot;

fn header(thread: &str, base: Value) -> String {
    let meta = json!({"type":"session_meta","ordinal":0,
        "payload":{"id":thread,"history_base":base}});
    format!("{meta}\n")
}

fn boundary(thread: &str, prefix: &str) -> Value {
    json!({"thread_id":thread, "end_ordinal_exclusive":prefix.lines().count(),
        "end_byte_offset":prefix.len()})
}

#[test]
fn nested_forks_keep_only_inherited_context_and_agent_messages_before_their_cutoffs() {
    let home = TempRoot::new("codex-inherited-rollout");
    let root = home.join("root.jsonl");
    let middle = home.join("middle.jsonl");
    let fork = home.join("fork.jsonl");
    let mut prefix = header("root", Value::Null);
    for (i, mut record) in [
        json!({"type":"turn_context","payload":{"turn_id":"a","model":"first"}}),
        json!({"type":"turn_context","payload":{"turn_id":"b","model":"external"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output",
            "namespace":"agent","name":"memo","output":"独立任务"}}),
    ]
    .into_iter()
    .enumerate()
    {
        record["ordinal"] = json!(i + 1);
        prefix.push_str(&format!("{record}\n"));
    }
    let later = json!({"ordinal":4, "type":"turn_context",
        "payload":{"turn_id":"after","model":"not inherited"}});
    fs::write(&root, format!("{prefix}{later}\n")).unwrap();
    let mut inherited = header("middle", boundary("root", &prefix));
    let context = json!({"ordinal":1,"type":"turn_context","payload":{"turn_id":"c"}});
    let input = json!({"ordinal":2,"type":"response_item","payload":{
        "id":"agent-input","type":"agent_message","author":"/root",
        "recipient":"/root/worker","content":"执行检查"}});
    inherited.push_str(&format!("{context}\n{input}\n"));
    fs::write(&middle, format!("{inherited}{input}\n")).unwrap();
    fs::write(&fork, header("fork", boundary("middle", &inherited))).unwrap();
    let native = [
        json!({"id":"a","status":"interrupted"}),
        json!({"id":"b","status":"completed"}),
        json!({"id":"c","status":"completed"}),
    ];
    let items = [
        json!({"turnId":"a","item":{"id":"u","type":"userMessage","content":[{"type":"text","text":"request"}]}}),
        json!({"turnId":"b","item":{"id":"reply","type":"agentMessage","text":"external"}}),
    ];
    let meta = json!({"thread":{"id":"fork","path":fork}});
    let ids = HashSet::from(["a", "b", "c"]);
    for selected in [None, Some(&ids)] {
        let turns = rollout::read_lineage(
            &ExecutionTarget::Local,
            &meta["thread"],
            &native,
            selected,
            true,
            |id| Some(home.join(format!("{id}.jsonl"))),
        );
        assert!(!turns.contains_key("after"));
        assert_eq!(turns["a"].settings.model.as_deref(), Some("first"));
        assert_eq!(turns["c"].inputs.len(), 1);
        let history = history_projection("codex", "fork", &meta, &items, &native, &turns).unwrap();
        assert_eq!(history.executions.records.len(), 3);
        assert_eq!(
            history.executions.record("u").unwrap().outcome,
            Some(TurnOutcome::Cancelled)
        );
        assert_eq!(
            history.executions.record("reply").unwrap().kind,
            ExecutionKind::Independent
        );
        let input = history
            .messages
            .iter()
            .find(|m| m.id == "agent-input")
            .unwrap();
        assert_eq!(input.agent_source.as_ref().unwrap().author, "/root");
        assert!(input.branch_point.is_none());
    }
}

#[test]
fn an_invalid_fork_prefix_cannot_supply_settings_or_turn_an_interruption_into_success() {
    let home = TempRoot::new("codex-invalid-history-base");
    let source = home.join("source.jsonl");
    let fork = home.join("fork.jsonl");
    let mut prefix = header("root", Value::Null);
    let record =
        json!({"ordinal":1,"type":"turn_context","payload":{"turn_id":"a","model":"wrong"}});
    prefix.push_str(&format!("{record}\n"));
    fs::write(&source, &prefix).unwrap();
    let native = [
        json!({"id":"a","status":"interrupted"}),
        json!({"id":"b","status":"completed"}),
    ];
    let items = [
        json!({"turnId":"a","item":{"id":"u","type":"userMessage","content":[{"type":"text","text":"request"}]}}),
        json!({"turnId":"b","item":{"id":"reply","type":"agentMessage","text":"external"}}),
    ];
    for (key, value) in [
        ("thread_id", json!("other")),
        ("thread_id", json!("fork")),
        ("thread_id", json!("missing")),
        ("end_ordinal_exclusive", json!(7)),
        ("end_byte_offset", json!(prefix.len() - 1)),
        ("end_byte_offset", json!(prefix.len() + 1)),
    ] {
        let mut base = boundary("root", &prefix);
        base[key] = value;
        fs::write(&fork, header("fork", base)).unwrap();
        let turns = rollout::read_lineage(
            &ExecutionTarget::Local,
            &json!({"id":"fork","path":fork}),
            &native,
            None,
            false,
            |id| {
                assert_ne!(id, "fork");
                (id != "missing").then(|| source.clone())
            },
        );
        let (messages, executions) = project_history(&items, &native, &turns, "codex").unwrap();
        assert!(messages[0].turn_settings.as_ref().unwrap().model.is_none());
        assert_eq!(
            executions.record("u").unwrap().outcome,
            Some(TurnOutcome::Cancelled)
        );
        assert_eq!(
            executions.record("reply").unwrap().kind,
            ExecutionKind::Independent
        );
    }
}

#[test]
fn a_missing_paginated_fork_file_does_not_turn_every_answer_into_a_retry() {
    let items = [
        json!({"turnId":"a","item":{"id":"u","type":"userMessage","content":[{"type":"text","text":"request"}]}}),
        json!({"turnId":"b","item":{"id":"reply","type":"agentMessage","text":"answer"}}),
    ];
    let thread = json!({"id":"fork","historyMode":"paginated","forkedFromId":"parent"});
    for (trigger, count) in [(Value::Null, 2), (json!("velune-resume"), 1)] {
        let native = [
            json!({"id":"a","status":"interrupted"}),
            json!({"id":"b","status":"completed","turnTrigger":trigger}),
        ];
        let turns = rollout::read_lineage(
            &ExecutionTarget::Local,
            &thread,
            &native,
            None,
            false,
            |_| unreachable!(),
        );
        let (_, executions) = project_history(&items, &native, &turns, "codex").unwrap();
        assert_eq!(executions.records.len(), count);
    }
}
