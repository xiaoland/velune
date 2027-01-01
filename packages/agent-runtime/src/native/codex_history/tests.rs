#[test]
fn codex_fork_parent_uses_thread_lineage_or_the_matching_rollout_header() {
    use super::{fs, json, summary};
    use crate::execution::ExecutionTarget;

    let local = ExecutionTarget::Local;
    for key in [
        "forked_from_id",
        "forkedFromThreadId",
        "forkedFromId",
        "forkedFrom",
    ] {
        let row = summary(&json!({"id": "child", (key): "parent"}), "codex", &local).unwrap();
        assert_eq!(row.fork_parent_id.as_deref(), Some("codex:parent"));
        assert_eq!(row.parent_conversation_id, None);
    }
    let row = summary(
        &json!({"id": "child", "parentThreadId": "agent", "forkedFromId": "child"}),
        "codex",
        &local,
    )
    .unwrap();
    assert_eq!(row.fork_parent_id, None);
    assert_eq!(row.parent_conversation_id.as_deref(), Some("codex:agent"));

    let home = velune_test_support::TempRoot::new("codex-fork-header");
    let rollout = home.join("fork.jsonl");
    fs::write(
        &rollout,
        r#"{"type":"session_meta","payload":{"id":"child","forked_from_id":"immediate"}}
invalid transcript body"#,
    )
    .unwrap();
    let thread = json!({"id": "child", "path": rollout});
    assert_eq!(
        summary(&thread, "codex", &local)
            .unwrap()
            .fork_parent_id
            .as_deref(),
        Some("codex:immediate")
    );
    assert_eq!(
        summary(&json!({"id": "other", "path": rollout}), "codex", &local)
            .unwrap()
            .fork_parent_id,
        None
    );
}

#[test]
fn archive_index_requires_current_native_coverage() {
    use super::{UNIX_EPOCH, archive_index_covers_rollouts, fs, json};
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};

    let nonce = getrandom::u64().unwrap();
    let home = std::env::temp_dir().join(format!("velune-archive-index-{nonce}"));
    let archive = home.join("archived_sessions");
    fs::create_dir_all(&archive).unwrap();
    let renamed = archive.join("renamed.jsonl");
    let compressed = archive.join("migrated.jsonl.zst");
    let header = br#"{"type":"session_meta","payload":{"id":"source"}}"#;
    fs::write(&renamed, header).unwrap();
    fs::write(
        &compressed,
        compress_to_vec(header.as_slice(), CompressionLevel::Fastest),
    )
    .unwrap();
    let modified = [renamed, compressed]
        .into_iter()
        .map(|path| fs::metadata(path).unwrap().modified().unwrap())
        .max()
        .unwrap()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut threads = [json!({
        "id": "source", "historyMode": "paginated", "updatedAt": modified,
    })];
    let covered = archive_index_covers_rollouts(&home, &threads, |_, _| None);
    let unindexed = archive_index_covers_rollouts(&home, &[], |_, _| None);
    threads[0]["updatedAt"] = json!(modified - 1);
    let stale = archive_index_covers_rollouts(&home, &threads, |_, _| None);
    threads[0]["updatedAt"] = json!(modified);
    threads[0]["historyMode"] = json!("legacy");
    let legacy = archive_index_covers_rollouts(&home, &threads, |_, _| None);
    fs::remove_dir_all(home).unwrap();

    assert!(covered);
    assert!(!unindexed);
    assert!(!stale);
    assert!(!legacy);
}

