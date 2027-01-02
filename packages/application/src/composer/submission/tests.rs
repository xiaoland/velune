use super::*;

fn bound_input(store: &ComposerInputs) -> ComposerInput {
    let binding = store
        .stored
        .state
        .bindings
        .iter()
        .find(|binding| binding.context == ComposerContextKey::NewConversation)
        .expect("new-conversation binding");
    store
        .stored
        .state
        .inputs
        .iter()
        .find(|input| input.id == binding.input_id)
        .expect("bound input")
        .clone()
}

fn save_bound(store: &mut ComposerInputs, content: ComposerInputContent) {
    let input = bound_input(store);
    store
        .operate(ComposerInputOperation::Save {
            input_id: input.id,
            expected_revision: Some(input.revision),
            content,
        })
        .unwrap();
}

fn registration(store: &ComposerInputs) -> ComposerSubmissionRegistration {
    let input = bound_input(store);
    assert!(nonempty(&input.content));
    ComposerSubmissionRegistration {
        submission_id: composer_submission_id(identity()),
        context: ComposerContextKey::NewConversation,
        input_id: input.id.clone(),
        expected_revision: input.revision,
        content: input.content,
    }
}

fn prepare_registration(store: &mut ComposerInputs, text: &str) -> ComposerSubmissionRegistration {
    save_bound(
        store,
        ComposerInputContent {
            text: text.into(),
            attachments: vec![],
        },
    );
    registration(store)
}

fn register(store: &mut ComposerInputs, registration: ComposerSubmissionRegistration) {
    store
        .operate(ComposerInputOperation::RegisterSubmission { registration })
        .unwrap();
}

fn begin(store: &mut ComposerInputs, id: &str) {
    store
        .operate(ComposerInputOperation::BeginSubmission {
            submission_id: id.into(),
        })
        .unwrap();
}

fn resolve(store: &mut ComposerInputs, id: &str, status: Status) {
    resolve_with_queue_evidence(store, id, status, None);
}

fn resolve_with_queue_evidence(
    store: &mut ComposerInputs,
    id: &str,
    status: Status,
    queued: Option<bool>,
) {
    store
        .operate(ComposerInputOperation::ResolveSubmission {
            submission_id: id.into(),
            status,
            conversation_id: None,
            queued,
        })
        .unwrap();
}

fn query(id: &str, original: Option<ComposerSubmissionRegistration>) -> ComposerInputOperation {
    ComposerInputOperation::QuerySubmission {
        submission_id: id.into(),
        original,
    }
}

fn observe_evidence(store: &mut ComposerInputs, queued: &[&str], session: &[&str]) {
    let queued = queued.iter().map(|id| (*id).to_owned()).collect();
    let session = session.iter().map(|id| (*id).to_owned()).collect();
    store
        .observe_submission_evidence(&queued, &session)
        .unwrap();
}

fn observe_queue(store: &mut ComposerInputs, ids: &[&str]) {
    observe_evidence(store, ids, &[]);
}

fn observe_session(store: &mut ComposerInputs, ids: &[&str]) {
    observe_evidence(store, &[], ids);
}

#[test]
fn device_clock_skew_does_not_control_registration_or_dispatch() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let mut record = prepare_registration(&mut store, "clock-skewed device");
    record.submission_id = format!("submission:{}:{}", timestamp() + 120_000, identity());
    let id = record.submission_id.clone();
    register(&mut store, record);
    begin(&mut store, &id);
    assert_eq!(
        store.stored.submission_receipt(&id).unwrap().status,
        Status::Dispatching
    );
}

#[test]
fn host_registration_time_controls_dispatch_expiry() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let record = prepare_registration(&mut store, "host timed registration");
    let id = record.submission_id.clone();
    register(&mut store, record);
    let stored = std::sync::Arc::get_mut(&mut store.stored).unwrap();
    stored
        .drafts
        .submissions
        .get_mut(&id)
        .unwrap()
        .registered_at = timestamp() - RECEIPT_LIFETIME_MS - 1;
    assert!(
        store
            .operate(ComposerInputOperation::BeginSubmission { submission_id: id })
            .is_err()
    );
}

