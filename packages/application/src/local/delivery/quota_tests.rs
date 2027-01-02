use super::*;
fn header(runtime: &str) -> ConversationSnapshot {
    serde_json::from_value(serde_json::json!({
            "revision":1,"conversation":{"id":"conversation","title":{"source":"untitled"},"runtimeId":"origin"},
            "contextRuntimeId":runtime,"resourceId":null,"modelRecordKey":null,"runState":"idle",
            "messages":[],"transcriptTurns":[],"transcriptItems":[],"transcriptOutline":[],"transcriptMessageIdentities":[],
            "actions":{"canSend":true,"canCancel":false,"canSwitch":true}
        })).unwrap()
}
#[test]
fn quota_uses_the_latest_delivered_context_of_a_logical_conversation() {
    let mut delivery = TranscriptDelivery::new();
    let observed = BTreeSet::new();
    delivery.snapshot(header("codex"), &observed, WindowDelivery::default());
    delivery.snapshot(header("pi"), &observed, WindowDelivery::default());
    assert_eq!(
        delivery
            .quota_record("conversation")
            .unwrap()
            .context_runtime_id,
        "pi"
    );
    assert!(delivery.quota_record("missing").is_none());
}

fn text_message(id: &str, text: &str) -> Message {
    Message {
        completed: true,
        id: id.into(),
        role: MessageRole::Assistant,
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        blocks: vec![MessageBlock::Text { text: text.into() }],
        turn_settings: None,
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    }
}

#[test]
fn rebuilding_a_view_at_the_same_sequence_changes_its_payload_stamp() {
    let tool_message = |output: &str| Message {
        blocks: vec![MessageBlock::Tool {
            tool_id: Some("tool".into()),
            title: "Generate a report".into(),
            state: velune_conversation::ToolState::Completed,
            interrupted: false,
            activity: None,
            output: Some(output.into()),
            conversation_id: None,
        }],
        ..text_message("message", "")
    };
    let mut snapshot = header("runtime");
    let old_output = "a".repeat(INLINE_PAYLOAD_LIMIT + 1);
    let new_output = "b".repeat(old_output.len());
    snapshot.messages = vec![
        tool_message(&old_output),
        text_message("unchanged", "reply"),
    ];
    let mut delivery = TranscriptDelivery::new();
    let observed = BTreeSet::new();
    let message_ids = ["message".into(), "unchanged".into()];
    let first = delivery.snapshot(snapshot.clone(), &observed, WindowDelivery::default());
    assert!(matches!(
        first.messages[0].blocks.as_slice(),
        [DeliveredBlock::Tool {
            output: Some(MessagePayload::Deferred { .. }),
            ..
        }]
    ));
    assert!(matches!(
        delivery.update(
            Some(snapshot.clone()),
            first.cursor,
            &observed,
            WindowDelivery::default()
        ),
        SnapshotUpdate::Unchanged
    ));
    let first_payload = delivery.payloads("runtime", "conversation", &message_ids);
    assert_eq!(first_payload[0].stamp, first.messages[0].stamp);

    delivery.trim_to(0, &observed, false);
    snapshot.messages[0] = tool_message(&new_output);
    let SnapshotUpdate::Changed { snapshot: rebuilt } = delivery.update(
        Some(snapshot.clone()),
        first.cursor,
        &observed,
        WindowDelivery::default(),
    ) else {
        panic!("a cursor from an evicted view must receive a complete replacement");
    };
    assert_eq!(rebuilt.base, None);
    assert_eq!(rebuilt.cursor.sequence, first.cursor.sequence);
    assert_ne!(rebuilt.cursor.generation, first.cursor.generation);
    assert_eq!(rebuilt.messages[0].id, first.messages[0].id);
    assert_eq!(rebuilt.messages[0].blocks, first.messages[0].blocks);
    let latest_payload = delivery.payloads("runtime", "conversation", &message_ids);
    assert_eq!(latest_payload[0].stamp, rebuilt.messages[0].stamp);
    assert_ne!(latest_payload[0].stamp, first.messages[0].stamp);
    assert_ne!(latest_payload[0].blocks, first_payload[0].blocks);

    snapshot.messages[0] = tool_message(&old_output);
    let SnapshotUpdate::Changed { snapshot: delta } = delivery.update(
        Some(snapshot),
        rebuilt.cursor,
        &observed,
        WindowDelivery::default(),
    ) else {
        panic!("a subsequent edit must be delivered as an incremental change");
    };
    assert_eq!(delta.base, Some(rebuilt.cursor));
    assert_eq!(delta.message_ids, message_ids);
    assert_eq!(delta.messages.len(), 1);
    assert_eq!(delta.messages[0].id, rebuilt.messages[0].id);
    assert_ne!(delta.messages[0].stamp, rebuilt.messages[0].stamp);
    let final_payload = delivery.payloads("runtime", "conversation", &message_ids);
    assert_eq!(final_payload[0].stamp, delta.messages[0].stamp);
    assert_eq!(final_payload[1].stamp, rebuilt.messages[1].stamp);
}

