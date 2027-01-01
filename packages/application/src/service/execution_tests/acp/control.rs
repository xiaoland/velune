use super::*;

#[test]
fn acp_live_peer_second_stop_forces_end_and_pauses_queue() {
    acp_second_stop(crate::conversation::RuntimeKind::Acp);
}

#[test]
fn acp_live_peer_deepseek_second_stop_forces_end_and_pauses_queue() {
    acp_second_stop(crate::conversation::RuntimeKind::DeepSeek);
}

fn acp_second_stop(kind: crate::conversation::RuntimeKind) {
    use crate::conversation::{QueuePause, RunState};
    let peer = AcpControlPeer::new(kind, false);
    peer.send("hold").unwrap();
    peer.execute(Command::EditSendQueue {
        submission_id: None,
        runtime_id: "synthetic".into(),
        conversation_id: peer.id.clone(),
        operation: crate::SendQueueOperation::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection: peer.selection.clone(),
            turn: control_turn("queued behind hold"),
        },
    })
    .unwrap();
    let cancel = || Command::Cancel {
        runtime_id: "synthetic".into(),
        conversation_id: peer.id.clone(),
    };
    peer.execute(cancel()).unwrap();
    peer.fixture.wait("cancel-seen");
    let stopping = peer.snapshot();
    assert_eq!(stopping.run_state, RunState::Stopping);
    let force_available = stopping.actions.can_cancel;
    peer.execute(cancel()).unwrap();
    let ended = peer.snapshot();
    assert!(
        !matches!(ended.run_state, RunState::Running | RunState::Stopping),
        "{kind:?} remained {:?} after the second stop; wire: {:?}",
        ended.run_state,
        peer.wire()
    );
    assert!(force_available, "{kind:?} did not project the second stop");
    let turn = ended.transcript_turns.last().unwrap();
    assert!(!turn.is_running);
    assert_eq!(turn.outcome, None);
    assert_eq!(ended.follow_up.paused, Some(QueuePause::TurnStopped));
    assert_eq!(ended.follow_up.queue[0].text, "queued behind hold");
    let wire = peer.wire();
    let prompts: Vec<_> = wire
        .iter()
        .filter(|record| record["method"] == "session/prompt")
        .collect();
    assert_eq!(prompts.len(), 1);
    assert_eq!(
        wire.iter()
            .filter(|record| record["method"] == "session/cancel")
            .count(),
        1
    );
    let pid = prompts[0]["pid"].as_u64().unwrap().to_string();
    let status = velune_process::command("ps")
        .args(["-p", &pid, "-o", "pid="])
        .output()
        .unwrap();
    assert!(!status.status.success(), "ACP peer {pid} is still running");
    peer.app.close(true).unwrap();
}

#[test]
fn acp_reconnect_resumes_with_or_without_load_and_keeps_the_transcript() {
    use crate::conversation::RuntimeKind;
    for can_load in [true, false] {
        let peer = AcpControlPeer::new(RuntimeKind::Acp, can_load);
        let failed = peer.disconnect();
        assert!(failed.actions.can_send);
        let previous = failed.message_ids.clone();
        peer.send("after reconnect").unwrap();
        let wire = peer.wire();
        let writes: Vec<_> = wire
            .iter()
            .filter(|record| {
                matches!(
                    record["method"].as_str(),
                    Some("session/new" | "session/load" | "session/resume" | "session/prompt")
                )
            })
            .collect();
        let [new, first, resume, second] = writes.as_slice() else {
            panic!("expected creation, prompt, resume and prompt: {wire:?}");
        };
        assert_eq!(new["method"], "session/new");
        assert_eq!(resume["method"], "session/resume");
        assert_eq!(resume["sessionId"], first["sessionId"]);
        assert_eq!(resume["sessionId"], second["sessionId"]);
        assert_ne!(first["pid"], second["pid"]);
        assert_eq!(resume["pid"], second["pid"]);
        let retained = peer.snapshot();
        assert_eq!(retained.conversation.id, peer.id);
        assert!(previous.iter().all(|id| retained.message_ids.contains(id)));
        assert!(retained.message_ids.len() > previous.len());
        peer.app.close(true).unwrap();
    }
}

#[test]
fn acp_reconnect_loads_when_the_replacement_peer_has_no_resume() {
    use crate::conversation::RuntimeKind;
    let peer = AcpControlPeer::new(RuntimeKind::Acp, true);
    fs::write(peer.fixture.0.join("no-resume"), []).unwrap();
    assert!(peer.disconnect().actions.can_send);
    peer.send("after reconnect").unwrap();
    let wire = peer.wire();
    assert!(wire.iter().any(|record| record["method"] == "session/load"));
    assert!(
        !wire
            .iter()
            .any(|record| record["method"] == "session/resume")
    );
    assert_eq!(peer.snapshot().conversation.id, peer.id);
    peer.app.close(true).unwrap();
}

#[test]
fn deepseek_live_peer_explicit_background_stop_requires_ability() {
    use crate::conversation::RuntimeKind;
    let peer = AcpControlPeer::new(RuntimeKind::DeepSeek, false);
    peer.send("hold").unwrap();
    assert!(!peer.snapshot().follow_up.can_stop_sub_agents);
    let error = peer
        .execute(Command::StopSubAgents {
            runtime_id: "synthetic".into(),
            conversation_id: peer.id.clone(),
        })
        .err()
        .expect("a live ACP peer provides no background stop ability");
    assert!(error.message.contains("没有可停止的后台工作"), "{error:?}");
    assert!(peer.snapshot().actions.can_cancel);
    peer.app.close(true).unwrap();
}
