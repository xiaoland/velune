use super::*;

#[test]
fn compaction_remains_visible_without_hiding_the_reply() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"hello"}]},
        {"id":"answer","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"done"}]},
        {"id":"compact","role":"system","completed":false,"blocks":[{"kind":"contextCompaction","text":"正在压缩上下文"}]}
    ])).unwrap();
    let mut executions = Executions::default();
    executions.begin(ExecutionKind::UserTurn, false);
    for message in &messages[..2] {
        executions.attach(&message.id);
    }
    executions.finish(Some(TurnOutcome::Completed));
    executions.begin(ExecutionKind::ContextMaintenance, false);
    executions.attach("compact");
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &executions,
    });
    let turn = &projection.turns()[0];
    assert_eq!(
        turn.last_reply().map(|reply| reply.message_id.as_str()),
        Some("answer")
    );
    assert!(turn.segments[0].work_message_ids.is_empty());
    assert!(
        matches!(projection.items().last(), Some(TranscriptItem::Message { message_id, .. }) if message_id == "compact")
    );
}

#[test]
fn client_notifications_stay_outside_work_and_preserve_the_final_reply() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"hello"}]},
        {"id":"thinking","role":"assistant","completed":true,"blocks":[{"kind":"reasoning","text":"checking"}]},
        {"id":"answer","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"done"}]},
        {"id":"notice","role":"client","completed":true,"blocks":[{"kind":"text","text":"background task complete"}]}
    ])).unwrap();
    let mut executions = Executions::default();
    executions.begin(ExecutionKind::UserTurn, false);
    for message in &messages {
        executions.attach(&message.id);
    }
    executions.finish(Some(TurnOutcome::Completed));
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &executions,
    });
    let turns = projection.turns();
    assert_eq!(turns.len(), 1);
    assert_eq!(
        turns[0].last_reply().map(|reply| reply.message_id.as_str()),
        Some("answer")
    );
    assert_eq!(turns[0].segments[0].work_message_ids, ["thinking"]);
    assert!(
        matches!(projection.items().last(), Some(TranscriptItem::Message { message_id, .. }) if message_id == "notice")
    );
    assert_eq!(projection.outline().len(), 1);
}

#[test]
fn standalone_notifications_keep_their_native_position_before_closing_replies() {
    for (mixed, notice) in [
        (
            false,
            serde_json::json!({"id":"notice","role":"client","completed":true,"blocks":[{"kind":"text","text":"background task complete"}]}),
        ),
        (
            true,
            serde_json::json!({"id":"notice","role":"client","completed":true,"blocks":[{"kind":"text","text":"background task complete"}]}),
        ),
        (
            false,
            serde_json::json!({"id":"notice","role":"system","completed":false,"blocks":[{"kind":"contextCompaction","text":"compacting"}]}),
        ),
    ] {
        let blocks = if mixed {
            serde_json::json!([{"kind":"reasoning","text":"finishing"},{"kind":"text","text":"done"}])
        } else {
            serde_json::json!([{"kind":"text","text":"done"}])
        };
        let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
            {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"run background work"}]},
            {"id":"progress","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"checking"}]},
            notice,
            {"id":"notice2","role":"client","completed":true,"blocks":[{"kind":"text","text":"another background task complete"}]},
            {"id":"closing","role":"assistant","completed":true,"blocks":blocks},
            {"id":"late","role":"client","completed":true,"blocks":[{"kind":"text","text":"arrived after the reply"}]}
        ])).unwrap();
        let mut projection = TranscriptProjection::default();
        projection.apply(TranscriptEvent::Replace {
            messages: &messages,
            executions: &Executions::default(),
        });
        let turn = projection.turns().remove(0);
        assert_eq!(
            turn.last_reply().map(|reply| reply.message_id.as_str()),
            Some("closing")
        );
        assert_eq!(
            turn.segments[0].work_message_ids,
            if mixed {
                vec!["progress", "closing"]
            } else {
                vec!["progress"]
            }
        );
        let identities: BTreeMap<_, _> = projection
            .message_identities()
            .into_iter()
            .map(|identity| (identity.message_id, identity.id))
            .collect();
        let items = projection.items();
        assert!(matches!(&items[1], TranscriptItem::Work { turn_id, .. } if turn_id == &turn.id));
        for item in &items {
            if let TranscriptItem::Message { id, message_id } = item {
                let prefix = if mixed && message_id == "closing" {
                    "reply:"
                } else {
                    ""
                };
                assert_eq!(id, &format!("{prefix}{}", identities[message_id]));
            }
        }
        let order: Vec<_> = projection
            .items()
            .into_iter()
            .map(|item| match item {
                TranscriptItem::Message { message_id, .. } => message_id,
                TranscriptItem::Work { .. } => "work".into(),
            })
            .collect();
        assert_eq!(
            order,
            ["user", "work", "notice", "notice2", "closing", "late"]
        );
    }
}