#[test]
fn transcript_delivery_distinguishes_typed_lists_from_file_attachments() {
    let body = "请核对";
    let files = [std::path::PathBuf::from("/tmp/report.txt")];
    let wire_with_file = super::super::attachments::compose_text(body, &files);
    let wire_with_typed_list = super::super::attachments::compose_text(&wire_with_file, &[]);
    let mut snapshot = header("pi");
    snapshot.messages = [
        text_message("plain", &wire_with_typed_list),
        text_message("attached", &wire_with_file),
    ]
    .into_iter()
    .map(|mut message| {
        message.role = MessageRole::User;
        message
    })
    .collect();

    let transcript =
        TranscriptDelivery::new().snapshot(snapshot, &BTreeSet::new(), WindowDelivery::default());
    assert_eq!(
        transcript.messages[0].blocks,
        [DeliveredBlock::Text {
            text: wire_with_file
        }]
    );
    assert_eq!(
        transcript.messages[1].blocks,
        [
            DeliveredBlock::Text { text: body.into() },
            DeliveredBlock::File {
                path: "/tmp/report.txt".into(),
                bytes: None,
            }
        ]
    );
}

#[test]
fn client_records_are_delivered_as_work_or_system_in_full_updates_and_payloads() {
    let mut snapshot = header("pi");
    let mut parent = text_message("directive", "parent asks child to check");
    parent.role = MessageRole::User;
    let mut returned = text_message("returned", "**child report**");
    returned.role = MessageRole::Client;
    let mut background = text_message("background", "task finished");
    background.role = MessageRole::Client;
    background.blocks = vec![MessageBlock::Notice {
        text: "task finished".into(),
    }];
    let mut extension = text_message("independent", "other extension");
    extension.role = MessageRole::Client;
    let mut command = text_message("command", "unused");
    let command_output = "command output\n".repeat(INLINE_PAYLOAD_LIMIT);
    command.role = MessageRole::Client;
    command.blocks = vec![
        MessageBlock::Tool {
            interrupted: false,
            activity: None,
            tool_id: None,
            title: "本地命令".into(),
            state: crate::conversation::ToolState::Failed,
            output: Some(command_output.clone()),
            conversation_id: None,
        },
        MessageBlock::Notice {
            text: "退出码：7".into(),
        },
    ];
    snapshot.messages = vec![parent, returned, background, extension, command];
    snapshot.work_notification_ids = vec!["returned".into()];

    let mut delivery = TranscriptDelivery::new();
    let observed = BTreeSet::new();
    let full = delivery.snapshot(snapshot.clone(), &observed, WindowDelivery::default());
    assert_eq!(
        full.message_ids,
        [
            "directive",
            "returned",
            "background",
            "independent",
            "command"
        ]
    );
    assert_eq!(
        full.messages
            .iter()
            .map(|m| m.role.clone())
            .collect::<Vec<_>>(),
        [
            MessageRole::User,
            MessageRole::Tool,
            MessageRole::System,
            MessageRole::System,
            MessageRole::System,
        ]
    );
    assert_eq!(
        full.messages[1].blocks,
        [DeliveredBlock::Text {
            text: "**child report**".into()
        }]
    );

    let command_blocks = &full.messages[4].blocks;
    assert!(matches!(
        &command_blocks[0],
        DeliveredBlock::Tool {
            state: crate::conversation::ToolState::Failed,
            output: Some(MessagePayload::Deferred { .. }),
            ..
        }
    ));
    assert_eq!(
        command_blocks[1],
        DeliveredBlock::Notice {
            text: "退出码：7".into(),
        }
    );

    let command_payload = delivery.payloads("pi", "conversation", &["command".into()]);
    assert_eq!(command_payload[0].role, MessageRole::System);
    assert!(
        matches!(&command_payload[0].blocks[0], DeliveredBlock::Tool {
            output: Some(MessagePayload::Inline { text }), ..
        } if text == &command_output)
    );

    snapshot.work_notification_ids.push("background".into());
    let SnapshotUpdate::Changed { snapshot: delta } = delivery.update(
        Some(snapshot),
        full.cursor,
        &observed,
        WindowDelivery::default(),
    ) else {
        panic!("a change to the delivered role must update the cached message");
    };
    assert_eq!(delta.message_ids, full.message_ids);
    assert_eq!(delta.messages.len(), 1);
    assert_eq!(delta.messages[0].id, "background");
    assert_eq!(delta.messages[0].role, MessageRole::Tool);
    assert_eq!(
        delta.messages[0].blocks,
        [DeliveredBlock::Notice {
            text: "task finished".into()
        }]
    );
    assert_eq!(
        delivery.payloads("pi", "conversation", &["background".into()]),
        delta.messages
    );
}

