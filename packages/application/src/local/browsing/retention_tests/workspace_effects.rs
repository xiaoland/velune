use super::*;

#[test]
fn ws_effect_receipt_keeps_applied_rejected_and_unattempted_read_states() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let before = core.cached_list();
    let references = [READ_STATE_ID, "synthetic:thread-1", "synthetic:thread-2"].map(|id| {
        let row = before
            .conversations
            .iter()
            .find(|row| row.conversation.id == id)
            .unwrap();
        let mut state = row.conversation.native_read_state.clone().unwrap();
        if id == "synthetic:thread-1" {
            state.revision = "stale".into();
        }
        crate::ConversationReference {
            runtime_id: "synthetic".into(),
            conversation_id: id.into(),
            native_read_state: Some(state),
            displayed_activity_unix_ms: None,
            displayed_content_version: None,
        }
    });
    let response = core.organize_conversations(
        references.into(),
        crate::ConversationOrganizationChange::MarkRead,
    );
    let directory = known_directory(core);
    assert_eq!(
        listed_row(&directory)
            .conversation
            .native_read_state
            .as_ref()
            .unwrap()
            .revision,
        "0001"
    );
    assert!(!listed_row(&directory).unread);
    let native: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("synthetic-read-state.json")).unwrap()).unwrap();
    assert_eq!(native, json!({"thread-0":[1,false]}));
    let receipt = serde_json::to_value(
        response.expect("an applied item needs a receipt even after a CAS conflict"),
    )
    .unwrap();
    assert_eq!(receipt["items"][0]["status"]["kind"], "applied");
    assert_eq!(
        receipt["items"][1]["status"]["failure"]["code"],
        "read_state_conflict"
    );
    assert_eq!(receipt["items"][2]["status"]["kind"], "notAttempted");
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ws_effect_receipt_separates_native_rename_from_refresh_failure() {
    let (mut app, root) = read_state_app();
    let response = app
        .runtime
        .rename_conversation("synthetic", READ_STATE_ID, "Renamed");
    let native: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("synthetic-management.json")).unwrap()).unwrap();
    assert_eq!(native["thread-0"]["name"], "Renamed");
    let receipt =
        serde_json::to_value(response.expect("native rename succeeded before the failed read"))
            .unwrap();
    assert_eq!(receipt["effect"]["kind"], "applied");
    assert_eq!(receipt["listing"]["kind"], "failed");
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ws_effect_receipt_keeps_confirmed_segment_deletion_when_link_write_fails() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let segments = [READ_STATE_ID, "synthetic:thread-1"].map(|native| {
        crate::config::ConversationSegmentReference {
            runtime_instance_id: "synthetic".into(),
            runtime_type_id: RuntimeKind::Codex166,
            native_conversation_id: native.into(),
            cwd: None,
            cutoff: (native == READ_STATE_ID).then(|| crate::config::ConversationCutoff {
                message_count: 0,
                prefix_digest: crate::local::continuation::prefix_digest(&[]).unwrap(),
            }),
            handoff: None,
            imported: None,
            excluded_message_ids: Default::default(),
            message_origins: Default::default(),
            deleted: false,
        }
    });
    core.store_links(vec![crate::config::ConversationLink {
        id: "linked".into(),
        segments: segments.into(),
    }])
    .unwrap();
    assert_eq!(
        core.repository.load_conversation_links().unwrap(),
        core.conversation_links
    );
    let runtime = core.runtime_instances[0].clone();
    fs::write(root.join("reject-management-delete"), []).unwrap();
    let blocker = crate::repository::commit_failure_path(&root.join("conversation-links.json"));
    fs::create_dir(&blocker).unwrap();
    let response = core.delete_conversation("synthetic", "linked");
    let native: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("synthetic-management.json")).unwrap()).unwrap();
    assert_eq!(native, json!({"thread-0":{"deleted":true}}));
    let receipt =
        serde_json::to_value(response.expect("confirmed segment survives a failed link commit"))
            .unwrap();
    assert_eq!(receipt["segments"][0]["status"]["kind"], "deleted");
    assert_eq!(receipt["segments"][1]["status"]["kind"], "rejected");
    assert_eq!(receipt["association"]["kind"], "pending");
    drop(app);
    fs::remove_dir(blocker).unwrap();
    fs::remove_file(root.join("reject-management-delete")).unwrap();
    let mut reopened = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    reopened.runtime.runtime_instances = vec![runtime];
    let recovered = reopened
        .runtime
        .delete_conversation("synthetic", "linked")
        .unwrap();
    assert!(recovered.complete());
    assert!(matches!(
        recovered.segments[0].status,
        velune_application_api::SegmentEffect::Deleted {
            evidence: velune_application_api::DeletionEvidence::ConfirmedAbsent,
        }
    ));
    assert_eq!(
        fs::read_to_string(root.join("synthetic-delete-calls")).unwrap(),
        "thread-0\nthread-1\nthread-1\n"
    );
    assert!(
        reopened
            .runtime
            .repository
            .load_conversation_links()
            .unwrap()
            .is_empty()
    );
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ws_effect_receipt_rechecks_a_single_delete_after_confirmation_fails() {
    use velune_application_api::{DeletionEvidence, SegmentEffect};
    let (mut app, root) = read_state_app();
    app.runtime
        .open_conversation("synthetic", READ_STATE_ID)
        .unwrap();
    assert!(app.runtime.native_snapshot().is_some());
    fs::write(root.join("fail-list-after-delete"), []).unwrap();
    let first = app
        .runtime
        .delete_conversation("synthetic", READ_STATE_ID)
        .unwrap();
    let native: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("synthetic-management.json")).unwrap()).unwrap();
    assert_eq!(native["thread-0"]["deleted"], true);
    assert!(
        matches!(&first.segments[0].status, SegmentEffect::Partial { pending } if pending.phase == "native_confirmation")
    );
    assert!(!first.complete());
    assert!(app.runtime.native_snapshot().is_none());

    fs::remove_file(root.join("fail-management-list")).unwrap();
    let retry = app
        .runtime
        .delete_conversation("synthetic", READ_STATE_ID)
        .unwrap();
    assert!(matches!(
        retry.segments[0].status,
        SegmentEffect::Deleted {
            evidence: DeletionEvidence::ConfirmedAbsent
        }
    ));
    assert!(retry.complete());
    assert_eq!(
        fs::read_to_string(root.join("synthetic-delete-calls")).unwrap(),
        "thread-0\n"
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ws_effect_receipt_keeps_native_archive_effect_when_store_and_listing_fail() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let archived = "synthetic:thread-archive";
    core.show_archived_conversations(true).unwrap();
    core.organization
        .conversations
        .push(crate::config::ConversationMarks {
            conversation_id: archived.into(),
            archived_at_unix_ms: Some(1),
            ..Default::default()
        });
    core.marks_index.take();
    fs::create_dir(crate::repository::commit_failure_path(
        &root.join("conversation-organization.json"),
    ))
    .unwrap();
    fs::write(root.join("fail-list-after-archive"), []).unwrap();
    let result = core
        .organize_conversations(
            vec![crate::ConversationReference {
                runtime_id: "synthetic".into(),
                conversation_id: archived.into(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            crate::ConversationOrganizationChange::Unarchive,
        )
        .unwrap();
    let confirmed: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("synthetic-management.json")).unwrap()).unwrap();
    assert_eq!(confirmed["thread-archive"]["archived"], false);
    assert!(
        matches!(&result.items[0].status, velune_application_api::OrganizationItemStatus::Partial {
        evidence: velune_application_api::OrganizationEvidence::NativeApplied, pending,
    } if pending.phase == "organization_store")
    );
    assert!(
        matches!(&result.listing, velune_application_api::ConversationListing::Failed { failure }
            if core.history_failures.borrow().iter().any(|observation|
                observation.runtime_id == "synthetic" && &observation.failure == failure))
    );
    assert_eq!(
        core.organization.conversations[0].archived_at_unix_ms,
        Some(1)
    );
    drop(app);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn ws_effect_receipt_does_not_infer_read_success_from_a_missing_native_receipt() {
    let (mut app, root) = read_state_app();
    let core = &mut app.runtime;
    let before = core.cached_list();
    let row = listed_row(&before);
    fs::write(root.join("omit-read-state-receipt"), []).unwrap();
    let result = core
        .organize_conversations(
            vec![crate::ConversationReference {
                runtime_id: "synthetic".into(),
                conversation_id: READ_STATE_ID.into(),
                native_read_state: row.conversation.native_read_state.clone(),
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            crate::ConversationOrganizationChange::MarkRead,
        )
        .unwrap();
    assert!(
        matches!(&result.items[0].status, velune_application_api::OrganizationItemStatus::Unknown {
        failure,
    } if failure.code == "runtime_operation_indeterminate")
    );
    assert!(listed_row(&core.cached_list()).unread);
    assert!(!listed_row(&core.list().unwrap()).unread);
    drop(app);
    fs::remove_dir_all(root).unwrap();
}