#[test]
fn expired_terminal_credentials_still_seal_their_id() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let expired = composer_submission_id(identity());
    {
        let stored = std::sync::Arc::get_mut(&mut store.stored).unwrap();
        let mut tombstone = DeliveryRecord::tombstone(Status::NotSent);
        tombstone.status_at = timestamp() - RECEIPT_LIFETIME_MS - 1;
        stored.drafts.submissions.insert(expired.clone(), tombstone);
        stored.prune_submissions();
    }
    assert!(!store.stored.drafts.submissions.contains_key(&expired));
    assert_eq!(
        store.stored.submission_receipt(&expired).unwrap().status,
        Status::NotSent
    );
    let mut delayed = prepare_registration(&mut store, "delayed duplicate");
    delayed.submission_id = expired;
    assert!(
        store
            .operate(ComposerInputOperation::RegisterSubmission {
                registration: delayed,
            })
            .is_err()
    );
}

#[test]
fn terminal_receipts_are_evicted_before_a_new_send_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    {
        let stored = std::sync::Arc::get_mut(&mut store.stored).unwrap();
        for _ in 0..MAX_SUBMISSIONS {
            stored.drafts.submissions.insert(
                composer_submission_id(identity()),
                DeliveryRecord::tombstone(Status::Accepted),
            );
        }
    }
    let record = prepare_registration(&mut store, "new send must fit");
    let id = record.submission_id.clone();
    register(&mut store, record);
    assert_eq!(
        store.stored.submission_receipt(&id).unwrap().status,
        Status::Registered
    );
    assert_eq!(
        store
            .stored
            .drafts
            .submissions
            .values()
            .filter(|record| matches!(record.status, Status::Accepted | Status::NotSent))
            .count(),
        MAX_SUBMISSIONS - 1
    );
}

#[test]
fn live_dispatches_still_bound_registration_capacity() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    {
        let stored = std::sync::Arc::get_mut(&mut store.stored).unwrap();
        for _ in 0..MAX_SUBMISSIONS {
            stored.drafts.submissions.insert(
                composer_submission_id(identity()),
                DeliveryRecord::tombstone(Status::Dispatching),
            );
        }
    }
    let record = prepare_registration(&mut store, "live capacity remains bounded");
    let error = store
        .operate(ComposerInputOperation::RegisterSubmission {
            registration: record,
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "发送登记已满，请先结清已有发送");
}

#[test]
fn compact_submission_seals_are_bounded_and_evict_the_oldest() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let oldest = composer_submission_id(identity());
    {
        let stored = std::sync::Arc::get_mut(&mut store.stored).unwrap();
        for index in 0..MAX_SUBMISSIONS {
            let id = if index == 0 {
                oldest.clone()
            } else {
                composer_submission_id(identity())
            };
            stored.drafts.retired_submissions.insert(
                id,
                RetiredSubmission {
                    status: Status::Accepted,
                    retired_at: index as i64,
                },
            );
        }
        let newest = composer_submission_id(identity());
        stored
            .drafts
            .submissions
            .insert(newest.clone(), DeliveryRecord::tombstone(Status::Accepted));
        stored.retire_submission(&newest);
    }
    assert_eq!(
        store.stored.drafts.retired_submissions.len(),
        MAX_SUBMISSIONS
    );
    assert!(
        !store
            .stored
            .drafts
            .retired_submissions
            .contains_key(&oldest),
        "the compact seal cache must evict its oldest entry"
    );
}

#[test]
fn unknown_records_do_not_count_against_terminal_receipt_capacity() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    {
        let stored = std::sync::Arc::get_mut(&mut store.stored).unwrap();
        for _ in 0..MAX_SUBMISSIONS {
            stored.drafts.submissions.insert(
                composer_submission_id(identity()),
                DeliveryRecord::tombstone(Status::Unknown),
            );
        }
    }
    let record = prepare_registration(&mut store, "unknown records must not block");
    let id = record.submission_id.clone();
    register(&mut store, record);
    assert_eq!(
        store.stored.submission_receipt(&id).unwrap().status,
        Status::Registered
    );
}

#[test]
fn querying_a_live_dispatch_keeps_it_dispatching() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let record = prepare_registration(&mut store, "still dispatching");
    let id = record.submission_id.clone();
    register(&mut store, record);
    begin(&mut store, &id);
    store.operate(query(&id, None)).unwrap();
    assert_eq!(
        store.stored.submission_receipt(&id).unwrap().status,
        Status::Dispatching
    );
    assert!(store.stored.snapshot().drafts.is_empty());
    assert!(bound_input(&store).content.text.is_empty());
}

#[test]
fn registration_requires_the_exact_current_original() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let mut registration = prepare_registration(&mut store, "current input");
    registration.content.text = "different input".into();
    assert!(
        store
            .operate(ComposerInputOperation::RegisterSubmission {
                registration: registration.clone(),
            })
            .is_err()
    );
    assert_eq!(bound_input(&store).content.text, "current input");
    assert!(
        store
            .stored
            .submission_receipt(&registration.submission_id)
            .is_none()
    );
}

