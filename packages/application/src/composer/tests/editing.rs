use super::*;

#[test]
fn borrowed_input_promotes_without_consuming_new_and_legacy_edits_preserve_content() {
    let home = std::env::temp_dir().join(format!("velune-composer-{}", identity()));
    fs::create_dir_all(&home).unwrap();
    let mut store = ComposerInputs::open(&home).unwrap();
    let new_id = store.stored.state.bindings[0].input_id.clone();
    let attachment = store
        .upload("work.txt".into(), b"synthetic work".to_vec())
        .unwrap();
    let input_id = identity();
    let context = ComposerContextKey::Conversation {
        owner_id: store.owner_id(),
        conversation_id: "A".into(),
    };
    let content = ComposerInputContent {
        text: "borrowed X".into(),
        attachments: vec![attachment.clone()],
    };
    store
        .operate(ComposerInputOperation::Ensure {
            context: context.clone(),
            input_id: input_id.clone(),
            seed: content,
        })
        .unwrap();
    store
        .operate(ComposerInputOperation::EnsureTarget {
            context: context.clone(),
            seed: ComposerTargetChoices {
                runtime_id: Some("chosen-runtime".into()),
                runtime_owner_id: Some(store.owner_id()),
                choices: vec![
                    ComposerRuntimeChoice {
                        owner_id: store.owner_id(),
                        runtime_id: "same-runtime-id".into(),
                        choice: Default::default(),
                    },
                    ComposerRuntimeChoice {
                        owner_id: identity(),
                        runtime_id: "same-runtime-id".into(),
                        choice: Default::default(),
                    },
                ],
                choice_edited: true,
            },
        })
        .unwrap();
    store
        .legacy_edit("A".into(), Some("edited X".into()), None)
        .unwrap();
    let input = store.legacy_input("A").unwrap();
    assert_eq!(input.content.attachments, vec![attachment]);
    assert_eq!(
        store
            .stored
            .state
            .targets
            .iter()
            .find(|target| target.context == context)
            .unwrap()
            .choices
            .choices
            .len(),
        2,
        "same runtime ID on different execution hosts must remain distinct"
    );
    assert_eq!(
        store
            .stored
            .state
            .targets
            .iter()
            .find(|target| target.context == context)
            .unwrap()
            .choices
            .runtime_id
            .as_deref(),
        Some("chosen-runtime")
    );
    let state = store
        .operate(ComposerInputOperation::Promote {
            input_id: input_id.clone(),
            owner_id: store.owner_id(),
            conversation_id: "created-from-X".into(),
            runtime_id: "chosen-runtime".into(),
        })
        .unwrap();
    assert_eq!(
        state
            .bindings
            .iter()
            .find(|binding| binding.context == ComposerContextKey::NewConversation)
            .unwrap()
            .input_id,
        new_id
    );
    assert_eq!(
        state
            .bindings
            .iter()
            .filter(|binding| binding.input_id == input_id)
            .count(),
        2
    );
    let unchanged = store
        .update(
            ComposerInputOperation::Read {
                since_revision: Some(state.revision),
            },
            "",
        )
        .unwrap();
    assert!(unchanged.state.is_none());
    assert_eq!(state.creations.len(), 1);
    let rebound = store
        .operate(ComposerInputOperation::Bind {
            context: ComposerContextKey::NewConversation,
            input_id: input_id.clone(),
            expected_revision: Some(
                state
                    .bindings
                    .iter()
                    .find(|binding| binding.context == ComposerContextKey::NewConversation)
                    .unwrap()
                    .revision,
            ),
        })
        .unwrap();
    let replayed = store
        .operate(ComposerInputOperation::Promote {
            input_id: input_id.clone(),
            owner_id: store.owner_id(),
            conversation_id: "created-from-X".into(),
            runtime_id: "chosen-runtime".into(),
        })
        .unwrap();
    assert_eq!(
        replayed, rebound,
        "a recovered creation must not consume a later new-conversation binding"
    );
    let stale = store.operate(ComposerInputOperation::Bind {
        context: ComposerContextKey::NewConversation,
        input_id: new_id.clone(),
        expected_revision: Some(1),
    });
    assert!(matches!(
        stale,
        Err(Error::Contract(failure)) if failure.failure_class == FailureClass::Stale
    ));
    let input = state
        .inputs
        .iter()
        .find(|input| input.id == input_id)
        .unwrap();
    store
        .operate(ComposerInputOperation::Save {
            input_id: input_id.clone(),
            expected_revision: Some(input.revision),
            content: Default::default(),
        })
        .unwrap();
    assert!(
        store
            .legacy_drafts()
            .iter()
            .filter(
                |draft| draft.conversation_id == "A" || draft.conversation_id == "created-from-X"
            )
            .all(|draft| draft.text.is_empty())
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn concurrent_edits_retain_both_inputs_and_retry_does_not_duplicate() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let initial = store
        .operate(ComposerInputOperation::Read {
            since_revision: None,
        })
        .unwrap();
    let input = initial.inputs[0].clone();
    let attachment = store.upload("work.txt".into(), b"work".to_vec()).unwrap();
    let save = |text: &str, attachments| ComposerInputOperation::Save {
        input_id: input.id.clone(),
        expected_revision: Some(input.revision),
        content: ComposerInputContent {
            text: text.into(),
            attachments,
        },
    };
    store
        .operate_as(save("first device", vec![attachment.clone()]), "first")
        .unwrap();
    let state = store
        .operate_as(save("second device", vec![]), "second")
        .unwrap();
    assert_eq!(
        state
            .inputs
            .iter()
            .find(|item| item.id == input.id)
            .unwrap()
            .content
            .text,
        "second device"
    );
    let retained = state
        .inputs
        .iter()
        .find(|item| item.content.text == "first device")
        .unwrap();
    assert_eq!(retained.content.attachments, vec![attachment]);
    assert_eq!(state.drafts.len(), 1);
    assert_eq!(
        store
            .operate_as(save("second device", vec![]), "second")
            .unwrap(),
        state
    );
    let latest = store
        .operate_as(save("second device continues", vec![]), "second")
        .unwrap();
    assert_eq!(latest.drafts.len(), 1);
    drop(store);
    let mut store = ComposerInputs::open(home.path()).unwrap();
    assert_eq!(
        store
            .operate_as(save("second device continues", vec![]), "second")
            .unwrap(),
        latest
    );
    let third = store
        .operate_as(save("third device", vec![]), "third")
        .unwrap();
    assert_eq!(third.drafts.len(), 2);
    assert_eq!(
        store
            .operate_as(save("second device continues", vec![]), "second")
            .unwrap(),
        third
    );
}