#[test]
fn delivery_budget_evicts_oldest_complete_messages_but_keeps_newest_payloads() {
    let mut first = header("synthetic");
    first.conversation.id = "first".into();
    first.messages = vec![text_message("message", "old payload")];
    let mut latest = header("synthetic");
    latest.conversation.id = "latest".into();
    latest.messages = vec![text_message("message", "new payload")];
    let mut delivery = TranscriptDelivery::new();
    let observed = BTreeSet::new();
    delivery.snapshot(first, &observed, WindowDelivery::default());
    delivery.snapshot(latest, &observed, WindowDelivery::default());
    delivery.views[0].message_bytes = 40;
    delivery.views[1].message_bytes = 40;
    delivery.retained_message_bytes = 80;

    delivery.trim_to(64, &observed, true);

    assert_eq!(delivery.views.len(), 1);
    assert_eq!(delivery.views[0].conversation_id, "latest");
    let payloads = delivery.payloads("synthetic", "latest", &["message".into()]);
    assert_eq!(payloads.len(), 1);
    assert_eq!(
        payloads[0].blocks,
        vec![DeliveredBlock::Text {
            text: "new payload".into()
        }]
    );
    assert!(
        delivery
            .payloads("synthetic", "first", &["message".into()])
            .is_empty()
    );
}

#[test]
fn visible_delivery_views_exceed_soft_count_and_byte_targets_until_released() {
    let mut first = header("runtime");
    first.conversation.id = "first".into();
    let mut second = header("runtime");
    second.conversation.id = "second".into();
    let visible = BTreeSet::from([
        ("runtime".into(), "first".into()),
        ("runtime".into(), "second".into()),
    ]);
    let mut delivery = TranscriptDelivery::new();
    delivery.snapshot(first, &visible, WindowDelivery::default());
    delivery.snapshot(second, &visible, WindowDelivery::default());
    delivery.views[0].message_bytes = 40;
    delivery.views[1].message_bytes = 40;
    delivery.retained_message_bytes = 80;

    delivery.trim_to(64, &visible, false);
    assert_eq!(delivery.views.len(), 2);
    assert_eq!(delivery.retained_message_bytes, 80);

    let remaining = BTreeSet::from([("runtime".into(), "second".into())]);
    delivery.trim_to(64, &remaining, false);
    assert_eq!(delivery.views.len(), 1);
    assert_eq!(delivery.views[0].conversation_id, "second");
    assert_eq!(delivery.retained_message_bytes, 40);

    let mut all_visible = BTreeSet::new();
    for index in 0..RETAINED_VIEWS + 1 {
        all_visible.insert(("runtime".into(), format!("visible-{index}")));
    }
    let mut many = TranscriptDelivery::new();
    for index in 0..RETAINED_VIEWS + 1 {
        let mut snapshot = header("runtime");
        snapshot.conversation.id = format!("visible-{index}");
        many.snapshot(snapshot, &all_visible, WindowDelivery::default());
    }
    assert_eq!(many.views.len(), RETAINED_VIEWS + 1);
}

#[test]
fn last_oversized_view_is_reclaimed_on_release_but_current_payload_is_retained() {
    let mut snapshot = header("runtime");
    snapshot.conversation.id = "large".into();
    let observed = BTreeSet::from([("runtime".into(), "large".into())]);
    let mut delivery = TranscriptDelivery::new();
    delivery.snapshot(snapshot.clone(), &observed, WindowDelivery::default());
    delivery.views[0].message_bytes = RETAINED_MESSAGE_BYTES + 1;
    delivery.retained_message_bytes = RETAINED_MESSAGE_BYTES + 1;

    delivery.trim_for_observations(&observed);
    assert_eq!(
        delivery.views.len(),
        1,
        "visible oversized view is protected"
    );
    delivery.trim_for_observations(&BTreeSet::new());
    assert!(
        delivery.views.is_empty(),
        "released oversized view is reclaimed"
    );

    delivery.snapshot(snapshot, &BTreeSet::new(), WindowDelivery::default());
    delivery.views[0].message_bytes = RETAINED_MESSAGE_BYTES + 1;
    delivery.retained_message_bytes = RETAINED_MESSAGE_BYTES + 1;
    delivery.trim(&BTreeSet::new(), true);
    assert_eq!(
        delivery.views.len(),
        1,
        "a just-read payload stays available"
    );
}
