use super::*;

#[test]
fn edited_original_is_only_consumed_when_the_host_accepts() {
    for (status, expected) in [
        (Status::Accepted, None),
        (Status::NotSent, Some(ComposerDraftSource::Retained)),
        (
            Status::Unknown,
            Some(ComposerDraftSource::SubmissionUnknown),
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let mut store = ComposerInputs::open(home.path()).unwrap();
        let context = ComposerContextKey::Conversation {
            owner_id: store.stored.state.owner_id.clone(),
            conversation_id: "original-conversation".into(),
        };
        let id = composer_submission_id(identity());
        store
            .operate(ComposerInputOperation::RegisterEditSubmission {
                submission_id: id.clone(),
                context: context.clone(),
                content: ComposerInputContent {
                    text: "revised history".into(),
                    attachments: Vec::new(),
                },
            })
            .unwrap();
        assert!(store.stored.snapshot().drafts.is_empty());
        store
            .operate(ComposerInputOperation::BeginSubmission {
                submission_id: id.clone(),
            })
            .unwrap();
        store
            .operate(ComposerInputOperation::ResolveSubmission {
                submission_id: id.clone(),
                status,
                conversation_id: None,
                queued: None,
            })
            .unwrap();
        drop(store);
        let store = ComposerInputs::open(home.path()).unwrap();
        assert_eq!(store.stored.submission_receipt(&id).unwrap().status, status);
        let snapshot = store.stored.snapshot();
        let entry = snapshot.drafts.first();
        assert_eq!(entry.map(|draft| draft.source), expected);
        if let Some(entry) = entry {
            assert_eq!(entry.context.as_ref(), Some(&context));
            assert_eq!(entry.summary, "revised history");
        }
    }
}