#[test]
fn restart_releases_only_registered_input_and_retains_dispatched_original() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let dispatching = prepare_registration(&mut store, "dispatched");
    let dispatching_id = dispatching.submission_id.clone();
    register(&mut store, dispatching);
    begin(&mut store, &dispatching_id);
    let registered = prepare_registration(&mut store, "registered but never dispatched");
    let registered_id = registered.submission_id.clone();
    register(&mut store, registered);
    assert!(store.stored.snapshot().drafts.is_empty());
    drop(store);
    let store = ComposerInputs::open(home.path()).unwrap();
    let directory = store.stored.snapshot();
    assert_eq!(
        bound_input(&store).content.text,
        "registered but never dispatched"
    );
    assert_eq!(directory.drafts.len(), 1);
    assert_eq!(directory.drafts[0].summary, "dispatched");
    assert_eq!(
        directory.drafts[0].source,
        ComposerDraftSource::SubmissionUnknown
    );
    assert_eq!(
        store
            .stored
            .submission_receipt(&registered_id)
            .unwrap()
            .status,
        Status::NotSent
    );
    assert_eq!(
        store
            .stored
            .submission_receipt(&dispatching_id)
            .unwrap()
            .status,
        Status::Unknown
    );
}

#[test]
fn query_seals_missing_or_unstarted_submission_before_late_request() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let missing = prepare_registration(&mut store, "delayed");
    let update = store
        .update(query(&missing.submission_id, None), "remote")
        .unwrap();
    assert_eq!(update.submission.unwrap().status, Status::NotSent);
    assert!(
        store
            .operate(ComposerInputOperation::RegisterSubmission {
                registration: missing,
            })
            .is_err()
    );
    let registered = prepare_registration(&mut store, "not yet dispatched");
    let id = registered.submission_id.clone();
    register(&mut store, registered);
    store.operate(query(&id, None)).unwrap();
    assert!(
        store
            .operate(ComposerInputOperation::BeginSubmission { submission_id: id })
            .is_err()
    );
    assert_eq!(bound_input(&store).content.text, "not yet dispatched");
}

#[test]
fn offline_query_recovers_missing_original_once_and_seals_the_id() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let original = prepare_registration(&mut store, "offline original");
    let update = store
        .update(
            query(&original.submission_id, Some(original.clone())),
            "remote",
        )
        .unwrap();
    assert_eq!(update.submission.unwrap().status, Status::NotSent);
    assert_eq!(bound_input(&store).content.text, "offline original");
    assert!(
        store
            .operate(ComposerInputOperation::RegisterSubmission {
                registration: original,
            })
            .is_err()
    );
}

#[test]
fn offline_query_does_not_duplicate_an_original_already_retained_by_editing() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let original = prepare_registration(&mut store, "offline original");
    save_bound(
        &mut store,
        ComposerInputContent {
            text: "replacement".into(),
            attachments: vec![],
        },
    );
    store
        .update(
            query(&original.submission_id.clone(), Some(original)),
            "remote",
        )
        .unwrap();
    assert_eq!(bound_input(&store).content.text, "replacement");
    assert_eq!(
        store
            .stored
            .state
            .inputs
            .iter()
            .filter(|input| input.content.text == "offline original")
            .count(),
        1
    );
}

#[test]
fn positive_observation_settles_unknown_and_survives_late_failures() {
    for observation_first in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let mut store = ComposerInputs::open(home.path()).unwrap();
        let record = prepare_registration(&mut store, "original");
        let id = record.submission_id.clone();
        register(&mut store, record);
        begin(&mut store, &id);
        if observation_first {
            resolve(&mut store, &id, Status::Accepted);
        }
        resolve(&mut store, &id, Status::Unknown);
        if !observation_first {
            assert_eq!(store.stored.snapshot().drafts.len(), 1);
        }
        resolve(&mut store, &id, Status::Accepted);
        resolve(&mut store, &id, Status::Accepted);
        resolve(&mut store, &id, Status::NotSent);
        assert!(store.stored.snapshot().drafts.is_empty());
        assert!(bound_input(&store).content.text.is_empty());
        assert_eq!(
            store.stored.submission_receipt(&id).unwrap().status,
            Status::Accepted
        );
    }
}

