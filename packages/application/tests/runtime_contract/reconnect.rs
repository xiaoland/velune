use super::*;
use velune_application::DeliveredBlock;

const OUTPUT: &str = "partial output";
const CONTINUE: &str = "explicit continuation";

#[derive(Clone, Copy)]
pub(super) enum Reconnect {
    Local {
        partial: fn(&mut Peer, &Value),
        resume: Option<fn(&Peer, &Value)>,
        reopen: bool,
    },
    Cloud(fn()),
}

fn has_output(s: &DeliveredSnapshot) -> bool {
    let continuation = s.transcript_turns.get(1);
    s.messages
        .iter()
        .take_while(|message| continuation.is_none_or(|turn| message.id != turn.user_message_id))
        .flat_map(|m| &m.blocks)
        .any(|block| matches!(block, DeliveredBlock::Text { text } if text == OUTPUT))
}

fn reopen_with_output(peer: &Peer) {
    let Response::OpenConversation(opened) = peer
        .execute(Command::OpenConversation {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: peer.id.clone(),
        })
        .unwrap()
    else {
        panic!("open response")
    };
    let snapshot = opened.snapshot.unwrap();
    assert!(has_output(&snapshot), "C12 reopen lost prior output");
    assert!(
        snapshot.actions.can_send,
        "C12 reopen left the same native source unsendable: {:?}",
        snapshot.actions
    );
}

fn disconnect(
    runtime: &Runtime,
    partial: fn(&mut Peer, &Value),
) -> (Peer<'_>, Value, String, DeliveredSnapshot) {
    let mut peer = Peer::new(runtime);
    let first = peer.start_turn("interrupted input");
    partial(&mut peer, &first);
    peer.snapshot_when("partial output arrived", has_output);
    let head = peer.queue("unresolved input");
    let reap = (runtime.kind == velune_application::conversation::RuntimeKind::Pi).then(|| {
        velune_agent_runtime::gate_process_reap_for_test(first["pid"].as_u64().unwrap() as u32)
    });
    peer.disconnect();
    if let Some((entered, _)) = &reap {
        entered.recv_timeout(LIMIT).expect("Pi cleanup entered");
    }

    let lost = peer.after_disconnect("disconnected turn settled", first_turn_ended);
    assert!(has_output(&lost), "C12 lost received output");
    assert_eq!(
        lost.transcript_turns[0].outcome, None,
        "C12 missing terminal must remain unknown"
    );
    assert!(
        lost.follow_up.paused.is_some(),
        "C12 local queue must pause"
    );
    assert_eq!(queue_ids(&lost), [head.as_str()]);
    let lost = if let Some((_, release)) = reap {
        // A stopped turn and a released native connection are separate facts.
        assert!(!lost.actions.can_send);
        assert_eq!(lost.follow_up.waiting, Some(QueueWait::Control));
        drop(release);
        peer.snapshot_when("Pi connection cleanup settled", |snapshot| {
            snapshot.follow_up.waiting != Some(QueueWait::Control)
        })
    } else {
        lost
    };
    (peer, first, head, lost)
}

