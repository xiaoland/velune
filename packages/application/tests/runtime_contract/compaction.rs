use super::*;
use velune_application::DeliveredBlock;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum End {
    Success,
    Failure,
    Cancel,
    Race,
    Paused,
    Lost,
    Unproven,
}

pub(super) struct Maintenance {
    idle: fn(&mut Peer),
    start: fn(&mut Peer, &Value),
    end: fn(&mut Peer, &Value, End),
    automatic: fn(&mut Peer, &Value),
    before_next: fn(&mut Peer),
    stop: &'static [&'static str],
}

fn notices(s: &DeliveredSnapshot) -> Vec<(&str, &str)> {
    s.messages
        .iter()
        .flat_map(|m| {
            m.blocks.iter().filter_map(|block| match block {
                DeliveredBlock::ContextCompaction { text } => Some((m.id.as_str(), text.as_str())),
                _ => None,
            })
        })
        .collect()
}

pub(super) fn compact(runtime: &Runtime, end: End) {
    let mut p = Peer::new(runtime);
    let first = p.start_turn("history");
    if end == End::Paused {
        p.queue("paused");
        p.signal(Signal::NonSuccess, &first);
    } else {
        p.signal(Signal::Completed, &first);
    }
    if let Some(plan) = &runtime.maintenance {
        (plan.idle)(&mut p);
    }
    let before = p.snapshot_when("history available", |s| {
        first_turn_ended(s) && (runtime.maintenance.is_none() || s.follow_up.can_compact)
    });
    let command = Command::CompactConversation {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: p.id.clone(),
        selection: (runtime.selection)(),
    };
    let Some(plan) = &runtime.maintenance else {
        assert!(!before.follow_up.can_compact);
        let writes = p.writes();
        let err = p.execute(command).err().expect("unsupported compaction");
        assert!(err.message.contains("压缩上下文"), "{err:?}");
        assert_eq!(p.writes(), writes);
        p.done();
        return;
    };
    let result = p.begin(command);
    let request = p.read("compact");
    if runtime.kind == velune_conversation::RuntimeKind::ClaudeCode {
        assert_eq!(request["pid"], first["pid"]);
        assert_eq!(request["session_id"], first["session_id"]);
    }
    if request["pid"] != first["pid"] {
        let model = |r: &Value| {
            r["argv"]
                .as_array()
                .unwrap()
                .windows(2)
                .find(|w| w[0] == "--model")
                .map(|w| w[1].clone())
        };
        assert_eq!(model(&request), model(&first), "C11 changed launch model");
    }
    (plan.start)(&mut p, &request);
    response(result).unwrap();
    p.fence();
    let active = p.snapshot().unwrap();
    assert!(active.follow_up.is_compacting && !active.follow_up.can_steer);
    let head = p.queue("follow-up");
    assert_eq!(
        p.requests(runtime.prompt).len(),
        1 + usize::from(request["method"] == runtime.prompt)
    );
    let sent = p.requests(runtime.prompt).len();
    assert!(p.requests("set_model").is_empty());
    if matches!(end, End::Cancel | End::Race) {
        let result = p.cancel();
        for method in plan.stop {
            let stop = p.read(method);
            assert_eq!(stop["method"], *method);
            p.signal(Signal::StopAccepted, &stop);
        }
        response(result).unwrap();
    }
    if end == End::Lost {
        p.disconnect();
    } else {
        (plan.end)(&mut p, &request, end);
    }
    let settled = if end == End::Success {
        (plan.before_next)(&mut p);
        let next = p.prompt("follow-up");
        if runtime.kind == velune_conversation::RuntimeKind::ClaudeCode {
            assert_eq!(next["pid"], first["pid"]);
            assert_eq!(next["session_id"], first["session_id"]);
        }
        let maintenance = p.snapshot().unwrap();
        assert!(
            notices(&maintenance)
                .iter()
                .any(|(_, text)| text.contains("已压缩")),
            "{:?}",
            notices(&maintenance)
        );
        p.signal(Signal::Accepted, &next);
        p.signal(Signal::Echo, &next);
        p.signal(Signal::Completed, &next);
        p.snapshot_when("maintenance released one prompt", |s| {
            s.run_state == RunState::Idle && s.follow_up.queue.is_empty()
        })
    } else {
        let ended = |s: &DeliveredSnapshot| !s.follow_up.is_compacting;
        let settled = if end == End::Lost {
            p.after_disconnect("maintenance ended after disconnect", ended)
        } else {
            p.snapshot_when("maintenance ended", ended)
        };
        if end == End::Unproven && settled.follow_up.paused.is_none() {
            let sent = p.prompt("follow-up");
            panic!(
                "C11 Codex idle with no matching completion dispatched {}",
                sent["params"]["input"]
            );
        }
        let pause = match end {
            End::Cancel | End::Race => Some(QueuePause::TurnStopped),
            End::Paused => before.follow_up.paused.clone(),
            End::Lost => {
                assert_eq!(settled.run_state, RunState::Failed);
                assert!(
                    notices(&settled)
                        .iter()
                        .any(|(_, text)| text.contains("中断"))
                );
                assert!(settled.follow_up.paused.is_some());
                settled.follow_up.paused.clone()
            }
            _ => Some(QueuePause::TurnFailed),
        };
        assert_eq!(
            settled.follow_up.paused, pause,
            "C11 only proven success may advance the queue"
        );
        let mut expected = queue_ids(&before);
        expected.push(&head);
        assert_eq!(queue_ids(&settled), expected);
        settled
    };
    let old = &before.transcript_turns[0];
    let retained = &settled.transcript_turns[0];
    assert_eq!(retained.user_message_id, old.user_message_id);
    assert_eq!(retained.settings, old.settings);
    assert_eq!(
        retained.last_reply().map(|reply| &reply.message_id),
        old.last_reply().map(|reply| &reply.message_id)
    );
    assert_eq!(
        retained.segments[0].work_message_ids, old.segments[0].work_message_ids,
        "{:?}",
        settled.messages
    );
    assert_eq!(retained.outcome, old.outcome);
    if runtime.name == "pi" && end == End::Failure {
        assert!(
            notices(&settled)
                .iter()
                .any(|(_, text)| *text == "上下文压缩失败：failure"),
            "{:?}",
            notices(&settled)
        );
    }
    if end == End::Success {
        assert_eq!(history::texts(&settled), ["history", "follow-up"]);
    } else {
        assert_eq!(history::texts(&settled), ["history"]);
    }
    if end == End::Success {
        p.done_retained();
    } else {
        p.done();
    }
    assert_eq!(
        p.requests(runtime.prompt).len(),
        sent + usize::from(end == End::Success)
    );
}

