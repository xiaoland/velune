use super::*;

#[test]
fn pi_reports_finished_requests_in_the_live_turn_before_reloading_history() {
    use crate::transcript::{TranscriptEvent, TranscriptProjection};

    let mut p = projection();
    let prompt = json!({"id":"prompt","role":"user","content":"question"});
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    message(&mut p, prompt.clone());

    let first = json!({"id":"first","role":"assistant","content":"tool step","stopReason":"toolUse",
        "usage":{"input":20,"output":5,"cacheRead":10,"cacheWrite":2,"reasoning":0}});
    p.apply_event(&json!({"type":"message_start","message":first}));
    p.apply_event(&json!({"type":"message_update","usage":first["usage"]}));
    assert!(
        p.snapshot.as_ref().unwrap().messages[0]
            .turn_usage
            .is_none()
    );
    p.apply_event(&json!({"type":"message_end","message":first}));
    p.apply_event(&json!({"type":"message_end","message":first}));
    let current = p.snapshot.as_ref().unwrap().messages[0]
        .turn_usage
        .as_ref()
        .unwrap();
    assert_eq!(current.output_tokens, Some(5));
    assert_eq!(current.context_tokens, Some(37));

    let final_reply = json!({"id":"second","role":"assistant","content":"final answer","stopReason":"stop",
        "usage":{"input":30,"output":7,"cacheRead":32,"cacheWrite":0,"reasoning":2}});
    message(&mut p, final_reply.clone());
    p.apply_event(&json!({"type":"agent_settled"}));

    let mut transcript = TranscriptProjection::default();
    let live = p.snapshot.as_ref().unwrap();
    transcript.apply(TranscriptEvent::ReplaceSnapshot(live));
    let usage = transcript.turns()[0].usage.clone().unwrap();
    assert_eq!(usage.input_tokens, Some(94));
    assert_eq!(usage.output_tokens, Some(12));
    assert_eq!(usage.cache_read_tokens, Some(42));
    assert_eq!(usage.cache_write_tokens, Some(2));
    assert_eq!(usage.reasoning_tokens, Some(2));
    assert_eq!(usage.context_tokens, Some(69));

    p.replace_history(&json!({"messages":[prompt, first, final_reply]}));
    transcript.apply(TranscriptEvent::ReplaceSnapshot(
        p.snapshot.as_ref().unwrap(),
    ));
    assert_eq!(transcript.turns()[0].usage.as_ref(), Some(&usage));
}

#[test]
fn pi_keeps_missing_capture_fields_unknown_in_live_and_cold_usage() {
    let mut p = projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    let prompt = json!({"id":"prompt","role":"user","content":"question"});
    let reply = json!({"id":"reply","role":"assistant","content":"answer","stopReason":"stop",
        "usage":{"input":11,"output":5,"cacheWrite":0}});
    message(&mut p, prompt.clone());
    message(&mut p, reply.clone());
    p.apply_event(&json!({"type":"agent_settled"}));

    let usage = p.snapshot.as_ref().unwrap().messages[0]
        .turn_usage
        .clone()
        .unwrap();
    assert_eq!(usage.input_tokens, None);
    assert_eq!(usage.cache_read_tokens, None);
    assert_eq!(usage.output_tokens, Some(5));
    p.replace_history(&json!({"messages":[prompt, reply]}));
    assert_eq!(
        p.snapshot.as_ref().unwrap().messages[0].turn_usage.as_ref(),
        Some(&usage)
    );
}

