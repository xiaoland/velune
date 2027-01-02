use super::*;
use crate::composer::drafts::NativeDraftObservation;

fn content(text: &str) -> ComposerInputContent {
    ComposerInputContent {
        text: text.into(),
        attachments: vec![],
    }
}

fn conversation(store: &ComposerInputs, id: &str) -> ComposerContextKey {
    ComposerContextKey::Conversation {
        owner_id: store.owner_id(),
        conversation_id: id.into(),
    }
}

fn enter(store: &mut ComposerInputs, context: &ComposerContextKey, text: &str) -> ComposerInput {
    let state = store
        .operate(ComposerInputOperation::Ensure {
            context: context.clone(),
            input_id: identity(),
            seed: content(text),
        })
        .unwrap();
    let binding = state
        .bindings
        .iter()
        .find(|b| &b.context == context)
        .unwrap();
    state
        .inputs
        .into_iter()
        .find(|i| i.id == binding.input_id)
        .unwrap()
}

fn replace(store: &mut ComposerInputs, context: &ComposerContextKey, input_id: String) {
    let expected_revision = store
        .stored
        .state
        .bindings
        .iter()
        .find(|binding| &binding.context == context)
        .map(|binding| binding.revision);
    store
        .operate(ComposerInputOperation::Bind {
            context: context.clone(),
            input_id,
            expected_revision,
        })
        .unwrap();
}

fn save_unbound(store: &mut ComposerInputs, text: &str) -> String {
    let input_id = identity();
    store
        .operate(ComposerInputOperation::Save {
            input_id: input_id.clone(),
            expected_revision: None,
            content: content(text),
        })
        .unwrap();
    input_id
}

fn list(store: &ComposerInputs, context: &ComposerContextKey) -> Vec<ComposerDraftEntry> {
    composer_drafts_for_context(store.stored.snapshot().drafts, context.clone(), None)
}

fn summaries(store: &ComposerInputs, context: &ComposerContextKey) -> Vec<String> {
    let mut texts: Vec<_> = list(store, context)
        .into_iter()
        .map(|draft| draft.summary)
        .collect();
    texts.sort();
    texts
}

#[test]
fn retained_drafts_are_isolated_by_conversation_after_restart() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let a = conversation(&store, "session-a");
    let b = conversation(&store, "session-b");
    let draft_a = enter(&mut store, &a, "draft A");
    let draft_b = enter(&mut store, &b, "draft B");
    for context in [&a, &b] {
        let blank = identity();
        store
            .operate(ComposerInputOperation::Save {
                input_id: blank.clone(),
                expected_revision: None,
                content: content(""),
            })
            .unwrap();
        replace(&mut store, context, blank);
    }
    drop(store);
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let state = store.stored.snapshot();
    let owner = |id: &str| {
        state
            .drafts
            .iter()
            .find(|entry| entry.input_id == id)
            .unwrap()
            .conversation_id
            .as_deref()
    };
    assert_eq!(owner(&draft_a.id), Some("session-a"));
    assert_eq!(owner(&draft_b.id), Some("session-b"));
    assert_eq!(summaries(&store, &a), ["draft A"]);
    assert_eq!(summaries(&store, &b), ["draft B"]);
    assert!(list(&store, &ComposerContextKey::NewConversation).is_empty());
    assert!(
        store
            .operate(ComposerInputOperation::SelectDraft {
                context: b,
                input_id: draft_a.id.clone(),
            })
            .is_err()
    );
    store
        .operate(ComposerInputOperation::SelectDraft {
            context: a,
            input_id: draft_a.id,
        })
        .unwrap();
}

#[test]
fn conflict_selection_and_last_unbinding_retain_the_displaced_input() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let a = conversation(&store, "a");
    let b = conversation(&store, "b");
    let input = enter(&mut store, &a, "initial");
    for (view, text) in [("desktop", "first write"), ("tablet", "second write")] {
        store
            .operate_as(
                ComposerInputOperation::Save {
                    input_id: input.id.clone(),
                    expected_revision: Some(input.revision),
                    content: content(text),
                },
                view,
            )
            .unwrap();
    }
    let first = list(&store, &a).pop().unwrap();
    assert_eq!(first.summary, "first write");
    store
        .operate(ComposerInputOperation::SelectDraft {
            context: a.clone(),
            input_id: first.input_id.clone(),
        })
        .unwrap();
    assert_eq!(summaries(&store, &a), ["second write"]);
    replace(&mut store, &b, first.input_id);
    store
        .operate(ComposerInputOperation::Forget { context: a.clone() })
        .unwrap();
    assert!(list(&store, &b).is_empty(), "still bound to B");
    store
        .operate(ComposerInputOperation::Forget { context: b.clone() })
        .unwrap();
    assert_eq!(summaries(&store, &b), ["first write"]);
    assert_eq!(summaries(&store, &a), ["second write"]);
}

