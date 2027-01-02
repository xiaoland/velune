use super::*;

#[test]
fn claude_compact_synthetic_sdk_message_uses_native_boundary_and_keeps_history() {
    let mut f = Fixture::new();
    let native_id = "00000000-0000-4000-8000-000000000001";
    f.session.native_id = Some(native_id.into());
    let projects = f.root.join("projects");
    std::fs::create_dir(&projects).unwrap();
    std::fs::write(projects.join(format!("{native_id}.jsonl")), [
        json!({"type":"user","uuid":"u","parentUuid":null,"message":{"content":"old question"}}),
        json!({"type":"system","uuid":"b","parentUuid":null,"logicalParentUuid":"u","subtype":"compact_boundary"}),
        json!({"type":"user","uuid":"s","parentUuid":"b","isCompactSummary":true,"message":{"content":"native summary"}}),
    ].into_iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
    f.session.message(Message {
        id: "u".into(),
        role: MessageRole::User,
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        blocks: vec![MessageBlock::Text {
            text: "old question".into(),
        }],
        completed: true,
        turn_settings: None,
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    });
    f.event(json!({"type":"system","subtype":"compact_boundary","uuid":"b"}));
    f.event(
        json!({"type":"user","uuid":"s","isSynthetic":true,"message":{"content":"native summary"}}),
    );
    let messages = &f.session.snapshot.as_ref().unwrap().messages;
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].id, "u");
    assert_eq!(messages[1].id, "b");
    assert_eq!(
        messages[1].blocks,
        vec![MessageBlock::ContextCompaction {
            text: "上下文已压缩\n\nnative summary".into()
        }]
    );
    let path = projects.join(format!("{native_id}.jsonl"));
    let native = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        native.replace("native summary", "changed native summary"),
    )
    .unwrap();
    f.event(json!({"type":"user","isSynthetic":true,"message":{"content":"unrelated metadata"}}));
    assert!(
        matches!(&f.session.snapshot.as_ref().unwrap().messages[1].blocks[0],
        MessageBlock::ContextCompaction {text} if text == "上下文已压缩\n\nnative summary")
    );
    assert_eq!(f.session.snapshot.as_ref().unwrap().messages.len(), 2);
    f.event(json!({"type":"system","subtype":"status","compact_result":"success"}));
    assert!(
        matches!(&f.session.snapshot.as_ref().unwrap().messages[1].blocks[0], MessageBlock::ContextCompaction {text} if text == "上下文已压缩\n\nnative summary")
    );
}

