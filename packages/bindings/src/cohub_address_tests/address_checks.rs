use super::*;

pub(super) fn check_source_issue<T>(
    operation: &str,
    address: &str,
    result: Result<T, BindingError>,
    source_issue: &str,
) {
    if matches!(address, ACCOUNT | CURRENT) {
        let Err(error) = result else {
            panic!("{operation} unexpectedly succeeded for {address}");
        };
        assert!(
            error.to_string().contains(source_issue),
            "{operation}: {error}"
        );
    } else {
        check(operation, address, result, |_| unreachable!(), false);
    }
}

pub(super) fn check_settled_controls(app: &VeluneApplication, address: &str) {
    let id = || address.into();
    let thread = || CONVERSATION.into();
    let turn = || ComposedTurn {
        ignore_daily_limit: false,
        text: "Synthetic follow-up".into(),
        effort: None,
        permission_mode: None,
        attachments: Vec::new(),
    };
    let message = || BindingMessageReference {
        runtime_id: id(),
        conversation_id: thread(),
        message_id: "cohub-user:address-fixture".into(),
    };
    check_source_issue(
        "cancel",
        address,
        app.cancel(id(), thread()),
        "会话执行尚未准备",
    );
    check_source_issue(
        "resume_turn",
        address,
        app.resume_turn(id(), thread(), None, None, None),
        "当前会话不能继续",
    );
    check_source_issue(
        "steer_turn",
        address,
        app.steer_turn(id(), thread(), turn(), None, None),
        "当前没有运行中的轮次，请直接发送",
    );
    check_source_issue(
        "reply_runtime_interaction",
        address,
        app.reply_runtime_interaction(
            id(),
            thread(),
            "expired-interaction".into(),
            RuntimeInteractionReply::Cancel,
        ),
        "此审批已被处理或已失效",
    );
    check_source_issue(
        "send_queue",
        address,
        app.send_queue(
            id(),
            thread(),
            SendQueueOperation::Move {
                id: "cohub-queued:done".into(),
                index: 0,
                expected_revision: None,
            },
            None,
        ),
        "Cohub 排队消息由服务端排序",
    );
    check_source_issue(
        "edit_message",
        address,
        app.edit_message(
            message(),
            EditPlacement::InPlace,
            None,
            turn(),
            ":".into(),
            None,
        ),
        "此会话包含 Cohub 历史，不能编辑消息",
    );
    check_source_issue(
        "edit_message_with_runtime",
        address,
        app.edit_message_with_runtime(
            message(),
            EditPlacement::InPlace,
            None,
            None,
            turn(),
            ":".into(),
            None,
            None,
        ),
        "此会话包含 Cohub 历史，不能编辑消息",
    );
    check_source_issue(
        "delete_user_message",
        address,
        app.delete_user_message(id(), thread(), message().message_id, false, ":".into()),
        "此会话包含 Cohub 历史，不能编辑消息",
    );
    check_source_issue(
        "fork_conversation",
        address,
        app.fork_conversation(id(), thread(), "not-a-branch-point".into()),
        "会话当前不能分叉",
    );
}

pub(super) fn check_watch_bindings(app: &VeluneApplication, address: &str) {
    let watch = || {
        vec![ConversationWatch {
            observation_cursor: 0,
            runtime_id: address.into(),
            conversation_id: CONVERSATION.into(),
            since: TranscriptCursor {
                generation: 0,
                sequence: 0,
            },
        }]
    };
    for notice in [
        app.await_changes(None, None, watch(), 500),
        app.await_changes_with_data(None, None, watch(), Vec::new(), 500),
    ] {
        let changes = notice.unwrap().conversations;
        if matches!(address, CURRENT | ACCOUNT) {
            let [change] = changes.as_slice() else {
                panic!("missing change for {address}");
            };
            assert_eq!(change.runtime_id, address);
            assert_eq!(change.conversation_id, CONVERSATION);
            let SnapshotUpdate::Changed { snapshot } = &change.update else {
                panic!("expected fresh history for {address}");
            };
            assert_eq!(snapshot.conversation.runtime_id, ACCOUNT);
            assert_eq!(snapshot.message_ids, ["cohub-user:address-fixture"]);
        } else {
            let [change] = changes.as_slice() else {
                panic!("invalid watch must report its own failure for {address}");
            };
            assert_eq!(change.runtime_id, address);
            assert!(
                matches!(change.update, SnapshotUpdate::Unchanged),
                "invalid watch delivered a transcript for {address}"
            );
            assert!(
                change
                    .observation
                    .as_ref()
                    .is_some_and(|status| status.failure.is_some()),
                "invalid watch must report a failure for {address}"
            );
        }
    }
}