#[test]
fn deleted_and_legacy_drafts_can_be_recovered_from_new_conversation() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let a = conversation(&store, "deleted");
    let legacy = save_unbound(&mut store, "legacy");
    enter(&mut store, &a, "previous");
    let current = save_unbound(&mut store, "current");
    replace(&mut store, &a, current);
    let cleanup = store.prepare_forget(a.clone(), true)().unwrap();
    store.install_cleanup(cleanup);
    drop(store);
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let new = ComposerContextKey::NewConversation;
    let named_draft = conversation(&store, "draft:window");
    let other_draft = conversation(&store, "draft:other-window");
    assert!(list(&store, &a).is_empty());
    assert_eq!(summaries(&store, &new), ["current", "legacy", "previous"]);
    assert_eq!(
        summaries(&store, &named_draft),
        ["current", "legacy", "previous"]
    );
    enter(&mut store, &named_draft, "this window's draft");
    let blank = save_unbound(&mut store, "");
    replace(&mut store, &named_draft, blank);
    // The originating tab may be closed, so any new conversation can recover it.
    for context in [&other_draft, &new] {
        assert_eq!(
            summaries(&store, context),
            ["current", "legacy", "previous", "this window's draft"]
        );
    }
    assert!(list(&store, &a).is_empty());
    store
        .operate(ComposerInputOperation::SelectDraft {
            context: named_draft,
            input_id: legacy,
        })
        .unwrap();
}

fn register(
    store: &mut ComposerInputs,
    context: &ComposerContextKey,
    input: &ComposerInput,
) -> String {
    let submission_id = composer_submission_id(identity());
    store
        .operate(ComposerInputOperation::RegisterSubmission {
            registration: ComposerSubmissionRegistration {
                submission_id: submission_id.clone(),
                context: context.clone(),
                input_id: input.id.clone(),
                expected_revision: input.revision,
                content: input.content.clone(),
            },
        })
        .unwrap();
    store
        .operate(ComposerInputOperation::BeginSubmission {
            submission_id: submission_id.clone(),
        })
        .unwrap();
    submission_id
}

fn settle(
    store: &mut ComposerInputs,
    id: &str,
    status: ComposerSubmissionStatus,
    conversation_id: Option<String>,
) {
    store
        .operate(ComposerInputOperation::ResolveSubmission {
            submission_id: id.into(),
            status,
            conversation_id,
            queued: None,
        })
        .unwrap();
}

#[test]
fn submission_sent_before_its_binding_arrives_is_accepted() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let context = conversation(&store, "a");
    let saved = |store: &mut ComposerInputs, text: &str| {
        let id = save_unbound(store, text);
        let inputs = &store.stored.state.inputs;
        inputs.iter().find(|input| input.id == id).unwrap().clone()
    };
    let input = saved(&mut store, "sent right after typing");
    let sent = register(&mut store, &context, &input);
    let late_bind = ComposerInputOperation::Bind {
        context: context.clone(),
        input_id: input.id.clone(),
        expected_revision: None,
    };
    store.operate(late_bind).unwrap();
    settle(&mut store, &sent, ComposerSubmissionStatus::NotSent, None);
    let inputs = &store.stored.state.inputs;
    let restored = inputs.iter().find(|row| row.id == input.id).unwrap();
    assert_eq!(restored.content.text, "sent right after typing");

    // An association made by another client still wins over an unbound input.
    let other = saved(&mut store, "from a stale client");
    let registration = ComposerSubmissionRegistration {
        submission_id: composer_submission_id(identity()),
        context,
        input_id: other.id,
        expected_revision: other.revision,
        content: other.content,
    };
    let rejected = store.operate(ComposerInputOperation::RegisterSubmission { registration });
    assert!(rejected.is_err());
}