#[test]
fn claude_compaction_order_matches_cold_history_through_repeated_boundaries() {
    use crate::transcript::{TranscriptEvent, TranscriptProjection};
    let mut f = Fixture::new();
    let native_id = "00000000-0000-4000-8000-000000000002";
    f.session.native_id = Some(native_id.into());
    let projects = f.root.join("projects");
    std::fs::create_dir(&projects).unwrap();
    let mut records = Vec::new();
    let user = json!({"type":"user","uuid":"u","parentUuid":null,"message":{"content":"question"}});
    records.push(user);
    f.session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::UserTurn, false);
    f.session.message(serde_json::from_value(json!({"id":"u","role":"user","completed":true,"blocks":[{"kind":"text","text":"question"}]})).unwrap());
    let mut parent = "u".to_string();
    for (id, content) in [
        (
            "a1",
            json!([{"type":"text","text":"working"},{"type":"tool_use","id":"call1","name":"Shell"}]),
        ),
        (
            "a2",
            json!([{"type":"thinking","thinking":"checking"},{"type":"tool_use","id":"call2","name":"Read"}]),
        ),
        ("answer", json!([{"type":"text","text":"final answer"}])),
    ] {
        let record = json!({"type":"assistant","uuid":id,"parentUuid":parent,"message":{"id":id,"content":content,"stop_reason":if id == "answer" {"end_turn"} else {"tool_use"}}});
        f.event(record.clone());
        records.push(record);
        parent = id.into();
        if id == "answer" {
            break;
        }
        let boundary = format!("b-{id}");
        let summary = format!("s-{id}");
        let result = json!({"type":"user","uuid":format!("r-{id}"),"parentUuid":parent,"message":{"content":[{"type":"tool_result","tool_use_id":if id == "a1" {"call1"} else {"call2"},"content":"tool output"}]}});
        parent = format!("r-{id}");
        f.event(result.clone());
        records.push(result);
        if id == "a1" {
            f.event(json!({"type":"system","subtype":"status","status":"compacting"}));
            let snapshot = f.session.snapshot.as_ref().unwrap();
            let mut projection = TranscriptProjection::default();
            projection.apply(TranscriptEvent::Replace {
                messages: &snapshot.messages,
                executions: &snapshot.executions,
            });
            assert_eq!(projection.turns()[0].segments[0].work_message_ids.len(), 2);
        }
        let record = json!({"type":"system","subtype":"compact_boundary","uuid":boundary,"parentUuid":null,"logicalParentUuid":parent,"compactMetadata":{"trigger":"auto"}});
        f.event(record.clone());
        records.push(record);
        let record = json!({"type":"user","uuid":summary,"parentUuid":boundary,"isCompactSummary":true,"message":{"content":format!("summary {id}")}});
        f.event(record.clone());
        records.push(record);
        f.event(json!({"type":"system","subtype":"compact_boundary","uuid":boundary}));
        parent = summary;
    }
    let live = f.session.snapshot.as_ref().unwrap();
    let mut live_projection = TranscriptProjection::default();
    live_projection.apply(TranscriptEvent::Replace {
        messages: &live.messages,
        executions: &live.executions,
    });
    let turn = live_projection.turns().remove(0);
    assert_eq!(
        turn.segments[0].work_message_ids,
        ["a1", "b-a1", "a2", "b-a2"]
    );
    assert_eq!(
        turn.last_reply().map(|reply| reply.message_id.as_str()),
        Some("answer")
    );
    assert_eq!(live.messages.len(), 6);
    f.session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .finish(Some(TurnOutcome::Completed));
    f.session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::ContextMaintenance, false);
    for record in [
        json!({"type":"system","uuid":"manual","parentUuid":null,"logicalParentUuid":"answer","subtype":"compact_boundary","compactMetadata":{"trigger":"manual"}}),
        json!({"type":"user","uuid":"sm","parentUuid":"manual","isCompactSummary":true,"message":{"content":"manual summary"}}),
    ] {
        f.event(record.clone());
        records.push(record);
    }
    f.session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .finish(Some(TurnOutcome::Completed));
    f.session
        .snapshot
        .as_mut()
        .unwrap()
        .executions
        .begin(ExecutionKind::UserTurn, false);
    records.push(
        json!({"type":"user","uuid":"u2","parentUuid":"sm","message":{"content":"next question"}}),
    );
    f.session.message(serde_json::from_value(json!({"id":"u2","role":"user","completed":true,"blocks":[{"kind":"text","text":"next question"}]})).unwrap());
    let last = json!({"type":"assistant","uuid":"answer2","parentUuid":"u2","message":{"id":"answer2","content":"next answer","stop_reason":"end_turn"}});
    f.event(last.clone());
    records.push(last);
    let live = f.session.snapshot.as_ref().unwrap();
    live_projection.apply(TranscriptEvent::Replace {
        messages: &live.messages,
        executions: &live.executions,
    });
    let expanded: Vec<String> = live_projection
        .items()
        .into_iter()
        .flat_map(|item| match item {
            crate::conversation::TranscriptItem::Message { message_id, .. } => vec![message_id],
            crate::conversation::TranscriptItem::Work {
                turn_id,
                segment_id,
            } => {
                live_projection
                    .turns()
                    .into_iter()
                    .find(|turn| turn.id == turn_id)
                    .unwrap()
                    .segments
                    .into_iter()
                    .find(|segment| segment.id == segment_id)
                    .unwrap()
                    .work_message_ids
            }
        })
        .collect();
    assert_eq!(
        expanded,
        [
            "u", "a1", "b-a1", "a2", "b-a2", "answer", "manual", "u2", "answer2"
        ]
    );
    assert!(
        live_projection.turns()[1].segments[0]
            .work_message_ids
            .is_empty()
    );
    std::fs::write(
        projects.join(format!("{native_id}.jsonl")),
        records
            .into_iter()
            .map(|record| format!("{record}\n"))
            .collect::<String>(),
    )
    .unwrap();
    let history = crate::history::read(
        &crate::history::HistoryConfig {
            kind: crate::version::RuntimeKind::ClaudeCode,
            execution: f.session.config.execution.clone(),
            environment_settings: f.session.config.environment_settings.clone(),
            os_home: Some(f.root.to_path_buf()),
            binary: f.session.config.binary.clone(),
            node_binary: PathBuf::new(),
            resources_directory: f.root.to_path_buf(),
            root: projects,
            home: f.root.to_path_buf(),
        },
        "runtime",
        native_id,
    )
    .unwrap();
    assert_eq!(
        live.messages
            .iter()
            .map(|message| &message.id)
            .collect::<Vec<_>>(),
        history
            .messages
            .iter()
            .map(|message| &message.id)
            .collect::<Vec<_>>()
    );
    let mut cold_projection = TranscriptProjection::default();
    cold_projection.apply(TranscriptEvent::Replace {
        messages: &history.messages,
        executions: &history.executions,
    });
    assert_eq!(
        cold_projection.turns()[0].segments[0].work_message_ids,
        turn.segments[0].work_message_ids
    );
    assert_eq!(
        cold_projection.turns()[0]
            .last_reply()
            .map(|reply| &reply.message_id),
        turn.last_reply().map(|reply| &reply.message_id)
    );
    assert_eq!(cold_projection.items(), live_projection.items());
}