#[test]
fn terminal_receipts_are_bounded_without_client_cleanup() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let expired = format!("submission:1:{}", identity());
    let stored = std::sync::Arc::get_mut(&mut store.stored).unwrap();
    let mut expired_record = DeliveryRecord::tombstone(Status::NotSent);
    expired_record.status_at = timestamp() - RECEIPT_LIFETIME_MS - 1;
    stored
        .drafts
        .submissions
        .insert(expired.clone(), expired_record);
    let current = composer_submission_id(identity());
    stored
        .drafts
        .submissions
        .insert(current.clone(), DeliveryRecord::tombstone(Status::Accepted));
    stored.prune_submissions();
    assert!(
        !store.stored.drafts.submissions.contains_key(&expired),
        "an unanswered terminal receipt must still expire"
    );
    assert_eq!(
        store.stored.submission_receipt(&expired).unwrap().status,
        Status::NotSent,
        "expiry must not reopen the sealed sending ID"
    );
    assert!(store.stored.drafts.submissions.contains_key(&current));
}

#[test]
fn queue_evidence_must_match_the_submission_id() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let record = prepare_registration(&mut store, "same text from two sources");
    let id = record.submission_id.clone();
    register(&mut store, record);
    begin(&mut store, &id);
    resolve(&mut store, &id, Status::Unknown);
    observe_queue(&mut store, &["submission:other-evidence"]);
    assert_eq!(
        store.stored.submission_receipt(&id).unwrap().status,
        Status::Unknown
    );
    assert_eq!(store.stored.snapshot().drafts.len(), 1);
    observe_queue(&mut store, &[&id]);
    assert_eq!(
        store.stored.submission_receipt(&id).unwrap().status,
        Status::Accepted
    );
    assert!(store.stored.snapshot().drafts.is_empty());
}

#[test]
fn definite_rejection_preserves_new_input_and_shelves_original() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let record = prepare_registration(&mut store, "old input");
    let id = record.submission_id.clone();
    register(&mut store, record);
    begin(&mut store, &id);
    save_bound(
        &mut store,
        ComposerInputContent {
            text: "new input".into(),
            attachments: vec![],
        },
    );
    resolve(&mut store, &id, Status::NotSent);
    let snapshot = store.stored.snapshot();
    assert_eq!(bound_input(&store).content.text, "new input");
    assert_eq!(snapshot.drafts.len(), 1);
    assert_eq!(snapshot.drafts[0].summary, "old input");
    assert_eq!(snapshot.drafts[0].source, ComposerDraftSource::Retained);
}

#[test]
fn unknown_original_stays_out_of_the_input_after_new_typing() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let record = prepare_registration(&mut store, "uncertain original");
    let id = record.submission_id.clone();
    register(&mut store, record);
    begin(&mut store, &id);
    resolve(&mut store, &id, Status::Unknown);
    save_bound(
        &mut store,
        ComposerInputContent {
            text: "new input".into(),
            attachments: vec![],
        },
    );
    let snapshot = store.stored.snapshot();
    assert_eq!(bound_input(&store).content.text, "new input");
    assert_eq!(snapshot.drafts.len(), 1);
    assert_eq!(snapshot.drafts[0].summary, "uncertain original");
    assert_eq!(
        snapshot.drafts[0].source,
        ComposerDraftSource::SubmissionUnknown
    );
}

#[test]
fn explicit_resend_seals_the_unknown_original_in_the_same_write() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let record = prepare_registration(&mut store, "retry me explicitly");
    let old_id = record.submission_id.clone();
    register(&mut store, record);
    begin(&mut store, &old_id);
    resolve(&mut store, &old_id, Status::Unknown);
    let draft = store.stored.snapshot().drafts[0].input_id.clone();
    store
        .operate(ComposerInputOperation::SelectDraft {
            context: ComposerContextKey::NewConversation,
            input_id: draft,
        })
        .unwrap();
    let retry = registration(&store);
    let retry_id = retry.submission_id.clone();
    register(&mut store, retry);
    let old = &store.stored.drafts.submissions[&old_id];
    assert!(old.retained_input_id.is_none());
    assert!(
        store
            .stored
            .snapshot()
            .drafts
            .iter()
            .all(|draft| draft.summary != "retry me explicitly")
    );
    assert_eq!(
        store.stored.submission_receipt(&retry_id).unwrap().status,
        Status::Registered
    );
}