#[test]
fn failed_or_unknown_submission_stays_with_its_conversation() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let a = conversation(&store, "a");
    let b = conversation(&store, "b");
    let input = enter(&mut store, &a, "first attempt");
    let rejected = register(&mut store, &a, &input);
    let next = save_unbound(&mut store, "typed while sending");
    replace(&mut store, &a, next);
    settle(
        &mut store,
        &rejected,
        ComposerSubmissionStatus::NotSent,
        None,
    );
    assert_eq!(summaries(&store, &a), ["first attempt"]);
    let next = enter(&mut store, &a, "");
    let unknown = register(&mut store, &a, &next);
    settle(
        &mut store,
        &unknown,
        ComposerSubmissionStatus::Unknown,
        None,
    );
    drop(store);
    let mut store = ComposerInputs::open(home.path()).unwrap();
    assert!(list(&store, &b).is_empty());
    assert_eq!(
        summaries(&store, &a),
        ["first attempt", "typed while sending"]
    );
    let cleanup = store.prepare_forget(a.clone(), true)().unwrap();
    store.install_cleanup(cleanup);
    assert!(list(&store, &a).is_empty());
    let drafts = list(&store, &ComposerContextKey::NewConversation);
    assert_eq!(drafts.len(), 2);
    assert!(
        drafts
            .iter()
            .any(|row| row.source == ComposerDraftSource::SubmissionUnknown
                && row.summary == "typed while sending")
    );
}

#[test]
fn promotion_moves_new_drafts_and_unknown_receipt_but_not_unowned_drafts() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let new = ComposerContextKey::NewConversation;
    let formal = conversation(&store, "formal");
    enter(&mut store, &new, "set aside");
    let next = save_unbound(&mut store, "first turn");
    replace(&mut store, &new, next);
    save_unbound(&mut store, "legacy");
    let input = enter(&mut store, &new, "");
    let id = register(&mut store, &new, &input);
    settle(&mut store, &id, ComposerSubmissionStatus::Unknown, None);
    let next = save_unbound(&mut store, "next input");
    replace(&mut store, &new, next.clone());
    assert_eq!(
        summaries(&store, &new),
        ["first turn", "legacy", "set aside"]
    );
    assert!(list(&store, &formal).is_empty());
    store
        .operate(ComposerInputOperation::PromoteWithTarget {
            promotion: ComposerPromotion {
                input_id: input.id,
                owner_id: store.owner_id(),
                conversation_id: "formal".into(),
                runtime_id: "runtime".into(),
                choices: None,
                source_draft_id: None,
                submission_id: Some(id),
            },
        })
        .unwrap();
    assert_eq!(summaries(&store, &new), ["legacy"]);
    assert_eq!(enter(&mut store, &new, "").id, next);
    assert_eq!(summaries(&store, &formal), ["first turn", "set aside"]);
    assert!(
        list(&store, &formal)
            .iter()
            .any(|row| row.source == ComposerDraftSource::SubmissionUnknown)
    );
}

#[test]
fn known_conversation_in_late_receipt_rescopes_the_unknown_original() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let new = ComposerContextKey::NewConversation;
    let input = enter(&mut store, &new, "original");
    let id = register(&mut store, &new, &input);
    settle(&mut store, &id, ComposerSubmissionStatus::Unknown, None);
    settle(
        &mut store,
        &id,
        ComposerSubmissionStatus::Unknown,
        Some("formal".into()),
    );
    assert!(list(&store, &new).is_empty());
    assert_eq!(
        summaries(&store, &conversation(&store, "formal")),
        ["original"]
    );
}

#[test]
fn recovery_deduplicates_only_within_the_original_conversation() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let a = conversation(&store, "a");
    let b = conversation(&store, "b");
    let original = enter(&mut store, &a, "unsent original");
    store
        .operate(ComposerInputOperation::Save {
            input_id: original.id.clone(),
            expected_revision: Some(original.revision),
            content: content("different text"),
        })
        .unwrap();
    enter(&mut store, &b, "unsent original");
    let id = composer_submission_id(identity());
    store
        .operate(ComposerInputOperation::QuerySubmission {
            submission_id: id.clone(),
            original: Some(ComposerSubmissionRegistration {
                submission_id: id,
                context: a.clone(),
                input_id: original.id,
                expected_revision: original.revision,
                content: original.content,
            }),
        })
        .unwrap();
    assert_eq!(summaries(&store, &a), ["unsent original"]);
    assert!(list(&store, &b).is_empty());
}

fn observe(store: &mut ComposerInputs, text: Option<&str>, eligible: bool) {
    store
        .observe_native_drafts(vec![NativeDraftObservation {
            conversation_id: "codex:unopened".into(),
            runtime_id: "codex".into(),
            title: Some("A real title".into()),
            text: text.map(str::to_owned),
            eligible,
        }])
        .unwrap();
}

#[test]
fn codex_draft_in_the_current_input_is_not_also_in_the_directory() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    observe(&mut store, Some("continue from Codex"), true);
    let state = store.stored.snapshot();
    let context = conversation(&store, "codex:unopened");
    let active = state
        .bindings
        .iter()
        .find(|b| b.context == context)
        .unwrap()
        .input_id
        .clone();
    assert_eq!(state.drafts[0].input_id, active);
    assert_eq!(state.drafts[0].source, ComposerDraftSource::Codex);
    assert!(
        composer_drafts_for_context(state.drafts, context, Some(active)).is_empty(),
        "the input already displaying the Codex draft must not also offer it in its menu"
    );
}