#[test]
fn pi_retry_restores_usage_before_the_discarded_response() {
    let mut p = projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    message(
        &mut p,
        json!({"id":"prompt","role":"user","content":"question"}),
    );
    message(
        &mut p,
        json!({"id":"initial","role":"assistant","content":"tool step","stopReason":"toolUse",
        "usage":{"input":12,"output":3,"cacheRead":0,"cacheWrite":0,"reasoning":1}}),
    );

    let usage = |p: &PiProjection| {
        p.snapshot.as_ref().unwrap().messages[0]
            .turn_usage
            .clone()
            .unwrap()
    };
    let before_error = usage(&p);
    message(
        &mut p,
        json!({"id":"failed","role":"assistant","content":"","stopReason":"error",
        "usage":{"input":2,"output":1}}),
    );
    assert_eq!(usage(&p).output_tokens, Some(4));
    assert_eq!(usage(&p).reasoning_tokens, None);
    p.apply_event(&json!({"type":"auto_retry_start","errorMessage":"retrying"}));
    assert_eq!(usage(&p), before_error);
    assert!(
        !p.snapshot
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .any(|message| message.id == "failed")
    );

    message(
        &mut p,
        json!({"id":"retry","role":"assistant","content":"reply","stopReason":"stop",
        "usage":{"input":13,"output":5,"cacheRead":0,"cacheWrite":0,"reasoning":2}}),
    );
    assert_eq!(usage(&p).output_tokens, Some(8));
    assert_eq!(usage(&p).reasoning_tokens, Some(3));
}

#[test]
fn native_model_identity_survives_history_and_transcript_without_claiming_gateway_routes() {
    use crate::conversation::{ModelSelection, TurnSettings};
    use crate::transcript::{TranscriptEvent, TranscriptProjection};
    for provider in [
        Some("synthetic"),
        Some("velune"),
        Some("velune-gateway"),
        Some(""),
        None,
    ] {
        let mut p = projection();
        p.replace_history(&json!({"messages":[
                {"id":"user","role":"user","content":"synthetic prompt"},
                {"id":"reply","role":"assistant","provider":provider,"model":"alpha","content":"first reply","stopReason":"toolUse"},
                {"id":"reply2","role":"assistant","provider":"other","model":"beta","content":"later reply","stopReason":"stop"}
            ]}));
        let snapshot = p.snapshot.as_ref().unwrap();
        let expected = (provider == Some("synthetic")).then(|| ModelSelection::Native {
            provider_id: Some("synthetic".into()),
            model_id: "alpha".into(),
        });
        let settings = snapshot.messages[0].turn_settings.as_ref().unwrap();
        assert_eq!(settings.model.as_deref(), Some("alpha"));
        assert_eq!(settings.model_selection, expected);
        let mut transcript = TranscriptProjection::default();
        transcript.apply(TranscriptEvent::Replace {
            messages: &snapshot.messages,
            executions: &snapshot.executions,
        });
        assert_eq!(
            transcript.turns()[0]
                .settings
                .as_ref()
                .unwrap()
                .model_selection,
            expected
        );
        transcript.recall_request(
            "user",
            TurnSettings {
                model: Some("synthetic-requested".into()),
                model_selection: Some(ModelSelection::Managed {
                    model_record_key: "synthetic-managed".into(),
                }),
                effort: Some("high".into()),
                ..Default::default()
            },
        );
        let turns = transcript.turns();
        let settings = turns[0].settings.as_ref().unwrap();
        assert_eq!(settings.model.as_deref(), Some("alpha"));
        assert_eq!(settings.model_selection, expected);
        assert_eq!(settings.effort.as_deref(), Some("high"));
    }
}

#[test]
fn extension_notifications_are_visible_client_events_without_a_user_turn() {
    let mut p = projection();
    message(
        &mut p,
        json!({"role":"custom","customType":"background-task","content":"Task completed","display":true,"timestamp":1234}),
    );
    let snapshot = p.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.messages.last().unwrap().role, MessageRole::Client);
    assert_eq!(
        snapshot.messages.last().unwrap().timestamp_unix_ms,
        Some(1234)
    );
    assert!(
        !snapshot
            .messages
            .iter()
            .any(|message| message.role == MessageRole::User)
    );
    assert!(
        message_from_pi(
            &json!({"role":"custom","content":"hidden context","display":false}),
            "hidden".into()
        )
        .is_none()
    );
}

