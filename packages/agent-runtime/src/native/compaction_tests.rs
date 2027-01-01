use super::*;
use std::os::unix::fs::PermissionsExt;

fn connect(root: &Path) -> NativeSession {
    let binary = root.join("codex");
    std::fs::write(
        &binary,
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 'codex-cli 0.166.0'; exit 0; fi
if [ -f "$CODEX_HOME/fail-initialize" ]; then exit 1; fi
while IFS= read -r line; do
  case "$line" in
*'"id":'*) printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/{"id":\1,"result":{}}/p' ;;
  esac
done
"#,
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    NativeSession::connect(NativeConfig {
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.to_path_buf()),
        kind: NativeKind::Codex166,
        binary,
        node_binary: None,
        agent_dir: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
        projection_directory: root.to_path_buf(),
        gateway: None,
        auto_compaction: None,
        mcp_servers: vec![],
        session_agents: vec![],
        session_resources: Default::default(),
    })
    .unwrap()
}

#[test]
fn codex_live_usage_keeps_the_first_request_counts_and_sums_the_rest() {
    let root = velune_test_support::TempRoot::new("codex-usage");
    let mut session = connect(root.path());
    let messages = serde_json::from_value(json!([
        {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"hello"}]}
    ]))
    .unwrap();
    session.replace_snapshot("synthetic", Some(root.path()), "codex", messages);
    session.turn_id = Some("turn".into());
    let snapshot = session.snapshot.as_mut().unwrap();
    snapshot.executions.begin(ExecutionKind::UserTurn, false);
    snapshot.executions.attach("user");

    for (input, cached, output, reasoning) in [(16, 0, 8, 0), (30, 4, 9, 2)] {
        session.codex_handle_record(json!({"method":"thread/tokenUsage/updated","params":{
            "turnId":"turn","tokenUsage":{
                "last":{"inputTokens":input,"cachedInputTokens":cached,"outputTokens":output,"reasoningOutputTokens":reasoning},
                "modelContextWindow":200
            }
        }})).unwrap();
    }
    session
        .codex_handle_record(json!({"method":"turn/completed","params":{
            "turn":{"id":"turn","status":"completed"}
        }}))
        .unwrap();
    wait_for_turn_usage(&mut session);
    let usage = session.snapshot().unwrap().messages[0]
        .turn_usage
        .clone()
        .unwrap();
    assert_eq!(usage.input_tokens, Some(46));
    assert_eq!(usage.cache_read_tokens, Some(4));
    assert_eq!(usage.cache_write_tokens, None);
    assert_eq!(usage.output_tokens, Some(17));
    assert_eq!(usage.reasoning_tokens, Some(2));
    assert_eq!(usage.context_tokens, Some(39));
    assert_eq!(usage.context_window, Some(200));
    session.shutdown().unwrap();
}