pub(super) fn check_history_delivery_bindings(
    app: &VeluneApplication,
    address: &str,
    root: &TempRoot,
) {
    let id = || address.into();
    let thread = || CONVERSATION.into();
    let message_id = || "cohub-user:address-fixture".into();
    let stamp = || {
        app.message_payloads(ACCOUNT.into(), thread(), vec![message_id()])
            .unwrap()[0]
            .stamp
    };
    let message = || HistoryPageMessageReference {
        id: message_id(),
        stamp: stamp(),
    };
    let file = || TranscriptFileSource::Attachment { block_index: 1 };
    let unsupported = "Cohub 当前未提供此操作";
    check_source_issue(
        "read_attachment",
        address,
        app.read_attachment(id(), thread(), message_id(), 1),
        unsupported,
    );
    check_source_issue(
        "read_delivered_attachment",
        address,
        app.read_delivered_attachment(id(), thread(), message_id(), 1, stamp()),
        unsupported,
    );
    check_source_issue(
        "read_delivered_attachment_range",
        address,
        app.read_delivered_attachment_range(
            id(),
            thread(),
            message_id(),
            1,
            stamp(),
            AttachmentRange {
                offset: 0,
                length: 2,
            },
        ),
        unsupported,
    );
    check_source_issue(
        "read_transcript_file",
        address,
        app.read_transcript_file(id(), thread(), message(), file(), None),
        unsupported,
    );
    check_source_issue(
        "open_transcript_file",
        address,
        app.open_transcript_file(
            id(),
            thread(),
            message(),
            file(),
            root.dir("local-cache").to_string_lossy().into_owned(),
        ),
        unsupported,
    );
    check_source_issue(
        "open_transcript_link",
        address,
        app.open_transcript_link(
            id(),
            thread(),
            message(),
            format!("{}#L12", root.join("synthetic-host-note.txt").display()),
            root.dir("local-cache").to_string_lossy().into_owned(),
        ),
        unsupported,
    );
    assert_eq!(
        std::fs::read_dir(root.dir("local-cache")).unwrap().count(),
        0
    );
    check(
        "open_native_conversation",
        address,
        app.open_native_conversation(id(), thread()),
        |url| {
            assert!(url.unwrap().ends_with("/spaces/space/sessions/session"));
        },
        false,
    );
}

pub(super) fn check_handoff_bindings(app: &VeluneApplication, address: &str) {
    let id = || address.into();
    let thread = || CONVERSATION.into();
    let turn = || ComposedTurn {
        ignore_daily_limit: false,
        text: "Synthetic handoff".into(),
        effort: None,
        permission_mode: None,
        attachments: Vec::new(),
    };
    check_source_issue(
        "begin_handoff_summary",
        address,
        app.begin_handoff_summary(id(), thread(), CURRENT.into(), None, None),
        "接续预检已过期或来源已改变",
    );
    check_source_issue(
        "queue_handoff_summary",
        address,
        app.queue_handoff_summary(
            BindingQueuedHandoffSummary {
                source_runtime_id: id(),
                conversation_id: thread(),
                target_runtime_id: CURRENT.into(),
                selection: None,
                turn: turn(),
                summary_model: None,
                effort: None,
            },
            None,
        ),
        "接续预检已过期或来源已改变",
    );
    check_source_issue(
        "send_prepared_handoff_cancellable",
        address,
        app.send_prepared_handoff_cancellable(
            id(),
            thread(),
            CURRENT.into(),
            None,
            turn(),
            "expired-token".into(),
            VeluneSendCancellation::new(),
        ),
        "摘要凭据已过期或与当前来源、目标不匹配",
    );
    check_source_issue(
        "retry_queued_handoff_summary",
        address,
        app.retry_queued_handoff_summary(id(), thread(), "expired-queue-item".into(), None, None),
        "此消息不再需要摘要",
    );
}

pub(super) fn check_capability_issue<T>(
    operation: &str,
    address: &str,
    result: Result<T, BindingError>,
    configured_issue: &str,
) {
    if address == ACCOUNT {
        let Err(error) = result else {
            panic!("{operation} accepted the unsupported capability");
        };
        assert!(
            error.to_string().contains(configured_issue),
            "{operation}: {error}"
        );
    } else {
        check(operation, address, result, |_| unreachable!(), true);
    }
}