#[test]
fn native_following_is_shared_and_survives_restart_without_restoring_cleared_text() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    observe(&mut store, Some("first"), true);
    let state = store.stored.snapshot();
    let entry = state.drafts.first().unwrap();
    assert_eq!(entry.source, ComposerDraftSource::Codex);
    assert_eq!(entry.conversation_title.as_deref(), Some("A real title"));
    let codex = conversation(&store, "codex:unopened");
    assert_eq!(summaries(&store, &codex), ["first"]);
    assert!(list(&store, &conversation(&store, "other")).is_empty());
    assert!(list(&store, &ComposerContextKey::NewConversation).is_empty());
    let id = entry.input_id.clone();
    let input = |store: &ComposerInputs| {
        store
            .stored
            .state
            .inputs
            .iter()
            .find(|input| input.id == id)
            .unwrap()
            .clone()
    };
    observe(&mut store, Some("second"), true);
    assert_eq!(input(&store).content.text, "second");
    observe(&mut store, None, true);
    assert_eq!(input(&store).content.text, "second");
    observe(&mut store, Some(""), true);
    assert_eq!(input(&store).content.text, "");
    observe(&mut store, Some("third"), true);
    let before = input(&store);
    store
        .operate_as(
            ComposerInputOperation::Save {
                input_id: id.clone(),
                expected_revision: Some(before.revision),
                content: content("edited"),
            },
            "phone",
        )
        .unwrap();
    observe(&mut store, Some("fourth"), true);
    assert_eq!(input(&store).content.text, "edited");
    assert!(store.stored.snapshot().drafts.is_empty());
    store
        .operate_as(
            ComposerInputOperation::Save {
                input_id: id.clone(),
                expected_revision: Some(input(&store).revision),
                content: content(""),
            },
            "phone",
        )
        .unwrap();
    drop(store);
    let mut store = ComposerInputs::open(home.path()).unwrap();
    observe(&mut store, Some("fourth"), true);
    assert_eq!(input(&store).content.text, "");
    observe(&mut store, Some("fifth"), true);
    assert_eq!(input(&store).content.text, "fifth");
    assert_eq!(store.stored.snapshot().drafts.len(), 1);
    drop(store);
    let mut store = ComposerInputs::open(home.path()).unwrap();
    assert_eq!(
        store.stored.snapshot().drafts[0].source,
        ComposerDraftSource::Codex
    );
    observe(&mut store, Some("fifth"), false);
    assert!(store.stored.snapshot().drafts.is_empty());
    observe(&mut store, Some("fifth"), true);
    assert_eq!(store.stored.snapshot().drafts.len(), 1);
}

#[test]
fn pending_user_edit_retains_native_update_and_switching_retains_previous_input() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    observe(&mut store, Some("old native"), true);
    let state = store.stored.snapshot();
    let entry = &state.drafts[0];
    let id = entry.input_id.clone();
    let before = state.inputs.iter().find(|input| input.id == id).unwrap();
    observe(&mut store, Some("new native"), true);
    let attachment = store
        .upload("file.txt".into(), b"content".to_vec())
        .unwrap();
    let edit = ComposerInputContent {
        text: "user edit".into(),
        attachments: vec![attachment.clone()],
    };
    let save = ComposerInputOperation::Save {
        input_id: id.clone(),
        expected_revision: Some(before.revision),
        content: edit.clone(),
    };
    let saved = store.operate_as(save.clone(), "phone").unwrap();
    assert_eq!(saved.drafts.len(), 1);
    assert_eq!(saved.drafts[0].summary, "new native");
    drop(store);
    let mut store = ComposerInputs::open(home.path()).unwrap();
    assert_eq!(store.operate_as(save, "phone").unwrap(), saved);
    let context = ComposerContextKey::Conversation {
        owner_id: store.owner_id(),
        conversation_id: "codex:unopened".into(),
    };
    let selected = store
        .operate(ComposerInputOperation::SelectDraft {
            context,
            input_id: saved.drafts[0].input_id.clone(),
        })
        .unwrap();
    assert_eq!(selected.drafts.len(), 1);
    assert_eq!(selected.drafts[0].input_id, id);
    assert_eq!(
        selected
            .inputs
            .iter()
            .find(|input| input.id == id)
            .unwrap()
            .content,
        edit
    );
}