#[test]
fn compaction_connection_failures_preserve_reply_and_confirmed_success() {
    for phase in ["prepare", "pending", "completed"] {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let root =
            std::env::temp_dir().join(format!("velune-compact-{:x}", u64::from_le_bytes(nonce)));
        std::fs::create_dir(&root).unwrap();
        let mut session = connect(&root);
        let messages = serde_json::from_value(json!([
                {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"hello"}]},
                {"id":"answer","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"done"}]}
            ])).unwrap();
        session.replace_snapshot("synthetic", Some(&root), "codex", messages);
        if phase == "prepare" {
            session.restart_required = true;
            std::fs::write(root.join("fail-initialize"), "synthetic").unwrap();
            assert!(session.compact().is_err());
        } else {
            session.compact().unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while session.codex.compaction_start.is_some() {
                session.rpc.wait_for_poll(deadline).unwrap();
                session.poll().unwrap();
                assert!(
                    std::time::Instant::now() < deadline,
                    "compaction ACK missing"
                );
            }
            session.snapshot.as_mut().unwrap().messages[0].turn_usage = Some(TurnUsage {
                input_tokens: Some(90),
                context_tokens: Some(100),
                ..Default::default()
            });
            session.turn_id = Some("maintenance".into());
            session.codex_handle_record(json!({"method":"thread/tokenUsage/updated","params":{
                    "turnId":"maintenance","tokenUsage":{"last":{"inputTokens":10,"outputTokens":5},"modelContextWindow":200}
                }})).unwrap();
            let usage = session.snapshot.as_ref().unwrap().messages[0]
                .turn_usage
                .as_ref()
                .unwrap();
            assert_eq!(usage.context_tokens, Some(15));
            assert_eq!(usage.input_tokens, Some(90));
            session.codex_handle_record(json!({"method":if phase == "completed" {"item/completed"} else {"item/started"},
                    "params":{"item":{"id":"compact","type":"contextCompaction"}}})).unwrap();
            let question = super::codex_questions::project(&json!({"type":"agentMessage","id":"ask-output","questions":[{"title":"Question","options":["A","B"]}]}), "codex:thread", Some("maintenance"), false).unwrap();
            session
                .snapshot
                .as_mut()
                .unwrap()
                .pending_interactions
                .push(question);
            session.sub_agents.insert("codex:child".into());
            session.codex_handle_record(json!({"id":78,"method":"item/tool/requestUserInput","params":{"threadId":"child","turnId":"child-turn","questions":[{"id":"q","question":"Child RPC","options":null,"isOther":true}]}})).unwrap();
            let child_request = session
                .snapshot()
                .unwrap()
                .pending_interactions
                .last()
                .unwrap()
                .id
                .clone();
            assert!(session.interactions[&child_request].background);
            session
                .reply(
                    &child_request,
                    RuntimeInteractionReply::Answers {
                        answers: vec![InteractionAnswer {
                            question_id: "q".into(),
                            values: vec!["child answer".into()],
                        }],
                    },
                )
                .unwrap();
            assert!(!session.interactions.contains_key(&child_request));
            assert_eq!(session.snapshot().unwrap().pending_interactions.len(), 1);
            session.codex_handle_record(json!({"id":77,"method":"item/tool/requestUserInput","params":{"threadId":"synthetic","turnId":"maintenance","isBlocking":false,"questions":[{"id":"q","question":"Native RPC","options":null}]}})).unwrap();
            assert_eq!(session.snapshot().unwrap().pending_interactions.len(), 2);
            session.fail_connection("test");
            let pending = &session.snapshot().unwrap().pending_interactions;
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].id, "codex-async:ask-output");
        }
        assert!(!session.compacting);
        let snapshot = session.snapshot().unwrap();
        assert_eq!(snapshot.run_state, RunState::Failed);
        assert!(snapshot.messages.iter().all(|message| message.completed));
        assert!(
            matches!(&snapshot.messages.last().unwrap().blocks[0], MessageBlock::ContextCompaction { text } if text.contains("连接"))
        );
        if phase == "completed" {
            let confirmed = snapshot
                .messages
                .iter()
                .find(|message| message.id == "compact")
                .unwrap();
            assert!(
                matches!(&confirmed.blocks[0], MessageBlock::ContextCompaction { text } if text == "上下文已压缩")
            );
        }
        let mut transcript = crate::transcript::TranscriptProjection::default();
        transcript.apply(crate::transcript::TranscriptEvent::Replace {
            messages: &snapshot.messages,
            executions: &snapshot.executions,
        });
        assert_eq!(
            transcript.turns()[0]
                .last_reply()
                .map(|reply| reply.message_id.as_str()),
            Some("answer")
        );
        drop(session);
        std::fs::remove_dir_all(root).unwrap();
    }
}

pub(super) fn wait_for_turn_usage(session: &mut NativeSession) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while session.usage_reads.pending() {
        assert!(std::time::Instant::now() < deadline, "usage did not settle");
        session.poll().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn terminal_projection_is_deliverable_while_its_usage_read_is_blocked() {
    use crate::transcript::{TranscriptEvent, TranscriptProjection};
    use std::sync::mpsc;

    let root = velune_test_support::TempRoot::new("gated-usage");
    let mut session = connect(root.path());
    session.replace_snapshot("synthetic", Some(root.path()), "runtime", Vec::new());
    let user = |id: &str| -> Message {
        serde_json::from_value(json!({"id":id,"role":"user","completed":true,
            "blocks":[{"kind":"text","text":"prompt"}]}))
        .unwrap()
    };
    session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::UserTurn, false);
    session.message(user("first"));
    session.turn_id = Some("turn".into());
    session.running();

    let (ready, started) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    session.enqueue_turn_usage(
        "first".into(),
        super::turn_usage::UsageUpdate::Replace,
        move || {
            ready.send(()).unwrap();
            blocked
                .recv_timeout(std::time::Duration::from_secs(5))
                .ok()?;
            Some(TurnUsage {
                output_tokens: Some(42),
                ..Default::default()
            })
        },
    );
    session
        .codex_handle_record(json!({"method":"turn/completed","params":{
            "turn":{"id":"turn","status":"completed"}
        }}))
        .unwrap();
    let mut transcript = TranscriptProjection::default();
    transcript.apply(TranscriptEvent::ReplaceSnapshot(
        session.snapshot().unwrap(),
    ));
    let before = transcript.turns();
    assert_eq!(before[0].outcome, Some(TurnOutcome::Completed));
    assert!(!before[0].is_running);
    assert!(before[0].usage.is_none());

    session.poll().unwrap();
    started
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    session.poll().unwrap();
    assert!(!session.turn_running());
    assert!(
        !session.has_pending_metadata(),
        "usage must not keep the native execution busy"
    );
    assert!(session.snapshot().unwrap().messages[0].turn_usage.is_none());
    let revision = session.snapshot().unwrap().revision;
    session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::UserTurn, false);
    session.message(user("next"));
    release.send(()).unwrap();
    wait_for_turn_usage(&mut session);
    let snapshot = session.snapshot().unwrap();
    assert!(snapshot.revision > revision);
    transcript.apply(TranscriptEvent::ReplaceSnapshot(snapshot));
    let turns = transcript.turns();
    assert_eq!(turns[0].id, before[0].id);
    assert_eq!(turns[0].outcome, before[0].outcome);
    assert_eq!(turns[0].usage.as_ref().unwrap().output_tokens, Some(42));
    assert!(turns[1].usage.is_none());
}