fn automatic(runtime: &Runtime) {
    let mut p = Peer::new(runtime);
    let first = p.start_turn("ordinary");
    (runtime.maintenance.as_ref().unwrap().automatic)(&mut p, &first);
    p.fence();
    let active = p.snapshot().unwrap();
    assert!(!active.follow_up.is_compacting && active.transcript_turns[0].is_running);
    assert!(!notices(&active).is_empty(), "automatic compaction missing");
    p.signal(Signal::Completed, &first);
    let ended = p.snapshot_when("user turn ended", first_turn_ended);
    assert_eq!(history::texts(&ended), ["ordinary"]);
    assert!(
        ended.transcript_turns[0].segments[0]
            .work_message_ids
            .iter()
            .any(|m| notices(&ended).iter().any(|(id, _)| m == id)),
        "{:?} {:?}",
        ended.transcript_turns,
        notices(&ended)
    );
    p.done_retained();
}

macro_rules! outcomes {
    ($runtime:ident,$failure:ident,$cancel:ident,$auto:ident,$lost:ident) => {
        #[test]
        fn $failure() {
            compact(&$runtime, End::Failure)
        }
        #[test]
        fn $cancel() {
            compact(&$runtime, End::Cancel)
        }
        #[test]
        fn $auto() {
            automatic(&$runtime)
        }
        #[test]
        fn $lost() {
            compact(&$runtime, End::Lost)
        }
    };
}
outcomes!(
    CODEX,
    codex_c11_failure,
    codex_c11_cancel,
    codex_c11_auto,
    codex_c11_disconnect
);
outcomes!(
    CLAUDE,
    claude_c11_failure,
    claude_c11_cancel,
    claude_c11_auto,
    claude_c11_disconnect
);
outcomes!(
    PI,
    pi_c11_failure,
    pi_c11_cancel,
    pi_c11_auto,
    pi_c11_disconnect
);
#[test]
fn pi_c11_cancel_race() {
    compact(&PI, End::Race)
}
#[test]
fn pi_c11_paused() {
    compact(&PI, End::Paused)
}
#[test]
fn codex_c11_unproven() {
    compact(&CODEX, End::Unproven)
}

