use super::*;
use std::{
    fs,
    io::{BufWriter, Write},
    time::Instant,
};
use velune_test_support::TempRoot;

const ID: &str = "00000000-0000-4000-8000-000000000001";
const PROMPT: &str = "current-prompt";
const REPLY: &str = "current-reply";

fn size_fixture(root: &TempRoot, kind: NativeKind, bytes: usize) -> u64 {
    let path = match kind {
        NativeKind::ClaudeCode => root.dir("projects").join(format!("{ID}.jsonl")),
        NativeKind::DeepSeek => root.dir(format!("sessions/{ID}")).join("session.jsonl"),
        NativeKind::Codex166 => root.join("rollout.jsonl"),
    };
    let mut file = BufWriter::new(fs::File::create(&path).unwrap());
    let payload = "x".repeat(64 * 1024);
    let filler = match kind {
        NativeKind::ClaudeCode => json!({"type":"progress","data":payload}),
        NativeKind::DeepSeek => json!({"type":"request/header","data":{"payload":payload}}),
        NativeKind::Codex166 => {
            json!({"type":"event_msg","payload":{"type":"agent_message","message":payload}})
        }
    };
    if kind == NativeKind::DeepSeek {
        writeln!(
            file,
            "{}",
            json!({"type":"session","id":ID,"version":0,"cwd":root.path()})
        )
        .unwrap();
    }
    let line = filler.to_string();
    for _ in 0..bytes.div_ceil(line.len() + 1) {
        writeln!(file, "{line}").unwrap();
    }
    let records = match kind {
        NativeKind::ClaudeCode => vec![
            json!({"type":"user","uuid":PROMPT,"parentUuid":null,"message":{"content":"question"}}),
            json!({"type":"assistant","uuid":"native-reply","parentUuid":PROMPT,"message":{"id":REPLY,
                "content":"reply","model":"synthetic","stop_reason":"end_turn",
                "usage":{"input_tokens":10,"output_tokens":4,"cache_read_input_tokens":2,"cache_creation_input_tokens":0}}}),
        ],
        NativeKind::DeepSeek => vec![
            json!({"type":"turn/start","data":{"turn":1}}),
            json!({"type":"user/message","data":{"id":PROMPT,"content":[{"type":"text","text":"question"}]}}),
            json!({"type":"assistant/message","data":{"turn":1,"step":0,
                "message":{"id":REPLY,"content":[{"type":"text","text":"reply"}]},
                "usage":{"inputTokens":10,"outputTokens":4,"cacheReadTokens":2,"cacheWriteTokens":0}}}),
            json!({"type":"turn/end","data":{"turn":1,"reason":{"kind":"completed"}}}),
        ],
        NativeKind::Codex166 => vec![
            json!({"type":"token_usage_record","payload":{"turn_id":"turn","usage":{"input_tokens":12,"output_tokens":4},
                "turn_token_usage":{"input_tokens":12,"output_tokens":4,"cached_input_tokens":2,"cache_write_input_tokens":0}}}),
            json!({"type":"event_msg","payload":{"type":"token_count","info":{"model_context_window":1000}}}),
        ],
    };
    for record in records {
        writeln!(file, "{record}").unwrap();
    }
    file.flush().unwrap();
    path.metadata().unwrap().len()
}

fn bench_session(root: &TempRoot, kind: NativeKind, node: &Path, support: &Path) -> NativeSession {
    let peer = root.executable("peer.py", r#"#!/usr/bin/python3
import json, pathlib, sys
for line in sys.stdin:
    r=json.loads(line)
    if "id" not in r: continue
    path=pathlib.Path(__file__).parent/"rollout.jsonl"
    result={"thread":{"id":"00000000-0000-4000-8000-000000000001","path":str(path),"name":"synthetic"}}
    print(json.dumps({"id":r["id"],"result":result}),flush=True)
"#);
    let config = NativeConfig {
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.to_path_buf()),
        kind,
        binary: peer.clone(),
        node_binary: (kind == NativeKind::DeepSeek).then(|| node.to_owned()),
        agent_dir: root.to_path_buf(),
        resources_directory: support.to_owned(),
        projection_directory: root.to_path_buf(),
        gateway: None,
        auto_compaction: None,
        mcp_servers: vec![],
        session_agents: vec![],
        session_resources: Default::default(),
    };
    let rpc = rpc::RpcClient::spawn_at(
        velune_process::command(peer),
        &config.execution,
        Some(root.path()),
    )
    .unwrap();
    let mcp = crate::mcp::Prepared::new(&[], &config.execution, Some(root.path())).unwrap();
    let mut session =
        NativeSession::with_rpc(config, root.to_path_buf(), rpc, false, None, mcp).unwrap();
    if kind == NativeKind::Codex166 {
        session
            .codex_create(Some(root.path()), "synthetic", None)
            .unwrap();
    } else {
        session.replace_snapshot(ID, Some(root.path()), "synthetic", vec![]);
    }
    if kind == NativeKind::ClaudeCode {
        session.claude_replay_user_input(PROMPT, &json!([{"type":"text","text":"question"}]), None);
    } else {
        session.turn_id = Some("turn".into());
        session
            .snapshot
            .as_mut()
            .unwrap()
            .executions
            .begin(ExecutionKind::UserTurn, false);
        session.message(
            serde_json::from_value(json!({"id":PROMPT,"role":"user","completed":true,
            "blocks":[{"kind":"text","text":"question"}]}))
            .unwrap(),
        );
        session.running();
    }
    if kind == NativeKind::DeepSeek {
        session
            .dsh_receive_record(Retained::from_parts(
                json!({"method":"session/update","params":{
            "sessionId":ID,"update":{"sessionUpdate":"agent_message_chunk","messageId":REPLY,
            "content":{"type":"text","text":"reply"}}}}),
                Default::default(),
            ))
            .unwrap();
    }
    if kind == NativeKind::ClaudeCode {
        session.claude_handle_record(json!({"type":"result","subtype":"success","user_message_uuid":PROMPT,"usage":{
            "input_tokens":10,"output_tokens":4,"cache_read_input_tokens":2,"cache_creation_input_tokens":0}})).unwrap();
    }
    session
}