pub(super) fn reconnect(runtime: &Runtime) {
    let (partial, resume, reopen) = match runtime.reconnect {
        Reconnect::Local {
            partial,
            resume,
            reopen,
        } => (partial, resume, reopen),
        Reconnect::Cloud(scenario) => return scenario(),
    };
    let (mut peer, first, head, lost) = disconnect(runtime, partial);

    if let Some(resume) = resume {
        if reopen {
            reopen_with_output(&peer);
        } else {
            // The turn can settle one snapshot before the dead connection is released.
            peer.snapshot_when("disconnected conversation can continue", |s| {
                s.actions.can_send
            });
        }
        let next = peer.start_turn(CONTINUE);
        assert_ne!(next["pid"], first["pid"]);
        resume(&peer, &next);
        peer.signal(Signal::Completed, &next);
        let resumed = peer.snapshot_when("explicit continuation ended", |s| {
            s.transcript_turns.len() == 2 && !s.transcript_turns[1].is_running
        });
        assert_eq!(resumed.conversation.id, peer.id);
        assert_eq!(history::texts(&resumed), ["interrupted input", CONTINUE]);
        assert!(
            has_output(&resumed),
            "C12 reconnect lost prior output: {:?}",
            resumed.messages
        );
        assert_eq!(queue_ids(&resumed), [head.as_str()]);
        if reopen {
            if runtime.kind == velune_conversation::RuntimeKind::ClaudeCode {
                peer.claude_idle_retained();
            } else {
                (runtime.finish)(&mut peer);
            }
            reopen_with_output(&peer);
        }
    } else {
        assert!(!lost.actions.can_send);
        let before = peer.writes();
        let failure = response(peer.send(CONTINUE))
            .err()
            .expect("read-only conversation must reject continuation");
        assert!(
            failure.message.contains("原生上下文不可用") && failure.message.contains("未自动重发"),
            "{failure:?}"
        );
        assert_eq!(peer.writes(), before);
        assert_eq!(peer.snapshot().unwrap().message_ids, lost.message_ids);
    }
    if resume.is_some() {
        peer.done_retained();
    } else {
        peer.done();
    }
    let prompts = peer.requests(runtime.prompt);
    assert_eq!(prompts.len(), 1 + usize::from(resume.is_some()));
}

fn native_id<'a>(peer: &'a Peer<'_>) -> &'a str {
    peer.id.split_once(':').unwrap().1
}

pub(super) const CODEX_RECOVERY: Reconnect = Reconnect::Local {
    reopen: false,
    partial: |p, r| {
        p.native(json!({"method":"item/agentMessage/delta","params":{
            "threadId":r["params"]["threadId"],"turnId":format!("turn-{}",r["id"]),
            "itemId":"partial","delta":OUTPUT}}));
    },
    resume: Some(|p, r| {
        let resumed = p.requests("thread/resume");
        let [resumed] = resumed.as_slice() else {
            panic!("expected one native resume: {resumed:?}")
        };
        assert_eq!(resumed["params"]["threadId"], native_id(p));
        assert_eq!(r["params"]["threadId"], native_id(p));
        assert_eq!(resumed["pid"], r["pid"]);
    }),
};

fn acp_resume(p: &Peer, r: &Value, method: &str) {
    let resumed = p.requests(method);
    let [resumed] = resumed.as_slice() else {
        panic!("expected one {method}: {resumed:?}")
    };
    assert_eq!(resumed["params"]["sessionId"], native_id(p));
    assert_eq!(r["params"]["sessionId"], native_id(p));
    assert_eq!(resumed["pid"], r["pid"]);
}

fn acp_partial(_: &mut Peer, _: &Value) {
    // The first chunk is also ACP's prompt acceptance evidence.
}

pub(super) const ACP_RESUME: Reconnect = Reconnect::Local {
    reopen: false,
    partial: acp_partial,
    resume: Some(|p, r| acp_resume(p, r, "session/resume")),
};

fn acp_capabilities(cwd: &std::path::Path, resume: bool, load: bool) -> Value {
    let mut fixture = (ACP.fixture)(cwd);
    let capabilities = &mut fixture["bootstrap"]["initialize"]["agentCapabilities"];
    capabilities["loadSession"] = json!(load);
    if !resume {
        capabilities["sessionCapabilities"]
            .as_object_mut()
            .unwrap()
            .remove("resume");
    }
    fixture
}

#[test]
fn acp_c12_resume_only() {
    reconnect(&Runtime {
        fixture: |cwd| acp_capabilities(cwd, true, false),
        ..ACP
    });
}

fn load_only_runtime(partial: fn(&mut Peer, &Value)) -> Runtime {
    Runtime {
        fixture: |cwd| acp_capabilities(cwd, false, true),
        reconnect: Reconnect::Local {
            reopen: false,
            partial,
            resume: Some(|p, r| acp_resume(p, r, "session/load")),
        },
        ..ACP
    }
}

fn load_only(partial: fn(&mut Peer, &Value)) {
    reconnect(&load_only_runtime(partial));
}

#[test]
fn acp_c12_load_only() {
    load_only(|peer, request| {
        peer.root.write(
            "acp-replay",
            format!(
                "{}\n{}\n",
                json!({"role":"user","content":request["params"]["prompt"][0]}),
                json!({"role":"agent","content":{"type":"text","text":OUTPUT}}),
            ),
        );
    });
}