fn codex_item(r: &Value, turn: &str, method: &str) -> Value {
    json!({"method":method,"params":{"threadId":r["params"]["threadId"],"turnId":turn,"item":{"id":"compact","type":"contextCompaction"}}})
}

pub(super) const CODEX_PLAN: Maintenance = Maintenance {
    idle: |_| {},
    start: |p, r| {
        assert_eq!(r["method"], "thread/compact/start");
        assert_eq!(
            r["params"],
            json!({"threadId":p.id.split_once(':').unwrap().1})
        );
        p.native(json!({"id":r["id"],"result":{}}));
        p.native(json!({"method":"turn/started","params":{"threadId":r["params"]["threadId"],"turn":{"id":"maintenance"}}}));
        p.native(codex_item(r, "maintenance", "item/started"));
    },
    end: |p, r, end| {
        if end == End::Unproven {
            p.native(json!({"method":"thread/status/changed","params":{"threadId":r["params"]["threadId"],"status":{"type":"idle"}}}));
            return;
        }
        let status = match end {
            End::Failure => "failed",
            End::Cancel => "interrupted",
            _ => {
                p.native(codex_item(r, "maintenance", "item/completed"));
                "completed"
            }
        };
        p.native(json!({"method":"turn/completed","params":{"threadId":r["params"]["threadId"],"turn":{"id":"maintenance","status":status}}}));
    },
    before_next: |_| {},
    stop: &["turn/interrupt"],
    automatic: |p, r| {
        p.native(codex_item(
            r,
            &format!("turn-{}", r["id"]),
            "item/completed",
        ))
    },
};

fn boundary(p: &mut Peer, trigger: &str) {
    p.native(json!({"type":"system","subtype":"compact_boundary","uuid":"boundary","compactMetadata":{"trigger":trigger}}));
    p.native(json!({"type":"user","uuid":"summary","isCompactSummary":true,"message":{"content":"native summary"}}));
}

pub(super) const CLAUDE_PLAN: Maintenance = Maintenance {
    idle: |p| p.claude_idle_retained(),
    start: |p, r| {
        assert_eq!(r["method"], "user");
        assert_eq!(r["session_id"], p.id.split_once(':').unwrap().1);
        assert_eq!(
            r["message"]["content"],
            json!([{"type":"text","text":"/compact"}])
        );
        p.native(json!({"type":"system","subtype":"status","status":"compacting"}));
    },
    end: |p, r, end| {
        let ok = end == End::Success;
        if ok {
            boundary(p, "manual");
        }
        p.native(json!({"type":"system","subtype":"status","compact_result":if ok{"success"}else{"error"}}));
        p.native(json!({"type":"result","session_id":r["session_id"],"subtype":if end==End::Failure{"error_during_execution"}else{"success"},
            "is_error":end==End::Failure,"terminal_reason":(end==End::Cancel).then_some("aborted_streaming")}));
        p.native(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    },
    before_next: |_| {},
    stop: &["interrupt"],
    automatic: |p, _| boundary(p, "auto"),
};

pub(super) const PI_PLAN: Maintenance = Maintenance {
    idle: |_| {},
    start: |p, r| {
        assert_eq!(r["method"], "compact");
        assert!(r["customInstructions"].is_null());
        p.native(json!({"type":"compaction_start","reason":"manual"}));
        p.native(
            json!({"type":"response","command":"compact","id":"foreign","success":true,"data":{}}),
        );
    },
    end: |p, r, end| {
        let ok = end != End::Failure;
        p.native(json!({"type":"compaction_end","reason":"manual","aborted":end==End::Cancel,"result":ok.then(||json!({}))}));
        if !ok {
            p.fence();
        }
        p.native(json!({"type":"response","command":"compact","id":r["id"],"success":ok,"data":{},"error":"failure"}));
    },
    before_next: |_| {},
    stop: &["clear_queue", "abort"],
    automatic: |p, _| {
        p.native(json!({"type":"compaction_start","reason":"threshold"}));
        p.native(json!({"type":"compaction_end","reason":"threshold","aborted":false,"result":{}}));
    },
};