#[test]
fn standalone_notifications_do_not_split_or_reorder_pure_work() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"run background work"}]},
        {"id":"before","role":"assistant","completed":true,"blocks":[{"kind":"reasoning","text":"checking"}]},
        {"id":"notice","role":"client","completed":true,"blocks":[{"kind":"text","text":"background task complete"}]},
        {"id":"after","role":"assistant","completed":true,"blocks":[{"kind":"reasoning","text":"still checking"}]},
        {"id":"notice2","role":"client","completed":true,"blocks":[{"kind":"text","text":"another background task complete"}]}
    ])).unwrap();
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &Executions::default(),
    });
    let turn = projection.turns().remove(0);
    assert_eq!(turn.last_reply().map(|reply| &reply.message_id), None);
    assert_eq!(turn.segments[0].work_message_ids, ["before", "after"]);
    assert_eq!(
        projection
            .items()
            .iter()
            .filter(|item| matches!(item, TranscriptItem::Work { .. }))
            .count(),
        1
    );
    let order: Vec<_> = projection
        .items()
        .into_iter()
        .map(|item| match item {
            TranscriptItem::Message { message_id, .. } => message_id,
            TranscriptItem::Work { turn_id, .. } => {
                assert_eq!(turn_id, turn.id);
                "work".into()
            }
        })
        .collect();
    assert_eq!(order, ["user", "work", "notice", "notice2"]);
}

