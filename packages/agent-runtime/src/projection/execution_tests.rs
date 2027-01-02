use super::*;
use serde_json::json;
#[test]
fn pi_terminal_evidence_survives_native_confirmation_and_namespace() {
    for (stop, expected) in [
        ("stop", Some(TurnOutcome::Completed)),
        ("error", Some(TurnOutcome::Failed)),
        ("aborted", Some(TurnOutcome::Cancelled)),
        ("toolUse", None),
    ] {
        let mut p = super::tests::projection();
        p.begin_turn();
        p.apply_event(&json!({"type":"agent_start"}));
        for message in [
            json!({"id":"local-user","role":"user","content":"question"}),
            json!({"id":"reply","role":"assistant","stopReason":stop,"content":"answer"}),
        ] {
            p.apply_event(&json!({"type":"message_start","message":message}));
            p.apply_event(&json!({"type":"message_end","message":message}));
        }
        p.apply_event(&json!({"type":"agent_settled"}));
        p.replace_history(&json!({"messages":[{"id":"native-user","role":"user","content":"question"},{"id":"reply","role":"assistant","stopReason":stop,"content":"answer"}], "identityConfirmations":[{"previousId":"local-user","currentId":"native-user"}]}));
        let snapshot = p.snapshot.as_mut().unwrap();
        snapshot.executions.map_ids(&|id| format!("segment-2:{id}"));
        let record = snapshot.executions.record("segment-2:native-user").unwrap();
        assert_eq!(record.outcome, expected, "{stop}");
    }
}

fn live_message(p: &mut PiProjection, message: Value) {
    for event in ["message_start", "message_end"] {
        p.apply_event(&json!({"type":event, "message":message}));
    }
}

fn turns(p: &PiProjection) -> Vec<velune_conversation::TranscriptTurn> {
    use crate::transcript::{TranscriptEvent, TranscriptProjection};
    let mut transcript = TranscriptProjection::default();
    let snapshot = p.snapshot.as_ref().unwrap();
    transcript.apply(TranscriptEvent::ReplaceSnapshot(snapshot));
    transcript.apply(TranscriptEvent::ExecutionState(snapshot.run_state.clone()));
    transcript.turns()
}

#[test]
fn queued_input_after_a_final_answer_can_fail_without_rewriting_that_answer() {
    let mut p = super::tests::projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    live_message(&mut p, json!({"id":"a","role":"user","content":"same"}));
    live_message(
        &mut p,
        json!({"id":"ra","role":"assistant","stopReason":"stop","content":"first"}),
    );
    live_message(&mut p, json!({"id":"b","role":"user","content":"same"}));
    let visible = turns(&p);
    assert_eq!(visible[0].outcome, Some(TurnOutcome::Completed));
    assert_eq!(
        visible[0]
            .last_reply()
            .map(|reply| reply.message_id.as_str()),
        Some("ra")
    );
    assert!(visible[1].is_running);
    assert_eq!(visible[1].outcome, None);
    live_message(
        &mut p,
        json!({"id":"failure","role":"assistant","stopReason":"error","errorMessage":"broken","content":[]}),
    );
    p.apply_event(&json!({"type":"agent_settled"}));
    assert_eq!(
        turns(&p).iter().map(|t| t.outcome).collect::<Vec<_>>(),
        [Some(TurnOutcome::Completed), Some(TurnOutcome::Failed)]
    );
    let snapshot = p.snapshot.unwrap();
    assert!(
        matches!(&snapshot.messages[3].blocks[0], MessageBlock::RuntimeFailure{detail,..} if detail=="broken")
    );
}

#[test]
fn steering_during_a_tool_round_shares_only_the_last_inputs_result() {
    for reason in ["toolUse", "stop", "length"] {
        let mut p = super::tests::projection();
        p.begin_turn();
        p.apply_event(&json!({"type":"agent_start"}));
        let rows = [
            json!({"id":"a","role":"user","content":"first"}),
            json!({"id":"call","role":"assistant","content":[{"type":"toolCall","id":"r","name":"read","arguments":{}}],"stopReason":reason}),
            json!({"id":"result","role":"toolResult","toolCallId":"r","content":[{"type":"text","text":"file body"}]}),
            json!({"id":"b","role":"user","content":"adjust"}),
            json!({"id":"c","role":"user","content":"adjust"}),
            json!({"id":"rc","role":"assistant","stopReason":"stop","content":"final"}),
        ];
        for row in &rows {
            live_message(&mut p, row.clone());
        }
        p.apply_event(&json!({"type":"agent_settled"}));
        for synced in [false, true] {
            if synced {
                p.replace_history(&json!({"messages":rows,"executionRanges":[
                    {"start":0,"end":6,"kind":"UserTurn","through":"rc","reason":"stop"}
                ]}));
            }
            let visible = turns(&p);
            assert_eq!(
                visible.iter().map(|t| t.outcome).collect::<Vec<_>>(),
                [None, None, Some(TurnOutcome::Completed)]
            );
            assert_eq!(
                visible[2]
                    .last_reply()
                    .map(|reply| reply.message_id.as_str()),
                Some("rc")
            );
            let snapshot = p.snapshot.as_ref().unwrap();
            let ends = snapshot.execution_ends();
            assert_eq!(ends.len(), 1);
            assert_eq!(
                ends["c"].record.replay_through.as_deref(),
                synced.then_some("rc")
            );
            assert_eq!(ends["c"].record.message_ids, ["a", "call", "b", "c", "rc"]);
        }
    }
}

