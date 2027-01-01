use super::*;
use serde_json::{Value, json};

fn project(projection: &mut TranscriptProjection, input: Value, running: bool) -> Value {
    let messages: Vec<Message> = serde_json::from_value(input).unwrap();
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &Executions::default(),
    });
    projection.apply(TranscriptEvent::ExecutionState(if running {
        RunState::Running
    } else {
        RunState::Idle
    }));
    serde_json::to_value(&projection.turns()[0]).unwrap()
}

fn tool(id: &str, state: &str) -> Value {
    json!({"kind":"tool", "toolID":id, "state":state, "title":format!("command {id}")})
}

#[test]
fn neighboring_tools_keep_their_group_when_the_run_changes() {
    let mut projection = TranscriptProjection::default();
    let user = json!({"id":"u","role":"user","completed":true,"blocks":[{"kind":"text","text":"Check the fixture"}]});
    let first = project(
        &mut projection,
        json!([
            user, {"id":"a","role":"assistant","completed":false,"blocks":[tool("first", "running")]}
        ]),
        true,
    );
    let active = &first["segments"][0]["workSteps"][0]["group"];
    assert_eq!(active["activeTitle"], "command first");
    let second = project(
        &mut projection,
        json!([
            user,
            {"id":"a","role":"assistant","completed":true,"blocks":[tool("first", "completed"), {"kind":"reasoning","text":" "}]},
            {"id":"b","role":"tool","completed":true,"blocks":[tool("second", "failed")]},
            {"id":"c","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"I will verify the result."}, tool("third", "completed")]},
            {"id":"d","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"Finished."}]}
        ]),
        false,
    );
    let steps = second["segments"][0]["workSteps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(active["id"], steps[0]["group"]["id"]);
    assert_eq!(steps[0]["group"]["calls"].as_array().unwrap().len(), 2);
    assert_eq!(steps[0]["group"]["failed"], 1);
    assert_eq!(steps[0]["group"]["activeTitle"], Value::Null);
    assert_eq!(steps[1]["kind"], "blocks");
    assert_eq!(steps[2]["group"]["calls"].as_array().unwrap().len(), 1);
    assert_eq!(second["segments"][0]["reply"]["messageId"], "d");
}

fn call(message: &str, id: &str, state: &str, action: &str, paths: &[&str]) -> Value {
    json!({"id":message,"role":"tool","completed":true,"blocks":[{
        "kind":"tool","toolID":id,"title":id,"state":state,
        "activity":{"action":action,"paths":paths}
    }]})
}

fn summary(group: &Value) -> Vec<&str> {
    group["summary"]
        .as_array()
        .unwrap()
        .iter()
        .map(|part| part["template"].as_str().unwrap())
        .collect()
}

#[test]
fn approval_and_path_counts_preserve_the_order_and_the_edit_target() {
    let mut projection = TranscriptProjection::default();
    projection.approvals.insert("permission".to_owned());
    projection.approvals.insert("unrelated".to_owned());
    let mut patch = call("edit", "edit", "completed", "edit", &["src/lib.rs"]);
    patch["blocks"][0]["activity"]["hasDiff"] = json!(true);
    patch["blocks"][0]["output"] = json!("-before\n+after\n");
    let mut denied = call("deny", "deny", "failed", "command", &[]);
    denied["blocks"][0]["activity"]["declined"] = json!(true);
    let mut interrupted = call("interrupt", "interrupt", "failed", "command", &[]);
    interrupted["blocks"][0]["interrupted"] = json!(true);
    let turn = project(
        &mut projection,
        json!([
            {"id":"u","role":"user","completed":true,"blocks":[{"kind":"text","text":"One turn"}]},
            call("r1", "read one", "completed", "read", &["src/lib.rs"]),
            call("r2", "read two", "completed", "read", &["./src/temp/../lib.rs"]),
            call("permission", "permission", "pending", "command", &[]),
            call("failed", "failed", "failed", "command", &[]),
            denied,
            interrupted,
            patch,
            call("agent", "agent", "completed", "subAgent", &[]),
            {"id":"thought","role":"assistant","completed":true,"blocks":[{"kind":"reasoning","text":"Still thinking."}]},
            call("after", "after", "completed", "search", &[])
        ]),
        true,
    );
    let steps = turn["segments"][0]["workSteps"].as_array().unwrap();
    let group = &steps[0]["group"];
    let captions = summary(group);
    for needed in [
        "读取 1 个文件",
        "编辑 1 个文件",
        "变更：{value}",
        "调用子代理 1 次",
        "待批准：{value}",
        "1 次失败",
        "1 次被拒绝",
        "1 次中断",
    ] {
        assert!(captions.contains(&needed), "missing {needed}: {captions:?}");
    }
    assert!(!captions.contains(&"运行 1 条命令"));
    assert_eq!(group["waitingApproval"], 1);
    assert_eq!(group["edits"][0]["call"]["messageId"], "edit");
    assert_eq!(group["edits"][0]["paths"], json!(["src/lib.rs"]));
    assert_eq!(group["edits"][0]["hasDiff"], true);
    assert_eq!(steps[1]["range"]["messageId"], "thought");
    assert_eq!(summary(&steps[2]["group"]), ["搜索 1 次"]);
    assert_eq!(
        turn["segments"][0]["workStatus"].as_array().unwrap().len(),
        4
    );
}

#[test]
fn loading_an_earlier_call_can_extend_a_presented_group_without_renaming_it() {
    let mut projection = TranscriptProjection::default();
    let user = json!({"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"Review previous work."}]});
    let first = call("current", "current", "completed", "search", &[]);
    let shown = project(&mut projection, json!([user, first]), false);
    let extended = project(
        &mut projection,
        json!([
            user,
            call("earlier", "earlier", "completed", "search", &[]),
            first
        ]),
        false,
    );
    let original = &shown["segments"][0]["workSteps"][0]["group"];
    let group = &extended["segments"][0]["workSteps"][0]["group"];
    assert_eq!(original["id"], group["id"]);
    assert_eq!(original["calls"][0], group["calls"][1]);
    assert_eq!(group["summary"][0]["args"], json!(["2"]));
    let split = project(
        &mut projection,
        json!([
            user, call("earlier", "earlier", "completed", "search", &[]),
            {"id":"boundary","role":"assistant","completed":true,"blocks":[{"kind":"reasoning","text":"Different phase."}]},
            first
        ]),
        false,
    );
    assert_eq!(
        split["segments"][0]["workSteps"][2]["group"]["id"],
        original["id"]
    );
    assert_ne!(
        split["segments"][0]["workSteps"][0]["group"]["id"],
        original["id"]
    );
}

#[test]
fn tail_events_update_one_long_batch_and_leave_completed_batches_unchanged() {
    let mut projection = TranscriptProjection::default();
    let mut messages = vec![
        json!({"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"Check a long timeline."}]}),
        call("header", "header", "completed", "list", &[]),
        json!({"id":"separator","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"Continue after inspection."}]}),
    ];
    for n in 0..2_000 {
        let id = format!("command-{n}");
        messages.push(call(&id, &id, "completed", "command", &[]));
    }
    let initial = project(&mut projection, json!(messages), true);
    messages.push(call("live", "live", "running", "command", &[]));
    let running = project(&mut projection, json!(messages), true);
    *messages.last_mut().unwrap() = call("live", "live", "completed", "command", &[]);
    let completed = project(&mut projection, json!(messages), false);
    let before = &initial["segments"][0]["workSteps"][2]["group"];
    let after = &completed["segments"][0]["workSteps"][2]["group"];
    assert_eq!(
        initial["segments"][0]["workSteps"][0],
        completed["segments"][0]["workSteps"][0]
    );
    assert_eq!(before["id"], after["id"]);
    assert_eq!(before["calls"][1999], after["calls"][1999]);
    assert_eq!(
        running["segments"][0]["workSteps"][2]["group"]["activeTitle"],
        "live"
    );
    assert_eq!(after["summary"][0]["args"], json!(["2001"]));
    assert_eq!(after["activeTitle"], Value::Null);
}