#[test]
fn completed_errors_join_work_but_compaction_after_reply_keeps_its_position() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"user","role":"user","completed":true,"blocks":[{"kind":"text","text":"hello"}]},
        {"id":"answer","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"done"}]},
        {"id":"error","role":"system","completed":true,"blocks":[{"kind":"notice","text":"serverOverloaded"}]},
        {"id":"compact","role":"system","completed":true,"blocks":[{"kind":"contextCompaction","text":"上下文已压缩"}]}
    ])).unwrap();
    let mut executions = Executions::default();
    executions.begin(ExecutionKind::UserTurn, false);
    for message in &messages {
        executions.attach(&message.id);
    }
    let mut projection = TranscriptProjection::default();
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &executions,
    });
    executions.finish(Some(TurnOutcome::Cancelled));
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &executions,
    });
    let turn = &projection.turns()[0];
    assert_eq!(
        turn.last_reply().map(|reply| reply.message_id.as_str()),
        Some("answer")
    );
    assert_eq!(turn.segments[0].work_message_ids, ["error"]);
    assert!(matches!(
        &projection.items()[1],
        TranscriptItem::Work { .. }
    ));
    assert!(
        matches!(&projection.items()[2], TranscriptItem::Message { message_id, .. } if message_id == "answer")
    );
    assert!(
        matches!(&projection.items()[3], TranscriptItem::Message { message_id, .. } if message_id == "compact")
    );
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &executions,
    });
    assert_eq!(projection.turns()[0].outcome, Some(TurnOutcome::Cancelled));
    executions.begin(ExecutionKind::UserTurn, true);
    executions.finish(Some(TurnOutcome::Completed));
    projection.apply(TranscriptEvent::Replace {
        messages: &messages,
        executions: &executions,
    });
    assert_eq!(projection.turns()[0].outcome, Some(TurnOutcome::Completed));
    let mut continued = messages;
    continued.push(serde_json::from_value(serde_json::json!({"id":"more-work","role":"assistant","completed":false,"blocks":[{"kind":"tool","toolID":"call","title":"continuing","state":"running","output":null}]})).unwrap());
    projection.apply(TranscriptEvent::Replace {
        messages: &continued,
        executions: &executions,
    });
    assert!(projection.turns()[0].last_reply().is_none());
}
#[test]
fn steer_segments_share_result_and_manual_maintenance_never_joins_previous_work() {
    let messages: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"u1","role":"user","completed":true,"blocks":[]},
        {"id":"work","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"working"}]},
        {"id":"u2","role":"user","completed":true,"blocks":[]},
        {"id":"answer","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"done"}]},
        {"id":"manual","role":"system","completed":true,"blocks":[{"kind":"contextCompaction","text":"done"}]}
    ])).unwrap();
    for outcome in [
        TurnOutcome::Completed,
        TurnOutcome::Failed,
        TurnOutcome::Cancelled,
    ] {
        let mut executions = Executions::default();
        executions.begin(ExecutionKind::UserTurn, false);
        for m in &messages[..4] {
            executions.attach(&m.id);
        }
        executions.finish(Some(outcome));
        executions.begin(ExecutionKind::ContextMaintenance, false);
        executions.attach("manual");
        executions.finish(Some(TurnOutcome::Completed));
        let mut projection = TranscriptProjection::default();
        projection.apply(TranscriptEvent::Replace {
            messages: &messages,
            executions: &executions,
        });
        assert!(
            projection
                .turns()
                .iter()
                .all(|t| t.outcome == Some(outcome))
        );
        assert!(
            projection
                .turns()
                .iter()
                .all(|t| !t.segments[0].work_message_ids.contains(&"manual".into()))
        );
        assert!(projection.items().iter().any(
            |i| matches!(i, TranscriptItem::Message { message_id, .. } if message_id == "manual")
        ));
    }
}
#[test]
fn deleted_users_preserve_original_closing_replies_in_visible_order() {
    let original: Vec<Message> = serde_json::from_value(serde_json::json!([
        {"id":"user1","role":"user","completed":true,"blocks":[{"kind":"text","text":"first"}]},
        {"id":"work1","role":"assistant","completed":true,"blocks":[{"kind":"reasoning","text":"checking"}]},
        {"id":"notice","role":"client","completed":true,"blocks":[{"kind":"text","text":"background complete"}]},
        {"id":"reply1","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"first answer"}]},
        {"id":"user2","role":"user","completed":true,"blocks":[{"kind":"text","text":"second"}]},
        {"id":"work2","role":"assistant","completed":true,"blocks":[{"kind":"reasoning","text":"checking"}]},
        {"id":"reply2","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"second answer"}]},
        {"id":"user3","role":"user","completed":true,"blocks":[{"kind":"text","text":"third"}]},
        {"id":"reply3","role":"assistant","completed":true,"blocks":[{"kind":"text","text":"third answer"}]}
    ])).unwrap();
    for removed in [["user2", ""], ["user1", "user2"]] {
        let messages: Vec<_> = original
            .iter()
            .filter(|message| !removed.contains(&message.id.as_str()))
            .cloned()
            .collect();
        let hints = ["reply1".into(), "reply2".into(), "reply3".into()];
        let mut projection = TranscriptProjection::default();
        projection.retain_reply_boundaries(&hints);
        for _ in 0..2 {
            projection.apply(TranscriptEvent::Replace {
                messages: &messages,
                executions: &Executions::default(),
            });
            let visible: Vec<_> = projection
                .items()
                .into_iter()
                .filter_map(|item| match item {
                    TranscriptItem::Message { message_id, .. } => Some(message_id),
                    _ => None,
                })
                .collect();
            let replies: Vec<_> = visible
                .iter()
                .filter(|id| id.starts_with("reply"))
                .map(String::as_str)
                .collect();
            assert_eq!(replies, ["reply1", "reply2", "reply3"]);
            assert!(
                visible.iter().position(|id| id == "notice").unwrap()
                    < visible.iter().position(|id| id == "reply1").unwrap(),
                "retained closing boundary must not move a standalone notification"
            );
            assert_eq!(visible.iter().collect::<BTreeSet<_>>().len(), visible.len());
            assert!(
                projection
                    .turns()
                    .iter()
                    .all(|turn| !turn.segments[0].work_message_ids.contains(&"reply2".into()))
            );
        }
    }
}
