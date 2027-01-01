use super::*;
use crate::{ApplicationService, Options};

mod drafts;
mod editing;
mod persistence;

fn call(
    service: &ApplicationService,
    view: &str,
    operation: ComposerInputOperation,
) -> ComposerInputState {
    let command = Command::ManageComposerInputs { operation };
    let command = serde_json::from_slice(&serde_json::to_vec(&command).unwrap()).unwrap();
    match service
        .execute_checked(
            ClientViewId(view.into()),
            ExecutionContext {
                expected_revision: None,
            },
            command,
        )
        .unwrap()
        .response
    {
        Response::ManageComposerInputs(update) => update.state.unwrap(),
        _ => panic!("unexpected response"),
    }
}

#[test]
fn oversized_attachment_keeps_one_visible_problem_across_saves_and_reopen() {
    let home = velune_test_support::TempRoot::new("composer-oversized");
    let options = Options {
        home_directory: home.path().into(),
        resources_directory: home.path().into(),
    };
    let service = ApplicationService::open(options.clone()).unwrap();
    let execute = |command| {
        service.execute_checked(
            ClientViewId("desktop".into()),
            ExecutionContext {
                expected_revision: None,
            },
            command,
        )
    };
    let size = composer_attachment_byte_limit();
    assert!(
        execute(Command::DeclareOversizedComposerAttachment {
            name: "boundary.txt".into(),
            bytes: size
        })
        .is_err()
    );
    let Response::UploadComposerAttachment(file) =
        execute(Command::DeclareOversizedComposerAttachment {
            name: "too-large.txt".into(),
            bytes: size + 1,
        })
        .unwrap()
        .response
    else {
        panic!("expected a retained attachment")
    };
    let reason = file
        .delivery_issue
        .as_deref()
        .expect("attachment exposes its reason");
    assert!(reason.contains("20 MiB"));
    assert!(
        execute(Command::ReadComposerAttachment {
            attachment_id: file.id.clone()
        })
        .is_err()
    );

    let mut state = call(
        &service,
        "desktop",
        ComposerInputOperation::Read {
            since_revision: None,
        },
    );
    let id = state.bindings[0].input_id.clone();
    let save =
        |service: &ApplicationService, state: &ComposerInputState, text: &str, attachments| {
            let input = state.inputs.iter().find(|input| input.id == id).unwrap();
            call(
                service,
                "desktop",
                ComposerInputOperation::Save {
                    input_id: id.clone(),
                    expected_revision: Some(input.revision),
                    content: ComposerInputContent {
                        text: text.into(),
                        attachments,
                    },
                },
            )
        };
    state = save(&service, &state, "body", vec![file.clone()]);
    let legacy_file = ComposerAttachment {
        delivery_issue: None,
        ..file.clone()
    };
    state = save(&service, &state, "body after a retry", vec![legacy_file]);
    let problems = composer_attachment_problems(state);
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].detail, reason);
    service.close(false).unwrap();

    let reopened = ApplicationService::open(options).unwrap();
    let state = call(
        &reopened,
        "restored",
        ComposerInputOperation::Read {
            since_revision: None,
        },
    );
    let input = state.inputs.iter().find(|input| input.id == id).unwrap();
    assert_eq!(input.content.text, "body after a retry");
    assert_eq!(input.content.attachments, vec![file]);
    assert_eq!(composer_attachment_problems(state.clone()), problems);
    let state = save(&reopened, &state, "body after a retry", vec![]);
    assert!(composer_attachment_problems(state).is_empty());
    reopened.close(false).unwrap();
}