#[test]
fn background_notification_keeps_live_and_resynchronized_position() {
    let mut p = projection();
    let before = json!({
        "id":"before",
        "role":"assistant",
        "content":[{"type":"text","text":"synthetic"}]
    });
    let notice = json!({
        "id":"notice",
        "role":"custom",
        "customType":"background-task-notification",
        "content":[{"type":"text","text":"synthetic"}],
        "display":true,
        "timestamp":1234
    });
    let reply = json!({
        "id":"reply",
        "role":"assistant",
        "stopReason":"stop",
        "content":[{"type":"text","text":"synthetic"}]
    });

    p.replace_history(&json!({"messages":[before.clone()]}));
    message(&mut p, notice.clone());
    message(&mut p, reply.clone());
    let expected = ["before", "notice", "reply"];
    let snapshot = p.snapshot.as_ref().unwrap();
    assert_eq!(
        snapshot
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>(),
        expected
    );

    p.replace_history(&json!({"messages":[before, notice, reply]}));
    let snapshot = p.snapshot.as_ref().unwrap();
    assert_eq!(
        snapshot
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect::<Vec<_>>(),
        expected
    );

    let mut transcript = crate::transcript::TranscriptProjection::default();
    transcript.apply(crate::transcript::TranscriptEvent::Replace {
        messages: &snapshot.messages,
        executions: &snapshot.executions,
    });
    let transcript_ids = transcript
        .items()
        .into_iter()
        .filter_map(|item| match item {
            crate::conversation::TranscriptItem::Message { message_id, .. } => Some(message_id),
            crate::conversation::TranscriptItem::Work { .. } => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(transcript_ids, expected);
}

#[test]
fn compacted_snapshot_replaces_previous_notification_and_keeps_native_order() {
    let mut p = projection();
    message(&mut p, notice("notice-old"));
    assert!(
        p.snapshot
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.id == "notice-old")
    );
    p.replace_history(&json!({"messages":[
            {"id":"compaction","role":"compactionSummary","content":[{"type":"text","text":"synthetic"}]},
            {"id":"kept","role":"assistant","content":[{"type":"text","text":"synthetic"}]},
            {"id":"notice-new","role":"custom","customType":"background-task-notification","content":[{"type":"text","text":"synthetic"}],"display":true,"timestamp":2345},
            {"id":"after","role":"assistant","content":[{"type":"text","text":"synthetic"}]}
        ]}));

    let snapshot = p.snapshot.as_ref().unwrap();
    let ids = snapshot
        .messages
        .iter()
        .map(|message| message.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(ids, ["compaction", "kept", "notice-new", "after"]);

    let mut transcript = crate::transcript::TranscriptProjection::default();
    transcript.apply(crate::transcript::TranscriptEvent::Replace {
        messages: &snapshot.messages,
        executions: &snapshot.executions,
    });
    let transcript_ids = transcript
        .items()
        .into_iter()
        .filter_map(|item| match item {
            crate::conversation::TranscriptItem::Message { message_id, .. } => Some(message_id),
            crate::conversation::TranscriptItem::Work { .. } => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(transcript_ids, ids);
}

#[test]
fn compaction_disconnect_keeps_the_previous_reply_visible() {
    for started in [false, true] {
        let mut p = projection();
        p.replace_history(&json!({"messages":[
            {"id":"user","role":"user","content":[{"type":"text","text":"hello"}]},
            {"id":"answer","role":"assistant","content":[{"type":"text","text":"done"}]}
        ]}));
        p.begin_compaction("compact-1".into());
        if started {
            p.apply_event(&json!({"type":"compaction_start","reason":"manual"}));
        }
        p.apply_event(&json!({"type":"velune_closed","error":"synthetic EOF"}));
        let snapshot = p.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.run_state, RunState::Failed);
        assert!(snapshot.messages.iter().all(|message| message.completed));
        assert!(
            matches!(&snapshot.messages.last().unwrap().blocks[0], MessageBlock::ContextCompaction { text } if text.contains("synthetic EOF"))
        );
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
    }
}

#[test]
fn pi_late_abort_cannot_stop_a_new_activity() {
    let mut p = projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    let original = p
        .snapshot
        .as_ref()
        .unwrap()
        .executions
        .current
        .as_ref()
        .unwrap()
        .id
        .clone();
    p.apply_event(&json!({"type":"agent_settled","aborted":true}));
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    p.acknowledge_abort(Some(&original));
    assert_eq!(p.snapshot.as_ref().unwrap().run_state, RunState::Running);
}

#[test]
fn manual_compaction_is_pollable_survives_refresh_and_cancels() {
    let mut p = projection();
    p.begin_compaction("compact-1".into());
    p.apply_event(&json!({"type":"compaction_start","reason":"manual"}));
    let id = p
        .snapshot
        .as_ref()
        .unwrap()
        .messages
        .last()
        .unwrap()
        .id
        .clone();
    p.replace_history(&json!({"messages":[]}));
    assert_eq!(p.snapshot.as_ref().unwrap().messages[0].id, id);
    assert_eq!(p.snapshot.as_ref().unwrap().run_state, RunState::Running);
    p.apply_event(&json!({"type":"compaction_end","reason":"manual","aborted":true}));
    p.apply_event(&json!({"type":"response","command":"compact","id":"compact-1","success":false,"error":"cancelled"}));
    let snapshot = p.snapshot.as_ref().unwrap();
    assert_eq!(snapshot.run_state, RunState::Idle);
    assert!(p.turn_ended() && !p.turn_failed());
    assert_eq!(snapshot.messages[0].id, id);
    assert_eq!(
        snapshot.messages[0].blocks,
        vec![MessageBlock::ContextCompaction {
            text: "上下文压缩已取消".into()
        }]
    );
    p.apply_event(&json!({"type":"velune_closed"}));
    assert!(
        !p.snapshot
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .any(|message| !message.completed)
    );
}

#[test]
fn extension_diagnostic_keeps_its_position_when_native_history_is_replaced() {
    let mut p = projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    let user = json!({"id":"prompt","role":"user","content":"question"});
    let answer = json!({"id":"answer","role":"assistant","stopReason":"stop","content":"answer"});
    message(&mut p, user.clone());
    p.apply_event(
        &json!({"type":"extension_error","extensionPath":"synthetic.ts",
            "event":"before_agent_start","error":"synthetic extension failure"}),
    );
    assert_eq!(p.snapshot.as_ref().unwrap().run_state, RunState::Running);
    message(&mut p, answer.clone());
    p.apply_event(&json!({"type":"agent_settled"}));
    assert!(p.turn_ended());
    assert!(!p.turn_failed());
    let newer = json!({"id":"newer","role":"user","content":"next question"});
    for _ in 0..2 {
        p.replace_history(&json!({"messages":[user,answer,newer]}));
        let snapshot = p.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.run_state, RunState::Idle);
        assert!(snapshot.actions.can_send);
        assert_eq!(snapshot.messages.len(), 4);
        assert!(snapshot.messages[1].id.starts_with("pi-diagnostic-"));
        let MessageBlock::Notice { text } = &snapshot.messages[1].blocks[0] else {
            panic!()
        };
        assert!(text.contains("synthetic extension failure") && text.contains("synthetic.ts"));
        assert_eq!(snapshot.messages[2].id, "answer");
    }
}

#[test]
fn retry_outcome_comes_from_the_last_native_message_not_retry_end() {
    for stop in ["stop", "error", "aborted"] {
        let mut p = projection();
        p.begin_turn();
        p.apply_event(&json!({"type":"agent_start"}));
        message(
            &mut p,
            json!({"id":"omitted","role":"assistant","stopReason":"error",
                "errorMessage":"first failed attempt","content":[]}),
        );
        p.apply_event(
            &json!({"type":"auto_retry_start","attempt":1,"maxAttempts":3,
                "delayMs":10,"errorMessage":"first failed attempt"}),
        );
        assert!(!p.turn_ended());
        assert!(
            !p.snapshot
                .as_ref()
                .unwrap()
                .messages
                .iter()
                .any(|m| m.id == "omitted")
        );
        p.apply_event(&json!({"type":"agent_start"}));
        let last = json!({"id":"last","role":"assistant","stopReason":stop,
                "errorMessage":if stop=="error" {"final native failure"} else {""},
                "content":[{"type":"text","text":"last response"}]});
        message(&mut p, last.clone());
        p.apply_event(
            &json!({"type":"auto_retry_end","success":stop=="stop","finalError":"Retry cancelled"}),
        );
        p.apply_event(&json!({"type":"agent_settled"}));
        assert!(p.turn_ended());
        assert_eq!(p.turn_failed(), stop == "error");
        p.replace_history(&json!({"messages":[last]}));
        let snapshot = p.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.messages.len(), 1);
        assert_eq!(snapshot.messages[0].id, "last");
        assert_eq!(
            snapshot.run_state,
            if stop == "error" {
                RunState::Failed
            } else {
                RunState::Idle
            }
        );
        assert!(snapshot.actions.can_send);
    }
}

#[test]
fn settled_abort_without_assistant_is_cancelled_but_idle_does_not_imply_success() {
    for aborted in [false, true] {
        let mut p = projection();
        p.begin_turn();
        p.apply_event(&json!({"type":"agent_start"}));
        message(
            &mut p,
            json!({"id":"user","role":"user","content":"question"}),
        );
        p.apply_event(&json!({"type":"agent_settled","aborted":aborted}));
        let snapshot = p.snapshot.as_ref().unwrap();
        assert_eq!(
            snapshot.executions.record("user").unwrap().outcome,
            aborted.then_some(TurnOutcome::Cancelled)
        );
        assert!(p.turn_ended());
        assert!(!p.turn_failed());
    }
}

#[test]
fn terminal_connection_failure_survives_late_lifecycle_and_history_records() {
    let mut p = projection();
    p.apply_event(&json!({"type":"agent_settled"}));
    assert!(!p.turn_ended());
    p.begin_turn();
    p.apply_event(&json!({"type":"velune_error","error":"invalid JSON; synthetic stderr"}));
    for value in [
        json!({"type":"agent_start"}),
        json!({"type":"agent_settled"}),
    ] {
        p.apply_event(&value);
    }
    p.replace_history(&json!({"messages":[]}));
    p.begin_turn();
    let snapshot = p.snapshot.as_ref().unwrap();
    assert!(p.turn_ended());
    assert!(!p.can_sync_history());
    assert_eq!(snapshot.run_state, RunState::Failed);
    assert!(!snapshot.actions.can_send && !snapshot.actions.can_cancel);
    assert_eq!(snapshot.messages.len(), 1);
    let MessageBlock::Notice { text } = &snapshot.messages[0].blocks[0] else {
        panic!()
    };
    assert_eq!(text, "invalid JSON; synthetic stderr");
}

#[test]
fn connection_failure_ends_a_visible_retry() {
    let mut p = projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    p.apply_event(
        &json!({"type":"auto_retry_start","attempt":1,"maxAttempts":3,
            "errorMessage":"temporary failure"}),
    );
    p.apply_event(&json!({"type":"velune_error","error":"synthetic connection lost"}));
    assert!(
        !p.snapshot
            .as_ref()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.id == "pi-auto-retry")
    );
    assert!(p.turn_ended() && !p.can_sync_history());
}