#[test]
fn partial_answer_stays_readable_without_reporting_success_or_closing_an_unfinished_tool() {
    let mut p = super::tests::projection();
    p.replace_history(&json!({"messages":[
        {"id":"a","role":"user","content":"first"},
        {"id":"fragment","role":"assistant","content":[{"type":"text","text":"partial"}],"stopReason":"length"},
        {"id":"b","role":"user","content":"second"},
        {"id":"tool","role":"assistant","content":[{"type":"toolCall","name":"lookup","id":"t"}],"stopReason":"toolUse"}
    ],"executionRanges":[
        {"start":0,"end":2,"kind":"UserTurn","through":"fragment","reason":"length"},
        {"start":2,"end":4,"kind":"UserTurn"}
    ]}));
    let visible = turns(&p);
    assert_eq!(visible[0].outcome, Some(TurnOutcome::Failed));
    assert_eq!(
        visible[0]
            .last_reply()
            .map(|reply| reply.message_id.as_str()),
        Some("fragment")
    );
    assert_eq!(visible[1].outcome, None);
    assert!(
        p.snapshot
            .unwrap()
            .executions
            .record("b")
            .unwrap()
            .replay_through
            .is_none()
    );
}

#[test]
fn authoritative_membership_replaces_provisional_grouping_including_hidden_endpoints() {
    let mut p = super::tests::projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    live_message(&mut p, json!({"id":"a","role":"user","content":"original"}));
    live_message(
        &mut p,
        json!({"id":"b","role":"user","content":"additional"}),
    );
    p.apply_event(&json!({"type":"agent_settled"}));
    p.replace_history(&json!({"messages":[
        {"id":"a","role":"user","content":"original"},
        {"id":"empty","role":"assistant","content":[],"stopReason":"stop"},
        {"id":"b","role":"user","content":"additional"},
        {"id":"result","role":"assistant","content":"done","stopReason":"stop"},
        {"id":"c","role":"custom","customType":"background-task-notification","display":true,"content":"other work"},
        {"id":"notice","role":"assistant","content":"independent","stopReason":"stop","usage":{"input":977}},
        {"id":"m","role":"compactionSummary","summary":"afterwards"}
    ],"executionRanges":[
        {"start":0,"end":2,"kind":"UserTurn","through":"empty","reason":"stop"},
        {"start":2,"end":4,"kind":"UserTurn","through":"result","reason":"stop"},
        {"start":4,"end":6,"kind":"Independent","reason":"stop"},
        {"start":6,"end":7,"kind":"ContextMaintenance"}
    ]}));
    assert_eq!(
        turns(&p)[1]
            .last_reply()
            .map(|reply| reply.message_id.as_str()),
        Some("result")
    );
    let snapshot = p.snapshot.unwrap();
    let ends = snapshot.execution_ends();
    assert_eq!(ends["a"].record.replay_through.as_deref(), Some("empty"));
    assert_eq!(ends["a"].record.message_ids, ["a"]);
    assert_eq!(ends["b"].record.message_ids, ["b", "result"]);
    assert_eq!(
        snapshot.executions.record("notice").unwrap().kind,
        ExecutionKind::Independent
    );
    assert!(
        snapshot
            .messages
            .iter()
            .find(|m| m.id == "b")
            .unwrap()
            .turn_usage
            .is_none()
    );
}

#[test]
fn pi_restart_requires_an_interrupted_latest_boundary() {
    for (tail, expected) in [
        (json!({"role":"assistant","stopReason":"aborted"}), true),
        (json!({"role":"assistant","stopReason":"error"}), true),
        (json!({"role":"assistant","stopReason":"stop"}), false),
        (json!({"role":"user"}), false),
        (json!({"role":"toolResult"}), false),
    ] {
        let mut p = super::tests::projection();
        p.replace_history(&json!({"messages":[
            {"role":"user"},
            {"role":"assistant","stopReason":"aborted"},
            tail
        ]}));
        assert_eq!(p.snapshot.unwrap().follow_up.can_resume, expected);
    }
}