#[cfg(unix)]
#[test]
fn exact_codex_child_history_reads_metadata_and_messages_in_one_process() {
    use std::{fs, os::unix::fs::PermissionsExt, time::Instant};

    let root = std::env::temp_dir().join(format!("velune-codex-child-read-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let binary = root.join("codex");
    fs::write(
            &binary,
            r#"#!/usr/bin/python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
def log(event):
    with (root / "calls").open("a") as f: f.write(event + "\n")
if "--version" in sys.argv:
    log("version")
    print("codex-cli 0.166.0")
    raise SystemExit(0)
assert sys.argv[1:] == ["app-server"]
log("app-server")
for line in sys.stdin:
    request = json.loads(line)
    method = request["method"]
    if "id" not in request:
        assert method == "initialized"
        continue
    log(method)
    if method == "initialize":
        result = {}
    elif method == "thread/read":
        params = request["params"]
        assert params["includeTurns"] is False
        result = {
            "thread": {"id": "child", "parentThreadId": "parent", "agentNickname": "Worker",
                       "historyMode": "paginated", "cwd": str(root), "createdAt": 1, "updatedAt": 2,
                       "path": str(root / "archived_sessions" / "child.jsonl")},
            "readState": {"revision": "child-receipt", "firstUnread": {"type": "threadStart"}},
        }
    elif method == "thread/items/list":
        assert request["params"]["threadId"] == "child"
        if "cursor" not in request["params"]:
            turns = json.loads(next(sys.stdin))
            log(turns["method"])
            assert turns["method"] == "thread/turns/list"
            assert turns["params"]["threadId"] == "child"
            # Reply in reverse order, only after both calls have arrived.
            print(json.dumps({"jsonrpc": "2.0", "id": turns["id"],
                              "result": {"data": [{"id": "turn", "status": "completed"}], "nextCursor": None}}), flush=True)
            result = {"data": [], "nextCursor": "second-page"}
        else:
            assert request["params"]["cursor"] == "second-page"
            result = {"data": [{"turnId": "turn", "item": {"type": "agentMessage", "id": "message", "text": "answer"}}], "nextCursor": None}
    else:
        raise AssertionError(method)
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
"#,
        )
        .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let config = crate::history::HistoryConfig {
        kind: crate::version::RuntimeKind::Codex166,
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.clone()),
        binary,
        node_binary: root.join("unused"),
        resources_directory: root.clone(),
        root: root.clone(),
        home: root.clone(),
    };
    let calls = root.join("calls");
    let started = Instant::now();
    let previous = crate::history::read_summary(&config, "runtime", "child")
        .unwrap()
        .unwrap();
    let (previous_summary, archived) = previous.as_ref();
    let previous_history = crate::history::read(&config, "runtime", "child").unwrap();
    let two_reads = started.elapsed();
    let trace = fs::read_to_string(&calls).unwrap();
    assert_eq!(
        trace.lines().filter(|line| *line == "app-server").count(),
        2
    );
    assert_eq!(
        trace.lines().filter(|line| *line == "thread/read").count(),
        2
    );
    assert!(*archived);
    fs::write(&calls, "").unwrap();

    let started = Instant::now();
    let combined = crate::history::read_codex_with_summary(&config, "runtime", "child").unwrap();
    let (summary, history) = combined.as_ref();
    let combined_read = started.elapsed();
    assert_eq!(
        fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        [
            "version",
            "app-server",
            "initialize",
            "thread/read",
            "thread/items/list",
            "thread/turns/list",
            "thread/items/list"
        ]
    );
    assert_eq!(summary, previous_summary);
    assert_eq!(
        summary.parent_conversation_id.as_deref(),
        Some("runtime:parent")
    );
    assert_eq!(summary.title, ConversationTitle::Native("Worker".into()));
    assert_eq!(summary.native_read_state, history.native_read_state);
    assert_eq!(history.native_id, "child");
    assert_eq!(history.messages, previous_history.messages);
    assert_eq!(history.messages.len(), 1);

    let expected_calls = fs::read_to_string(&calls).unwrap();
    fs::write(&calls, "").unwrap();
    let opened = crate::history::read_codex_history_page_observed(
        &config,
        "runtime",
        "child",
        &crate::history::HistoryPageRequest::Transcript { before: None },
        None,
    )
    .unwrap();
    let crate::history::HistoryPageRead::Loaded(page) = opened else {
        panic!("opening a child must reuse its exact reader");
    };
    assert_eq!(&page.summary, summary);
    assert_eq!(page.history.messages, history.messages);
    assert!(page.older_cursor.is_none());
    assert_eq!(fs::read_to_string(&calls).unwrap(), expected_calls);

    fs::write(&calls, "").unwrap();
    let failure = crate::history::read_codex_with_summary(&config, "runtime", "wrong-thread")
        .err()
        .expect("a different thread must not be opened");
    assert!(failure.full_message().contains("Codex 返回不同的原生会话"));
    assert_eq!(
        fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .collect::<Vec<_>>(),
        ["version", "app-server", "initialize", "thread/read"]
    );
    println!("synthetic Codex: two reads {two_reads:?}, combined {combined_read:?}");
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
fn assert_independent_tail(history: &History) {
    assert!(history.can_resume);
    assert_eq!(
        history
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>(),
        ["m40", "m41", "m50", "codex-turn-error-t6"]
    );
    assert_eq!(history.messages[0].timestamp_unix_ms, Some(40));
    assert_eq!(history.messages[3].timestamp_unix_ms, Some(60_000));
    let latest_records = &history.executions.records;
    assert_eq!(latest_records.len(), 3);
    assert_eq!(latest_records[0].outcome, Some(TurnOutcome::Completed));
    assert_eq!(latest_records[1].message_ids, ["m50"]);
    assert_eq!(latest_records[1].kind, ExecutionKind::Independent);
    assert_eq!(latest_records[2].message_ids, ["codex-turn-error-t6"]);
    assert_eq!(latest_records[2].outcome, Some(TurnOutcome::Failed));
}

#[cfg(unix)]
#[test]
fn codex_history_pages_keep_complete_user_intervals_and_failed_turns() {
    use std::os::unix::fs::PermissionsExt;

    let nonce = getrandom::u64().unwrap();
    let root = std::env::temp_dir().join(format!("velune-codex-window-{nonce}"));
    fs::create_dir_all(&root).unwrap();
    let binary = root.join("codex");
    fs::write(
        &binary,
        r#"#!/usr/bin/python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
if "--version" in sys.argv:
    print("codex-cli 0.166.0")
    raise SystemExit(0)

turns = [{"id": f"t{n}", "status": "completed"} for n in range(1, 7)]
turns[0].update(status="failed", error={"message": "first failure"}, completedAt=10)
turns[5].update(status="failed", error={"message": "last failure"}, completedAt=60)
def item(turn, n, kind, **fields):
    return {"turnId": turn, "startedAtMs": n, "item": {"id": f"m{n}", "type": kind, **fields}}
def user(turn, n):
    return item(turn, n, "userMessage", content=[{"type": "text", "text": "input"}])
items = {
    "t1": [],
    "t2": [user("t2", 20), item("t2", 21, "agentMessage", text="older reply")],
    "t3": [item("t3", 30, "contextCompaction")],
    "t4": [user("t4", 40), item("t4", 41, "agentMessage", text="newer reply")],
    "t5": [item("t5", 50, "agentMessage", text="input-free follow up")],
    "t6": [],
}
for line in sys.stdin:
    request = json.loads(line)
    if "id" not in request:
        continue
    method, params = request["method"], request["params"]
    with (root / "calls").open("a") as calls:
        calls.write(method + "\n")
    if method in ("initialize", "config/read"):
        result = {}
    elif method in ("thread/read", "thread/start", "thread/resume"):
        if method == "thread/read":
            assert params["includeTurns"] is False
        elif method == "thread/resume":
            assert params["excludeTurns"] is True
        thread_id = params.get("threadId", "main")
        metadata = {"id": thread_id, "historyMode": "paginated",
                    "name": "Native title", "path": str(root / "rollout.jsonl")}
        if thread_id == "legacy":
            metadata["historyMode"] = "legacy"
        if thread_id == "subagent":
            metadata["parentThreadId"] = "main"
        if thread_id == "active":
            metadata["status"] = {"type": "active", "activeFlags": []}
        result = {"thread": metadata, "readState": {"revision": "receipt", "firstUnread": None}}
    elif method == "turn/start":
        result = {"turn": {"id": "t4"}}
        print(json.dumps({"method":"item/completed","params":{"threadId":"main","turnId":"t4","item":items["t4"][0]["item"]}}), flush=True)
        usage = {"last":{"inputTokens":9,"outputTokens":4},"total":{"inputTokens":91,"outputTokens":21}}
        for _ in range(2):
            print(json.dumps({"method":"thread/tokenUsage/updated","params":{"threadId":"main","turnId":"t4","tokenUsage":usage}}), flush=True)
        print(json.dumps({"method":"turn/completed","params":{"threadId":"main","turn":turns[3]}}), flush=True)
    elif method == "thread/turns/list":
        assert params["threadId"] == "main"
        assert params["itemsView"] == "notLoaded"
        if params["sortDirection"] == "asc":
            result = {"data": turns, "nextCursor": None}
        else:
            assert params["limit"] == 1
            cursor = params["cursor"]
            if cursor == "opaque/repeat":
                result = {"data": [turns[5]], "nextCursor": cursor}
            elif cursor == "opaque/live":
                result = {"data": [{"id": "live", "status": "inProgress"}], "nextCursor": None}
            else:
                index = 5 if cursor is None else int(cursor.removeprefix("opaque/offset="))
                result = {"data": [turns[index]],
                          "nextCursor": f"opaque/offset={index - 1}" if index else None}
    elif method == "thread/items/list":
        assert params["threadId"] == "main"
        assert params["sortDirection"] == "asc"
        turn_id = params.get("turnId")
        if turn_id is None:
            result = {"data": [entry for entries in items.values() for entry in entries],
                      "nextCursor": None}
        else:
            entries = items[turn_id]
            cursor = params["cursor"]
            if turn_id == "t4" and cursor is None:
                result = {"data": entries[:1], "nextCursor": "t4/page=2"}
            elif turn_id == "t4":
                assert cursor == "t4/page=2"
                result = {"data": entries[1:], "nextCursor": None}
            else:
                assert cursor is None
                result = {"data": entries, "nextCursor": None}
    else:
        raise AssertionError(method)
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)
"#,
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        root.join("rollout.jsonl"),
        concat!(
            "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"t\\u0034\",\"model\":\"selected\"}}\n",
            "{\"type\":\"token_usage_record\",\"payload\":{\"turn_id\":\"t4\",\"usage\":{\"input_tokens\":9,\"output_tokens\":4},\"turn_token_usage\":{\"input_tokens\":22,\"output_tokens\":11}}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"model_context_window\":100}}}\n",
            "{\"type\":\"token_usage_record\",\"payload\":{\"turn_id\":\"t2\",\"turn_token_usage\":{\"input_tokens\":12}}}\n",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"model_context_window\":200}}}\n",
        ),
    )
    .unwrap();
    let config = crate::history::HistoryConfig {
        kind: crate::version::RuntimeKind::Codex166,
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.clone()),
        binary,
        node_binary: root.join("unused"),
        resources_directory: root.clone(),
        root: root.clone(),
        home: root.clone(),
    };
    let read_page =
        |id, before| crate::history::read_codex_history_page(&config, "runtime", id, before);
    let latest = read_page("main", None).unwrap().unwrap();
    let older = read_page("main", latest.older_cursor.as_deref())
        .unwrap()
        .unwrap();
    let oldest = read_page("main", older.older_cursor.as_deref())
        .unwrap()
        .unwrap();
    let full = crate::history::read_codex_with_summary(&config, "runtime", "main").unwrap();
    assert_eq!(latest.summary, full.0);
    assert_eq!(latest.history.native_read_state, full.1.native_read_state);
    assert_eq!(latest.older_cursor.as_deref(), Some("opaque/offset=2"));
    assert!(oldest.older_cursor.is_none());
    assert_independent_tail(&latest.history);
    assert!(!older.history.can_resume);
    assert!(!oldest.history.can_resume);
    let messages: Vec<_> = [&oldest, &older, &latest]
        .into_iter()
        .flat_map(|page| page.history.messages.iter())
        .collect();
    assert_eq!(messages, full.1.messages.iter().collect::<Vec<_>>());
    let executions: Vec<_> = [&oldest, &older, &latest]
        .into_iter()
        .flat_map(|page| page.history.executions.records.iter())
        .collect();
    assert_eq!(
        executions,
        full.1.executions.records.iter().collect::<Vec<_>>()
    );
    for ineligible in ["legacy", "subagent", "active"] {
        assert!(read_page(ineligible, None).unwrap().is_none());
    }
    assert!(read_page("main", Some("opaque/live")).unwrap().is_none());
    assert!(read_page("main", Some("opaque/repeat")).is_err());
    assert!(read_page("main", Some("")).is_err());
    let expected = latest.history.messages[0].turn_usage.as_ref().unwrap();
    assert_eq!(expected.input_tokens, Some(22));
    assert_eq!(expected.output_tokens, Some(11));
    assert_eq!(expected.context_tokens, Some(13));
    assert_eq!(expected.context_window, Some(100));

    use crate::execution::{ExecutionTarget, SshTarget};
    use crate::native::{NativeConfig, NativeKind, NativeSession};
    let ssh = root.join("ssh");
    fs::write(
        &ssh,
        "#!/bin/sh\nfor last do :; done\nexec /bin/sh -c \"$last\"\n",
    )
    .unwrap();
    fs::set_permissions(&ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let remote = ExecutionTarget::Ssh(SshTarget {
        binary: ssh,
        destination: "synthetic-guest".into(),
        port: None,
    });
    for execution in [ExecutionTarget::Local, remote] {
        let native_config = NativeConfig {
            execution: execution.clone(),
            kind: NativeKind::Codex166,
            binary: config.binary.clone(),
            node_binary: None,
            os_home: config.os_home.clone(),
            agent_dir: root.clone(),
            resources_directory: root.clone(),
            projection_directory: root.clone(),
            environment_settings: Default::default(),
            gateway: None,
            auto_compaction: None,
            mcp_servers: vec![],
            session_agents: vec![],
            session_resources: Default::default(),
        };
        let mut live = NativeSession::connect(native_config.clone()).unwrap();
        live.create(Some(&root), "runtime").unwrap();
        live.send(&crate::TurnInput {
            text: "input".into(),
            images: vec![],
            permission_mode: None,
            effort: None,
        })
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while live.turn_running() || live.usage_reads.pending() {
            assert!(
                std::time::Instant::now() < deadline,
                "usage turn did not settle"
            );
            live.poll().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(
            live.snapshot().unwrap().messages[0].turn_usage.as_ref(),
            Some(expected)
        );
        live.shutdown().unwrap();

        let mut reconnected = NativeSession::connect(native_config).unwrap();
        let previous_calls = fs::read_to_string(root.join("calls")).unwrap_or_default();
        reconnected
            .open(
                "main",
                Some(&root),
                "runtime",
                crate::native::NativeResumeContext::default(),
            )
            .unwrap();
        assert!(reconnected.snapshot().unwrap().messages.is_empty());
        let calls = fs::read_to_string(root.join("calls")).unwrap_or_default();
        let appended = calls.strip_prefix(&previous_calls).unwrap();
        assert!(appended.lines().any(|method| method == "thread/resume"));
        assert!(
            !appended.contains("thread/items/list") && !appended.contains("thread/turns/list"),
            "{appended}"
        );
        reconnected.shutdown().unwrap();

        let remote_config = crate::history::HistoryConfig {
            execution,
            ..config.clone()
        };
        let cold = crate::history::read_codex_history_page(&remote_config, "runtime", "main", None)
            .unwrap()
            .unwrap();
        assert_eq!(cold.history.messages[0].turn_usage.as_ref(), Some(expected));
        if !remote_config.execution.is_local() {
            use crate::history::{HistoryPageRead, read_codex_history_page_observed};
            let revision = cold.file_revision.as_deref().unwrap();
            let read = || {
                read_codex_history_page_observed(
                    &remote_config,
                    "runtime",
                    "main",
                    &crate::history::HistoryPageRequest::Browse { before: None },
                    Some(revision),
                )
            };
            let calls_path = root.join("calls");
            let previous_calls = fs::read_to_string(&calls_path).unwrap();
            assert!(matches!(read().unwrap(), HistoryPageRead::Unchanged));
            let calls = fs::read_to_string(&calls_path).unwrap();
            let appended = calls.strip_prefix(&previous_calls).unwrap();
            assert!(appended.lines().any(|method| method == "thread/read"));
            assert!(
                !appended.contains("thread/items/list") && !appended.contains("thread/turns/list"),
                "{appended}"
            );

            let rollout = root.join("rollout.jsonl");
            let content = fs::read_to_string(&rollout).unwrap();
            fs::write(&rollout, format!("{content}\n")).unwrap();
            let HistoryPageRead::Loaded(updated) = read().unwrap() else {
                panic!("expected a fresh page after the rollout changed");
            };
            assert_ne!(updated.file_revision.as_deref(), Some(revision));
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn rollout_turn_context_records_the_speed_variant_as_its_model() {
    let directory = std::env::temp_dir().join(format!("velune-rollout-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("rollout.jsonl");
    std::fs::write(
            &path,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"id\":\"synthetic\",\"model_provider\":\"openai\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"t1\",\"model\":\"gpt\",\"service_tier\":\"priority\"}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"t2\",\"model\":\"gpt\"}}\n",
            ),
        )
        .unwrap();
    let turns = super::rollout::read_lineage(
        &crate::execution::ExecutionTarget::Local,
        &json!({"path":path}),
        &[],
        None,
        false,
        |_| unreachable!(),
    );
    std::fs::remove_dir_all(&directory).ok();
    assert_eq!(
        turns["t1"].settings.model.as_deref(),
        Some(&velune_conversation::model_variant::codex_speed_model("gpt", "priority")[..])
    );
    assert_eq!(turns["t2"].settings.model.as_deref(), Some("gpt"));
    assert_eq!(
        turns["t1"].settings.model_selection,
        Some(crate::conversation::ModelSelection::Native {
            provider_id: Some("openai".into()),
            model_id: velune_conversation::model_variant::codex_speed_model("gpt", "priority"),
        })
    );
    assert_eq!(
        turns["t2"].settings.model_provider.as_deref(),
        Some("openai")
    );
}
#[test]
fn thread_names_preserve_native_agent_identity_without_a_preview() {
    let thread = json!({"id":"child","name":"人工名称","agentNickname":"Kepler","agentRole":"explorer","preview":"任务首句"});
    assert_eq!(
        thread_title(&thread),
        ConversationTitle::Native("人工名称".into())
    );
    let mut thread = thread;
    thread["name"] = Value::Null;
    thread["preview"] = json!("");
    assert_eq!(
        summary(
            &thread,
            "runtime",
            &crate::execution::ExecutionTarget::Local
        )
        .unwrap()
        .title,
        ConversationTitle::Native("Kepler".into())
    );
    thread["agentNickname"] = json!("  ");
    assert_eq!(
        thread_title(&thread),
        ConversationTitle::Native("explorer".into())
    );
    thread["preview"] = json!("任务首句");
    assert_eq!(
        thread_title(&thread),
        ConversationTitle::FirstMessage("任务首句".into())
    );
}

#[test]
fn legacy_history_uses_loaded_native_turns_and_keeps_branch_identity() {
    let mut thread = serde_json::json!({"id":"synthetic","historyMode":"legacy","turns":[
        {"id":"turn","status":"completed","items":[{"type":"userMessage","id":"message","content":[{"type":"text","text":"synthetic"}]}]}
    ]});
    let (items, turns) = super::legacy_history(&mut thread, "synthetic").unwrap();
    assert_eq!(items[0]["turnId"], "turn");
    assert_eq!(items[0]["item"]["id"], "message");
    assert_eq!(turns.len(), 1);
    assert!(super::legacy_history(&mut thread, "another").is_err());
}

use super::*;

#[test]
fn automatic_compaction_does_not_turn_user_failure_into_maintenance() {
    let items = vec![
        json!({"turnId":"user-turn","item":{"id":"prompt","type":"userMessage","content":[{"type":"text","text":"question"}]}}),
        json!({"turnId":"user-turn","item":{"id":"compact","type":"contextCompaction"}}),
    ];
    let turns =
        vec![json!({"id":"user-turn","status":"failed","error":{"message":"answer failed"}})];
    let (messages, _executions) =
        project_history(&items, &turns, &HashMap::new(), "runtime").unwrap();
    assert!(messages.iter().any(|message| message.blocks
        == vec![MessageBlock::ContextCompaction {
            text: "上下文已压缩".into()
        }]));
    assert!(messages.iter().any(|message| message.blocks.iter().any(
            |block| matches!(block, MessageBlock::RuntimeFailure { detail: text, .. } if text.contains("answer failed"))
        )));
}

#[test]
fn input_free_turn_usage_stays_with_preceding_user_without_changing_settings() {
    let items = vec![
        json!({"turnId":"first","item":{"id":"u1","type":"userMessage","content":[{"type":"text","text":"original"}]}}),
        json!({"turnId":"resume","item":{"id":"a1","type":"agentMessage","text":"resumed"}}),
        json!({"turnId":"next","item":{"id":"u2","type":"userMessage","content":[{"type":"text","text":"next"}]}}),
        json!({"turnId":"maintenance","item":{"id":"compact","type":"contextCompaction"}}),
    ];
    let native = vec![
        json!({"id":"first","status":"interrupted"}),
        json!({"id":"resume","status":"completed"}),
        json!({"id":"next","status":"interrupted"}),
        json!({"id":"maintenance","status":"completed"}),
    ];
    let records = [
        ("first", 2, "original"),
        ("resume", 3, "resumed"),
        ("next", 7, "next"),
    ]
    .into_iter()
    .map(|(id, tokens, model)| {
        (
            id.to_owned(),
            RolloutTurn {
                settings: TurnSettings {
                    model: Some(model.into()),
                    ..Default::default()
                },
                usage: Some(TurnUsage {
                    input_tokens: Some(tokens),
                    context_tokens: Some(tokens),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    })
    .collect();
    let (messages, executions) = project_history(&items, &native, &records, "runtime").unwrap();
    assert_eq!(messages.len(), 4);
    assert_eq!(
        executions.record(&messages[0].id).unwrap().outcome,
        Some(TurnOutcome::Completed)
    );
    assert_eq!(
        executions.record(&messages[2].id).unwrap().outcome,
        Some(TurnOutcome::Cancelled)
    );
    assert_eq!(
        messages[0].turn_settings.as_ref().unwrap().model.as_deref(),
        Some("original")
    );
    assert_eq!(
        messages[0].turn_usage.as_ref().unwrap().input_tokens,
        Some(5)
    );
    assert_eq!(
        messages[0].turn_usage.as_ref().unwrap().context_tokens,
        Some(3)
    );
    assert_eq!(
        messages[2].turn_settings.as_ref().unwrap().model.as_deref(),
        Some("next")
    );
    assert_eq!(
        messages[2].turn_usage.as_ref().unwrap().input_tokens,
        Some(7)
    );
}

#[test]
fn history_keeps_failures_between_turns_even_without_visible_items() {
    let items = vec![
        json!({"turnId":"failed","startedAtMs":1000,"item":{
                "id":"user","type":"userMessage","content":[{"type":"text","text":"question"}]}}),
        json!({"turnId":"failed","item":{"id":"hidden","type":"reasoning","summary":[]}}),
        json!({"turnId":"ok","completedAtMs":3000,"item":{
                "id":"answer","type":"agentMessage","text":"answer"}}),
    ];
    let turns = vec![
        json!({"id":"empty-first","status":"failed","error":null}),
        json!({"id":"failed","status":"failed","error":{"message":"capacity"}}),
        json!({"id":"empty-middle","status":"failed","error":{"message":"network"}}),
        json!({"id":"ok","status":"completed","error":null}),
        json!({"id":"empty-last","status":"failed","error":{"message":"quota"}}),
    ];
    let (messages, _executions) =
        project_history(&items, &turns, &HashMap::new(), "runtime").unwrap();
    assert_eq!(
        messages.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec![
            "codex-turn-error-empty-first",
            "user",
            "codex-turn-error-failed",
            "codex-turn-error-empty-middle",
            "answer",
            "codex-turn-error-empty-last",
        ]
    );
    assert_eq!(messages[1].timestamp_unix_ms, Some(1000));
    assert_eq!(messages[1].branch_point.as_deref(), Some("failed"));
    assert_eq!(messages[4].timestamp_unix_ms, Some(3000));
    let MessageBlock::RuntimeFailure { detail: text, .. } = &messages[0].blocks[0] else {
        panic!()
    };
    assert!(text.contains("上游未提供错误详情"));
    let empty = project_history(&[], &turns[..1], &HashMap::new(), "runtime").unwrap();
    assert_eq!(empty.0.len(), 1);
}

#[test]
fn rollout_usage_counts_replayed_cache_once() {
    let event = serde_json::json!({
        "type": "event_msg",
        "payload": {"type": "token_count", "info": {"total_token_usage": {
            "input_tokens": 2_224_883, "cached_input_tokens": 2_172_208,
            "output_tokens": 3_955, "reasoning_output_tokens": 0
        }}}
    });
    let usage = codex_usage(&event["payload"]["info"]["total_token_usage"], ROLLOUT_KEYS);
    let read = usage.known_cache_read().unwrap();
    assert_eq!(read, 2_172_208);
    assert_eq!(
        usage.inclusive_input().unwrap() - read + usage.output_tokens.unwrap(),
        56_630
    );
}

mod lineage;
mod turns;
