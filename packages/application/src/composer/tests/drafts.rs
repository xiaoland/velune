use super::*;
use crate::composer::drafts::NativeDraftObservation;

fn content(text: &str) -> ComposerInputContent {
    ComposerInputContent {
        text: text.into(),
        attachments: vec![],
    }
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
fn native_following_is_shared_and_survives_restart_without_restoring_cleared_text() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    observe(&mut store, Some("first"), true);
    let state = store.stored.snapshot();
    let entry = state.drafts.first().unwrap();
    assert_eq!(entry.source, ComposerDraftSource::Codex);
    assert_eq!(entry.conversation_title.as_deref(), Some("A real title"));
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