#[test]
fn a_hidden_retry_cancellation_is_resumable_without_showing_the_omitted_error() {
    let mut p = super::tests::projection();
    let saved = json!({"messages":[{"id":"a","role":"user","content":"try"}],
        "executionRanges":[{"start":0,"end":1,"kind":"UserTurn","reason":"aborted","through":"marker"}]});
    p.replace_history(&saved);
    assert_eq!(turns(&p)[0].outcome, Some(TurnOutcome::Cancelled));
    let snapshot = p.snapshot.as_ref().unwrap();
    assert!(snapshot.follow_up.can_resume);
    assert_eq!(snapshot.messages.len(), 1);
    assert_eq!(
        snapshot.execution_ends()["a"]
            .record
            .replay_through
            .as_deref(),
        Some("marker")
    );
    p.replace_history(&json!({"messages":saved["messages"]}));
    assert!(
        p.snapshot
            .unwrap()
            .executions
            .record("a")
            .unwrap()
            .replay_through
            .is_none()
    );
}

#[test]
fn incomplete_evidence_does_not_move_a_replay_cut_to_an_earlier_input() {
    let mut p = super::tests::projection();
    let mut saved = json!({"messages":[
        {"id":"a","role":"user","content":"visible"},
        {"id":"b","role":"user","content":[]},
        {"id":"r","role":"assistant","content":"done","stopReason":"stop"}
    ],"executionRanges":[{"start":0,"end":3,"kind":"UserTurn","through":"r","reason":"stop"}]});
    p.replace_history(&saved);
    assert!(
        p.snapshot
            .as_ref()
            .unwrap()
            .executions
            .record("a")
            .unwrap()
            .replay_through
            .is_none()
    );
    saved["messages"][0]["content"] = json!("different");
    saved["executionRanges"][0]["end"] = json!(2);
    p.replace_history(&saved);
    assert!(
        matches!(&p.snapshot.unwrap().messages[0].blocks[0],MessageBlock::Text{text} if text=="visible")
    );
}

#[test]
fn overflow_compaction_retries_the_same_input_without_leaving_a_stale_failure_or_extra_turn() {
    let mut p = super::tests::projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    let user = json!({"id":"a","role":"user","content":"question"});
    let reply = json!({"id":"answer","role":"assistant","stopReason":"stop","content":"done"});
    live_message(&mut p, user.clone());
    live_message(
        &mut p,
        json!({"id":"attempt","role":"assistant","stopReason":"error","errorMessage":"overflow","content":[]}),
    );
    p.apply_event(&json!({"type":"compaction_start","reason":"overflow","veluneCompactionId":"pi-compaction-overflow"}));
    p.apply_event(&json!({"type":"compaction_end","reason":"overflow","willRetry":true,"result":{"summary":"short"},"veluneCompactionId":"pi-compaction-overflow","veluneCompactionMessage":{"id":"checkpoint","role":"compactionSummary","summary":"short"}}));
    p.apply_event(&json!({"type":"agent_start"}));
    live_message(&mut p, reply.clone());
    p.apply_event(&json!({"type":"agent_settled"}));
    for sync in [false, true] {
        if sync {
            p.replace_history(&json!({"messages":[user,{"id":"checkpoint","role":"compactionSummary","summary":"short"},reply],
                "executionRanges":[{"start":0,"end":3,"kind":"UserTurn","reason":"stop","through":"answer"}],
                "identityConfirmations":[{"previousId":"pi-compaction-overflow","currentId":"checkpoint"}]}));
        }
        let snapshot = p.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.messages.len(), 3);
        assert_eq!(snapshot.executions.records.len(), 1);
        assert!(snapshot.executions.record("attempt").is_none());
        assert_eq!(
            turns(&p)[0]
                .last_reply()
                .map(|reply| reply.message_id.as_str()),
            Some("answer")
        );
        assert_eq!(turns(&p)[0].outcome, Some(TurnOutcome::Completed));
    }
}

#[test]
fn failed_pi_reply_keeps_the_sanitized_upstream_cause_in_the_snapshot() {
    let mut p = super::tests::projection();
    p.begin_turn();
    p.apply_event(&json!({"type":"agent_start"}));
    live_message(&mut p, json!({"id":"u","role":"user","content":"question"}));
    live_message(
        &mut p,
        json!({
            "id":"failure","role":"assistant","stopReason":"error",
            "errorMessage":"每日额度已用完；HTTP status 429; api_key=pi-secret","content":[]
        }),
    );
    p.apply_event(&json!({"type":"agent_settled"}));
    let snapshot = p.snapshot.unwrap();
    let MessageBlock::RuntimeFailure {
        failure, detail, ..
    } = &snapshot.messages[1].blocks[0]
    else {
        panic!()
    };
    assert_eq!(
        *failure,
        crate::conversation::RuntimeFailureKind::RateLimited
    );
    assert!(detail.contains("每日额度已用完"), "{detail}");
    assert!(detail.contains("HTTP status 429"), "{detail}");
    assert!(!detail.contains("pi-secret"), "{detail}");
}

