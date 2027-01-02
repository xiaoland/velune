use super::*;
use velune_test_support::TempRoot;

fn open(root: &TempRoot) -> Arc<VeluneApplication> {
    VeluneApplication::open(BindingOptions {
        home_directory: root.to_string_lossy().into_owned(),
        resources_directory: root.to_string_lossy().into_owned(),
    })
    .unwrap()
}

const RUNTIME_OWNER: &str = "00000000-0000-4000-8000-000000000001";

fn choices(effort: &str) -> ComposerTargetChoices {
    ComposerTargetChoices {
        runtime_id: Some("synthetic".into()),
        runtime_owner_id: Some(RUNTIME_OWNER.into()),
        choices: vec![ComposerRuntimeChoice {
            owner_id: RUNTIME_OWNER.into(),
            runtime_id: "synthetic".into(),
            choice: TurnChoice {
                model: None,
                effort: Some(effort.into()),
                permission_mode: None,
            },
        }],
        choice_edited: true,
    }
}

fn context(executor: &VeluneApplication, conversation_id: &str) -> ComposerContextKey {
    ComposerContextKey::Conversation {
        owner_id: executor.composer_owner_id().unwrap(),
        conversation_id: conversation_id.into(),
    }
}

fn saved(sync: &EditedTargetSync) -> u64 {
    match &sync.outcome {
        EditedTargetOutcome::Saved { update } => update.revision,
        EditedTargetOutcome::Pending { detail } => panic!("edited target not saved: {detail}"),
    }
}

#[test]
fn edited_choices_are_published_only_after_the_edit_is_sent() {
    let root = TempRoot::new("binding-edited-target-failure");
    let application = open(&root);
    let failed = application.edit_message_with_runtime(
        BindingMessageReference {
            runtime_id: "missing-runtime".into(),
            conversation_id: "source".into(),
            message_id: "message".into(),
        },
        EditPlacement::InPlace,
        None,
        None,
        ComposedTurn {
            ignore_daily_limit: false,
            text: "replacement".into(),
            effort: None,
            permission_mode: None,
            attachments: Vec::new(),
        },
        "captured-history-revision".into(),
        Some(EditedTarget {
            choices: choices("high"),
            expected_revision: None,
        }),
        None,
    );
    assert!(failed.is_err());
    assert!(
        application
            .read_composer_target(context(&application, "source"))
            .unwrap()
            .is_none()
    );
    application.shutdown().unwrap();
}

#[test]
fn edited_choices_keep_the_pre_send_baseline() {
    let root = TempRoot::new("binding-edited-target-baseline");
    let application = open(&root);
    let key = context(&application, "continued");

    application
        .manage_composer_inputs(ComposerInputOperation::EnsureTarget {
            context: key.clone(),
            seed: ComposerTargetChoices::default(),
        })
        .unwrap();
    let sync = application.save_edited_target(
        "continued".into(),
        EditPlacement::Fork,
        EditedTarget {
            choices: choices("high"),
            expected_revision: None,
        },
    );
    assert_eq!(sync.conversation_id, "continued");
    saved(&sync);
    let first = application
        .read_composer_target(key.clone())
        .unwrap()
        .unwrap();
    assert_eq!(first.choices, choices("high"));
    let competing = application.save_edited_target(
        "continued".into(),
        EditPlacement::Fork,
        EditedTarget {
            choices: choices("medium"),
            expected_revision: None,
        },
    );
    assert!(matches!(
        competing.outcome,
        EditedTargetOutcome::Pending { .. }
    ));
    assert_eq!(
        application
            .read_composer_target(key.clone())
            .unwrap()
            .unwrap()
            .revision,
        first.revision
    );

    application
        .manage_composer_inputs(ComposerInputOperation::SaveTarget {
            context: key.clone(),
            expected_revision: Some(first.revision),
            choices: choices("low"),
        })
        .unwrap();
    let stale = application.save_edited_target(
        "continued".into(),
        EditPlacement::InPlace,
        EditedTarget {
            choices: choices("medium"),
            expected_revision: Some(first.revision),
        },
    );
    assert!(matches!(stale.outcome, EditedTargetOutcome::Pending { .. }));
    let concurrent = application
        .read_composer_target(key.clone())
        .unwrap()
        .unwrap();
    assert_eq!(concurrent.choices, choices("low"));

    saved(&application.save_edited_target(
        "continued".into(),
        EditPlacement::InPlace,
        EditedTarget {
            choices: choices("medium"),
            expected_revision: Some(concurrent.revision),
        },
    ));
    assert_eq!(
        application
            .read_composer_target(key)
            .unwrap()
            .unwrap()
            .choices,
        choices("medium")
    );
    application.shutdown().unwrap();
}

#[test]
fn edited_choices_are_saved_at_the_composer_authority_for_the_executor() {
    let executor_root = TempRoot::new("binding-edited-target-executor");
    let authority_root = TempRoot::new("binding-edited-target-authority");
    let executor = open(&executor_root);
    let authority = open(&authority_root);
    let composed = executor
        .with_composer_authority(Some(authority.clone()))
        .unwrap();

    saved(&composed.save_edited_target(
        "continued".into(),
        EditPlacement::Fork,
        EditedTarget {
            choices: choices("high"),
            expected_revision: None,
        },
    ));
    let key = context(&executor, "continued");
    assert_eq!(
        authority
            .read_composer_target(key.clone())
            .unwrap()
            .unwrap()
            .choices,
        choices("high")
    );
    assert!(executor.read_composer_target(key).unwrap().is_none());
    executor.shutdown().unwrap();
    authority.shutdown().unwrap();
}