#[test]
fn first_turn_promotion_links_unknown_original_to_the_created_conversation() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let record = prepare_registration(&mut store, "first turn");
    let id = record.submission_id.clone();
    let input_id = record.input_id.clone();
    register(&mut store, record);
    begin(&mut store, &id);
    store
        .operate(ComposerInputOperation::PromoteWithTarget {
            promotion: ComposerPromotion {
                input_id,
                owner_id: store.owner_id(),
                conversation_id: "native-conversation".into(),
                runtime_id: "runtime".into(),
                choices: None,
                source_draft_id: None,
                submission_id: Some(id.clone()),
            },
        })
        .unwrap();
    assert_eq!(
        store
            .stored
            .submission_receipt(&id)
            .unwrap()
            .conversation_id
            .as_deref(),
        Some("native-conversation")
    );
    resolve(&mut store, &id, Status::Unknown);
    let snapshot = store.stored.snapshot();
    assert_eq!(snapshot.drafts.len(), 1);
    assert_eq!(
        snapshot.drafts[0].conversation_id.as_deref(),
        Some("native-conversation")
    );
}

#[test]
fn submission_attachments_survive_unknown_and_are_released_after_queue_or_session_evidence() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let attachment = store
        .upload("evidence.txt".into(), b"attachment".to_vec())
        .unwrap();
    save_bound(
        &mut store,
        ComposerInputContent {
            text: "with attachment".into(),
            attachments: vec![attachment.clone()],
        },
    );
    let record = registration(&store);
    let id = record.submission_id.clone();
    register(&mut store, record);
    begin(&mut store, &id);
    resolve(&mut store, &id, Status::Unknown);
    let path = home
        .path()
        .join("composer-attachments")
        .join(&attachment.id)
        .join(&attachment.name);
    assert!(path.exists());
    observe_queue(&mut store, &[&id]);
    assert_eq!(
        store.stored.submission_receipt(&id).unwrap().status,
        Status::Accepted
    );
    assert!(path.exists(), "queue evidence must retain the attachment");
    observe_session(&mut store, &[&id]);
    assert!(
        !path.exists(),
        "session evidence means the turn left the queue and releases the attachment"
    );
}

#[test]
fn terminal_attachment_retention_follows_the_dispatch_evidence() {
    for queued in [Some(false), Some(true), None] {
        let home = tempfile::tempdir().unwrap();
        let mut store = ComposerInputs::open(home.path()).unwrap();
        let attachment = store
            .upload("evidence.bin".into(), b"attachment".to_vec())
            .unwrap();
        save_bound(
            &mut store,
            ComposerInputContent {
                text: "with attachment".into(),
                attachments: vec![attachment.clone()],
            },
        );
        let record = registration(&store);
        let id = record.submission_id.clone();
        register(&mut store, record);
        begin(&mut store, &id);
        resolve_with_queue_evidence(&mut store, &id, Status::Accepted, queued);
        let path = home
            .path()
            .join("composer-attachments")
            .join(&attachment.id)
            .join(&attachment.name);
        match queued {
            Some(false) => assert!(
                !path.exists(),
                "direct acceptance must release registration bytes"
            ),
            Some(true) => assert!(path.exists(), "queued acceptance must retain queue bytes"),
            None => assert!(
                path.exists(),
                "ambiguous acceptance stays conservative until a queue scan"
            ),
        }
        observe_queue(&mut store, &[]);
        assert!(
            !path.exists(),
            "an authoritative empty queue scan must release terminal registration bytes"
        );
    }
}

#[test]
fn editing_an_unknown_original_does_not_release_its_submitted_attachments_early() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let attachment = store
        .upload("queued-image.png".into(), b"image".to_vec())
        .unwrap();
    save_bound(
        &mut store,
        ComposerInputContent {
            text: "queued with image".into(),
            attachments: vec![attachment.clone()],
        },
    );
    let record = registration(&store);
    let id = record.submission_id.clone();
    register(&mut store, record);
    begin(&mut store, &id);
    resolve(&mut store, &id, Status::Unknown);
    let draft = store.stored.snapshot().drafts[0].input_id.clone();
    store
        .operate(ComposerInputOperation::SelectDraft {
            context: ComposerContextKey::NewConversation,
            input_id: draft,
        })
        .unwrap();
    save_bound(
        &mut store,
        ComposerInputContent {
            text: "edited while evidence is pending".into(),
            attachments: vec![],
        },
    );
    let path = home
        .path()
        .join("composer-attachments")
        .join(&attachment.id)
        .join(&attachment.name);
    assert!(
        path.exists(),
        "editing the visible draft must not release bytes a queued copy can still need"
    );
    observe_queue(&mut store, &[&id]);
    assert_eq!(
        store.stored.submission_receipt(&id).unwrap().status,
        Status::Accepted
    );
    assert!(path.exists());
    observe_queue(&mut store, &[]);
    assert!(!path.exists());
}