#[test]
fn pi_manual_compaction_native_history_replaces_the_live_operation() {
    let mut p = super::tests::projection();
    let mut rows = Vec::new();
    let mut ranges = Vec::new();
    let mut confirmations = Vec::new();
    for (index, status, outcome) in [
        (0, "success", TurnOutcome::Completed),
        (1, "success", TurnOutcome::Completed),
        (2, "cancelled", TurnOutcome::Cancelled),
        (3, "failed", TurnOutcome::Failed),
    ] {
        let operation = format!("pi-compaction-{index}");
        let native = format!("pi:session:checkpoint-{index}:0");
        let command = format!("compact-{index}");
        let succeeded = status == "success";
        let aborted = status == "cancelled";
        let row = if succeeded {
            json!({"id":native,"role":"compactionSummary","summary":"short","tokensBefore":123,"timestamp":1234})
        } else {
            json!({"id":native,"role":"compactionStatus","status":status,"errorMessage":"synthetic reason","timestamp":1234})
        };
        let delayed =
            json!({"messages":rows,"executionRanges":ranges,"identityConfirmations":confirmations});
        p.begin_compaction(command.clone());
        p.apply_event(
            &json!({"type":"compaction_start","reason":"manual","veluneCompactionId":operation}),
        );
        assert_eq!(p.snapshot.as_ref().unwrap().messages.len(), index + 1);
        p.replace_history(&delayed);
        assert_eq!(p.snapshot.as_ref().unwrap().messages.len(), index + 1);
        p.apply_event(&json!({"type":"compaction_end","reason":"manual",
            "result":succeeded.then(|| json!({"summary":"short","firstKeptEntryId":"kept","tokensBefore":123,"estimatedTokensAfter":10})),
            "aborted":aborted,"willRetry":false,"errorMessage":(status=="failed").then_some("synthetic reason"),
            "veluneCompactionId":operation,"veluneCompactionMessage":row}));
        p.apply_event(&json!({"type":"response","command":"compact","id":command,"success":succeeded,"error":"generic receipt error"}));
        let snapshot = p.snapshot.as_ref().unwrap();
        assert_eq!(snapshot.messages.len(), index + 1);
        let live = snapshot.messages.last().unwrap().clone();
        assert!(live.completed);
        assert_eq!(
            snapshot.executions.record(&live.id).unwrap().outcome,
            Some(outcome)
        );
        if status == "failed" {
            assert!(
                matches!(&live.blocks[0], MessageBlock::ContextCompaction {text} if text.contains("synthetic reason"))
            );
        }
        p.replace_history(&delayed);
        assert!(!p.history_synchronized());
        assert_eq!(p.snapshot.as_ref().unwrap().messages.last().unwrap(), &live);

        rows.push(row);
        ranges.push(json!({"start":index,"end":index+1,"kind":"ContextMaintenance","reason":match outcome {
            TurnOutcome::Completed => "stop", TurnOutcome::Failed => "error", TurnOutcome::Cancelled => "aborted"
        }}));
        confirmations.push(json!({"previousId":operation,"currentId":native}));
        let history =
            json!({"messages":rows,"executionRanges":ranges,"identityConfirmations":confirmations});
        // A cold reader does not carry the live RPC's confirmation list.
        p.replace_history(&json!({"messages":rows,"executionRanges":ranges}));
        assert_eq!(p.snapshot.as_ref().unwrap().messages.len(), index + 1);
        assert!(p.history_synchronized());
        for _ in 0..2 {
            p.replace_history(&history);
            let snapshot = p.snapshot.as_ref().unwrap();
            assert_eq!(
                snapshot.messages.len(),
                index + 1,
                "native entry and live operation must be one item"
            );
            assert_eq!(snapshot.executions.records.len(), index + 1);
            assert_eq!(
                snapshot.executions.records[index].message_ids,
                std::slice::from_ref(&native)
            );
            assert_eq!(snapshot.executions.records[index].outcome, Some(outcome));
            assert_eq!(snapshot.messages[index].blocks, live.blocks);
            assert_eq!(
                snapshot.messages[index].timestamp_unix_ms,
                live.timestamp_unix_ms
            );
        }
        let mut cold = super::tests::projection();
        cold.replace_history(&json!({"messages":rows,"executionRanges":ranges}));
        let cold = cold.snapshot.as_ref().unwrap();
        let warm = p.snapshot.as_ref().unwrap();
        assert_eq!(cold.messages, warm.messages);
        assert_eq!(cold.executions.records, warm.executions.records);
    }
}