#[test]
fn acp_c12_load_keeps_unpersisted_output() {
    load_only(acp_partial);
}

#[tokio::test]
async fn acp_mcp_reads_unpersisted_output_after_load() {
    use velune_mcp::{Object, Reference, Scope};

    let runtime = load_only_runtime(acp_partial);
    let (mut peer, first, _, lost) = disconnect(&runtime, acp_partial);
    let old_output = lost
        .messages
        .iter()
        .find(|message| {
            message
                .blocks
                .iter()
                .any(|block| matches!(block, DeliveredBlock::Text { text } if text == OUTPUT))
        })
        .unwrap()
        .id
        .clone();

    let next = peer.start_turn(CONTINUE);
    assert_ne!(next["pid"], first["pid"]);
    acp_resume(&peer, &next, "session/load");
    peer.app.bind_mcp_device("acp-recovery".into()).unwrap();
    let reference = Reference::new(
        "acp-recovery",
        Object::Message {
            conversation: peer.id.clone(),
            message: old_output.clone(),
        },
    );
    let request = serde_json::from_value(json!({
        "type": "read",
        "arguments": {"ref": reference.to_string()}
    }))
    .unwrap();
    let read = peer
        .app
        .call_mcp(
            velune_application::McpCaller::remote("reader".into(), Scope::SessionControl),
            request,
        )
        .await;

    peer.signal(Signal::Completed, &next);
    let resumed = peer.snapshot_when("explicit continuation ended", |s| {
        s.transcript_turns.len() == 2 && !s.transcript_turns[1].is_running
    });
    assert!(has_output(&resumed), "C12 reconnect lost prior output");
    peer.done();

    let read = read.unwrap();
    assert_eq!(read["message_id"], old_output);
    assert_eq!(read["text"].as_str().unwrap().trim_end(), OUTPUT);
}

#[test]
fn acp_c12_read_only() {
    reconnect(&Runtime {
        fixture: |cwd| acp_capabilities(cwd, false, false),
        reconnect: Reconnect::Local {
            reopen: false,
            partial: acp_partial,
            resume: None,
        },
        ..ACP
    });
}

fn arg<'a>(request: &'a Value, option: &str) -> Option<&'a str> {
    request["argv"]
        .as_array()
        .unwrap()
        .windows(2)
        .find(|pair| pair[0] == option)
        .and_then(|pair| pair[1].as_str())
}

pub(super) const CLAUDE_RECOVERY: Reconnect = Reconnect::Local {
    reopen: true,
    partial: |p, r| {
        p.native(json!({"type":"assistant","session_id":r["session_id"],
            "uuid":"00000000-0000-4000-8000-000000000057","message":{"id":"assistant-partial","role":"assistant",
            "content":[{"type":"text","text":OUTPUT}]}}));
    },
    resume: Some(|p, r| {
        assert_eq!(arg(r, "--resume"), Some(native_id(p)));
        assert_eq!(r["session_id"], native_id(p));
    }),
};

pub(super) const PI_RECOVERY: Reconnect = Reconnect::Local {
    reopen: false,
    partial: |p, _| {
        let message = json!({"id":"partial","role":"assistant","content":OUTPUT});
        p.native(json!({"type":"message_start","message":message}));
        p.native(json!({"type":"message_end","message":message}));
    },
    resume: Some(|p, r| assert_eq!(arg(r, "--session"), Some(native_id(p)))),
};

#[test]
fn codex_c12_reconnect() {
    reconnect(&CODEX);
}

#[test]
fn claude_c12_reconnect() {
    reconnect(&Runtime {
        fixture: |cwd| {
            let mut fixture = (CLAUDE.fixture)(cwd);
            fixture["persistAssistant"] = json!(true);
            fixture
        },
        ..CLAUDE
    });
}

#[test]
fn claude_c12_unpersisted_output_survives_reopen() {
    reconnect(&CLAUDE);
}

#[test]
fn pi_c12_reconnect() {
    reconnect(&PI);
}