#[test]
#[ignore = "release benchmark requiring VELUNE_TEST_NODE_BINARY and VELUNE_TEST_RUNTIME_SUPPORT"]
fn turn_usage_completion_latency() {
    use crate::transcript::{TranscriptEvent, TranscriptProjection};
    let node = PathBuf::from(std::env::var_os("VELUNE_TEST_NODE_BINARY").unwrap());
    let support = PathBuf::from(std::env::var_os("VELUNE_TEST_RUNTIME_SUPPORT").unwrap());
    let verify_backfill = std::env::var_os("VELUNE_TEST_USAGE_BACKFILL").is_some();
    for (kind, name) in [
        (NativeKind::ClaudeCode, "Claude"),
        (NativeKind::DeepSeek, "DeepSeek"),
        (NativeKind::Codex166, "Codex"),
    ] {
        for size in [10, 100] {
            let root = TempRoot::new("turn-usage-latency");
            let bytes = size_fixture(&root, kind, size * 1024 * 1024);
            let mut samples = Vec::new();
            let mut backfill_samples = Vec::new();
            for index in 0..8 {
                let mut session = bench_session(&root, kind, &node, &support);
                let frame = match kind {
                    NativeKind::ClaudeCode => {
                        json!({"type":"system","subtype":"session_state_changed","state":"idle"})
                    }
                    NativeKind::DeepSeek => json!({"result":{"stopReason":"end_turn"}}),
                    NativeKind::Codex166 => {
                        json!({"method":"turn/completed","params":{"turn":{"id":"turn","status":"completed"}}})
                    }
                };
                let start = Instant::now();
                match kind {
                    NativeKind::ClaudeCode => session.claude_handle_record(frame).unwrap(),
                    NativeKind::DeepSeek => session.dsh_prompt_completed(&frame).unwrap(),
                    NativeKind::Codex166 => session.codex_handle_record(frame).unwrap(),
                }
                let mut projection = TranscriptProjection::default();
                projection.apply(TranscriptEvent::ReplaceSnapshot(
                    session.snapshot().unwrap(),
                ));
                let turns = projection.turns();
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(turns[0].outcome, Some(TurnOutcome::Completed));
                assert!(!turns[0].is_running);
                if index != 0 {
                    samples.push(elapsed);
                }
                if verify_backfill {
                    assert!(turns[0].usage.is_none());
                    let deadline = Instant::now() + std::time::Duration::from_secs(10);
                    while session.usage_reads.pending() {
                        assert!(Instant::now() < deadline, "usage did not settle");
                        session.poll().unwrap();
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    let usage = session.snapshot().unwrap().messages[0]
                        .turn_usage
                        .as_ref()
                        .unwrap();
                    assert_eq!(usage.input_tokens, Some(12));
                    assert_eq!(usage.output_tokens, Some(4));
                    if index != 0 {
                        backfill_samples.push(start.elapsed().as_secs_f64() * 1000.0);
                    }
                }
                session.shutdown().unwrap();
            }
            samples.sort_by(f64::total_cmp);
            println!(
                "usage_latency,{name},{bytes},{:.3},{:.3},{samples:?}",
                samples[3], samples[6]
            );
            if verify_backfill {
                backfill_samples.sort_by(f64::total_cmp);
                println!(
                    "usage_backfill,{name},{bytes},{:.3},{:.3},{backfill_samples:?}",
                    backfill_samples[3], backfill_samples[6]
                );
            }
        }
    }
}