#[test]
fn blank_tab_contexts_keep_independent_content_and_choices_after_promotion() {
    let home = std::env::temp_dir().join(format!("velune-tab-composer-{}", identity()));
    fs::create_dir_all(&home).unwrap();
    let mut store = ComposerInputs::open(&home).unwrap();
    let owner_id = store.owner_id();
    let contexts: Vec<_> = (0..2)
        .map(|_| ComposerContextKey::Conversation {
            owner_id: owner_id.clone(),
            conversation_id: LocalConversation::draft_id(&identity()),
        })
        .collect();
    let inputs = [identity(), identity()];
    for (index, context) in contexts.iter().enumerate() {
        store
            .operate(ComposerInputOperation::Ensure {
                context: context.clone(),
                input_id: inputs[index].clone(),
                seed: ComposerInputContent {
                    text: format!("tab {index}"),
                    attachments: vec![],
                },
            })
            .unwrap();
        store
            .operate(ComposerInputOperation::EnsureTarget {
                context: context.clone(),
                seed: ComposerTargetChoices {
                    runtime_id: Some(format!("runtime-{index}")),
                    runtime_owner_id: Some(owner_id.clone()),
                    choice_edited: true,
                    ..Default::default()
                },
            })
            .unwrap();
    }
    if let ComposerContextKey::Conversation {
        conversation_id, ..
    } = &contexts[1]
    {
        store
            .legacy_edit(conversation_id.clone(), Some("tab 1".into()), None)
            .unwrap();
        assert_eq!(store.legacy_input(conversation_id).unwrap().id, inputs[1]);
    }
    let destination = ComposerContextKey::Conversation {
        owner_id: owner_id.clone(),
        conversation_id: "native-created".into(),
    };
    let choices = store.target(&contexts[0]).unwrap().choices;
    let mut promotion = ComposerPromotion {
        input_id: identity(),
        owner_id: owner_id.clone(),
        conversation_id: "native-created".into(),
        runtime_id: "runtime-0".into(),
        choices: Some(choices.clone()),
        source_draft_id: None,
        submission_id: Some("submission:synthetic".into()),
    };
    let before = store.stored.state.revision;
    assert!(
        store
            .operate(ComposerInputOperation::PromoteWithTarget {
                promotion: promotion.clone(),
            })
            .is_err()
    );
    assert!(store.target(&destination).is_none());
    assert_eq!(store.stored.state.revision, before);

    promotion.input_id = inputs[0].clone();
    assert!(
        store
            .operate(ComposerInputOperation::PromoteWithTarget {
                promotion: ComposerPromotion {
                    conversation_id: contexts[1].conversation_id().to_owned(),
                    choices: None,
                    ..promotion.clone()
                }
            })
            .is_err(),
        "a draft cannot be the destination of a native handoff"
    );
    assert_eq!(store.stored.state.revision, before);
    let committed = store
        .operate(ComposerInputOperation::PromoteWithTarget {
            promotion: promotion.clone(),
        })
        .unwrap();
    assert_eq!(committed.revision, before + 1);
    assert_eq!(
        committed.creations[0].submission_id,
        promotion.submission_id
    );
    assert_eq!(store.target(&destination).unwrap().choices, choices);
    assert_eq!(
        committed
            .bindings
            .iter()
            .find(|binding| binding.context == destination)
            .unwrap()
            .input_id,
        inputs[0],
    );
    promotion.choices = None;
    assert_eq!(
        store
            .operate(ComposerInputOperation::PromoteWithTarget {
                promotion: promotion.clone(),
            })
            .unwrap(),
        committed
    );
    let default_destination = ComposerContextKey::Conversation {
        owner_id,
        conversation_id: "native-with-default".into(),
    };
    store
        .operate(ComposerInputOperation::PromoteWithTarget {
            promotion: ComposerPromotion {
                conversation_id: default_destination.conversation_id().to_owned(),
                choices: Some(ComposerTargetChoices::default()),
                ..promotion
            },
        })
        .unwrap();
    assert_eq!(
        store.target(&default_destination).unwrap().choices,
        ComposerTargetChoices::default(),
        "an explicit unedited seed continues to follow runtime defaults"
    );
    drop(store);
    let restored = ComposerInputs::open(&home).unwrap();
    for (index, context) in contexts.iter().enumerate() {
        let binding = restored
            .stored
            .state
            .bindings
            .iter()
            .find(|binding| &binding.context == context)
            .unwrap();
        assert_eq!(binding.input_id, inputs[index]);
        assert_eq!(
            restored
                .stored
                .state
                .inputs
                .iter()
                .find(|input| input.id == inputs[index])
                .unwrap()
                .content
                .text,
            format!("tab {index}")
        );
        assert_eq!(
            restored.target(context).unwrap().choices.runtime_id,
            Some(format!("runtime-{index}"))
        );
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn content_and_target_choices_have_independent_revisions_and_stale_targets_cannot_win() {
    let home = std::env::temp_dir().join(format!("velune-composer-{}", identity()));
    fs::create_dir_all(&home).unwrap();
    let mut store = ComposerInputs::open(&home).unwrap();
    let id = store.stored.state.inputs[0].id.clone();
    let owner = store.owner_id();
    let target = ComposerContextKey::Conversation {
        owner_id: owner.clone(),
        conversation_id: "pi-target".into(),
    };
    let pi = ComposerTargetChoices {
        runtime_id: Some("pi".into()),
        runtime_owner_id: Some(owner),
        choice_edited: true,
        ..Default::default()
    };
    store
        .operate(ComposerInputOperation::SaveTarget {
            context: target.clone(),
            expected_revision: None,
            choices: pi.clone(),
        })
        .unwrap();
    let target_revision = store.target(&target).unwrap().revision;
    store
        .operate(ComposerInputOperation::Save {
            input_id: id.clone(),
            expected_revision: Some(1),
            content: ComposerInputContent {
                text: "retry".into(),
                ..Default::default()
            },
        })
        .unwrap();
    assert_eq!(
        store
            .stored
            .state
            .targets
            .iter()
            .find(|value| value.context == target)
            .unwrap()
            .revision,
        target_revision
    );
    let mut changed = pi.clone();
    changed.choices.push(ComposerRuntimeChoice {
        owner_id: store.owner_id(),
        runtime_id: "pi".into(),
        choice: TurnChoice {
            effort: Some("high".into()),
            ..Default::default()
        },
    });
    store
        .operate(ComposerInputOperation::SaveTarget {
            context: target.clone(),
            expected_revision: Some(target_revision),
            choices: changed.clone(),
        })
        .unwrap();
    assert!(
        store
            .operate(ComposerInputOperation::SaveTarget {
                context: target.clone(),
                expected_revision: Some(target_revision),
                choices: pi
            })
            .is_err()
    );
    let content = store
        .stored
        .state
        .inputs
        .iter()
        .find(|input| input.id == id)
        .unwrap();
    assert_eq!(content.revision, 2);
    assert_eq!(content.content.text, "retry");
    assert_eq!(
        store
            .stored
            .state
            .targets
            .iter()
            .find(|value| value.context == target)
            .unwrap()
            .choices,
        changed
    );
    drop(store);
    let reopened = ComposerInputs::open(&home).unwrap();
    assert_eq!(
        reopened
            .stored
            .state
            .targets
            .iter()
            .find(|value| value.context == target)
            .unwrap()
            .choices
            .runtime_id
            .as_deref(),
        Some("pi")
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn attachment_path_cannot_escape_storage() {
    let home = tempfile::tempdir().unwrap();
    let mut store = ComposerInputs::open(home.path()).unwrap();
    assert!(store.upload("../escape.png".into(), vec![0]).is_err());
}

#[test]
fn forgotten_target_revision_cannot_write_recreated_target_after_reopen() {
    let home = velune_test_support::TempRoot::new("composer-target-generation");
    let mut store = ComposerInputs::open(home.path()).unwrap();
    let owner_id = store.owner_id();
    let context = ComposerContextKey::Conversation {
        owner_id: owner_id.clone(),
        conversation_id: "native-session".into(),
    };
    let choices = |runtime: &str| ComposerTargetChoices {
        runtime_id: Some(runtime.into()),
        runtime_owner_id: Some(owner_id.clone()),
        choice_edited: true,
        ..Default::default()
    };
    let save = |expected_revision, choices| ComposerInputOperation::SaveTarget {
        context: context.clone(),
        expected_revision,
        choices,
    };

    store.operate(save(None, choices("client-a"))).unwrap();
    let old_revision = store.target(&context).unwrap().revision;
    store
        .operate(ComposerInputOperation::Forget {
            context: context.clone(),
        })
        .unwrap();
    store.operate(save(None, choices("client-b"))).unwrap();
    drop(store);

    let mut store = ComposerInputs::open(home.path()).unwrap();
    assert!(matches!(
        store.operate(save(Some(old_revision), choices("client-a"))),
        Err(Error::Contract(failure)) if failure.failure_class == FailureClass::Stale
    ));
    assert_eq!(store.target(&context).unwrap().choices, choices("client-b"));
}

#[test]
fn scoped_discard_requires_unchanged_content_and_binding_and_keeps_other_drafts() {
    let home = std::env::temp_dir().join(format!("velune-composer-{}", identity()));
    fs::create_dir_all(&home).unwrap();
    let mut store = ComposerInputs::open(&home).unwrap();
    let context = store.legacy_context("draft:original");
    let other = store.legacy_context("draft:other");
    let id = identity();
    let old = store
        .operate(ComposerInputOperation::Ensure {
            context: context.clone(),
            input_id: id.clone(),
            seed: ComposerInputContent {
                text: "retained".into(),
                ..Default::default()
            },
        })
        .unwrap();
    let binding = old
        .bindings
        .iter()
        .find(|binding| binding.context == context)
        .unwrap();
    let binding_revision = binding.revision;
    store
        .operate(ComposerInputOperation::Bind {
            context: other.clone(),
            input_id: id.clone(),
            expected_revision: None,
        })
        .unwrap();
    store
        .operate(ComposerInputOperation::Save {
            input_id: id.clone(),
            expected_revision: Some(1),
            content: ComposerInputContent {
                text: "edited elsewhere".into(),
                ..Default::default()
            },
        })
        .unwrap();
    let discard =
        |expected_binding_revision, expected_input_revision| ComposerInputOperation::DiscardDraft {
            context: context.clone(),
            input_id: id.clone(),
            expected_binding_revision,
            expected_input_revision,
        };
    let before = store.stored.state.clone();
    assert!(
        store
            .operate(discard(Some(binding_revision), Some(1)))
            .is_err()
    );
    assert!(
        store
            .operate(discard(Some(binding_revision + 1), Some(2)))
            .is_err()
    );
    assert_eq!(store.stored.state, before);
    let after = store
        .operate(discard(Some(binding_revision), Some(2)))
        .unwrap();
    let fresh = after
        .bindings
        .iter()
        .find(|binding| binding.context == context)
        .unwrap();
    assert_ne!(fresh.input_id, id);
    assert_eq!(
        after
            .inputs
            .iter()
            .find(|input| input.id == fresh.input_id)
            .unwrap()
            .content,
        Default::default()
    );
    assert_eq!(
        after
            .bindings
            .iter()
            .find(|binding| binding.context == other),
        before
            .bindings
            .iter()
            .find(|binding| binding.context == other)
    );
    assert_eq!(
        after.inputs.iter().find(|input| input.id == id),
        before.inputs.iter().find(|input| input.id == id)
    );
    assert_eq!(after.targets, before.targets);
    assert!(
        store
            .operate(discard(Some(binding_revision), Some(2)))
            .is_err()
    );
    let absent_context = store.legacy_context("draft:local-only");
    let after = store
        .operate(ComposerInputOperation::DiscardDraft {
            context: absent_context.clone(),
            input_id: identity(),
            expected_binding_revision: None,
            expected_input_revision: None,
        })
        .unwrap();
    assert!(
        after
            .bindings
            .iter()
            .any(|binding| binding.context == absent_context)
    );
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn promotion_retires_only_the_matching_local_draft_in_the_same_revision() {
    let home = velune_test_support::TempRoot::new("atomic-draft-promotion");
    let mut composer = ComposerInputs::open(home.path()).unwrap();
    let owner_id = composer.owner_id();
    let mut drafts = Vec::new();
    for text in ["first synthetic draft", "other synthetic draft"] {
        let draft = LocalConversation::draft_id(&identity());
        let input = identity();
        let context = ComposerContextKey::Conversation {
            owner_id: owner_id.clone(),
            conversation_id: draft.clone(),
        };
        composer
            .operate(ComposerInputOperation::Ensure {
                context,
                input_id: input.clone(),
                seed: ComposerInputContent {
                    text: text.into(),
                    attachments: vec![],
                },
            })
            .unwrap();
        drafts.push((draft, input));
    }
    let mut promotion = ComposerPromotion {
        input_id: drafts[0].1.clone(),
        owner_id,
        conversation_id: "native-synthetic".into(),
        runtime_id: "codex".into(),
        choices: None,
        source_draft_id: Some(drafts[0].0.clone()),
        submission_id: None,
    };
    let old_wire = serde_json::to_value(ComposerPromotion {
        source_draft_id: None,
        ..promotion.clone()
    })
    .unwrap();
    assert!(old_wire.get("sourceDraftId").is_none());
    assert!(
        serde_json::from_value::<ComposerPromotion>(old_wire)
            .unwrap()
            .source_draft_id
            .is_none()
    );
    let prior = composer.stored.state.revision;
    let result = composer
        .operate(ComposerInputOperation::PromoteWithTarget {
            promotion: promotion.clone(),
        })
        .unwrap();
    assert_eq!(result.revision, prior + 1);
    assert!(result.bindings.iter().any(|b| b.context.conversation_id() == "native-synthetic" && b.input_id == drafts[0].1));
    assert!(
        result
            .bindings
            .iter()
            .all(|b| b.context.conversation_id() != drafts[0].0)
    );
    promotion.source_draft_id = Some(drafts[1].0.clone());
    let retry = composer
        .operate(ComposerInputOperation::PromoteWithTarget { promotion })
        .unwrap();
    assert_eq!(retry, result);
    assert!(
        retry
            .bindings
            .iter()
            .any(|b| b.context.conversation_id() == drafts[1].0 && b.input_id == drafts[1].1)
    );
}
