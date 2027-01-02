mod managed_effort;

use super::test_fixtures::*;
use super::*;
use crate::{ModelSelection, RuntimeModel, TurnChoiceChange};

#[test]
fn retained_catalog_is_displayed_without_rejecting_a_choice() {
    let choices = ComposerTargetChoices {
        runtime_id: Some("runtime".into()),
        runtime_owner_id: Some("owner".into()),
        choices: vec![scoped("owner", "runtime")],
        choice_edited: true,
    };
    let mut models = catalog();
    for model in &mut models {
        model.reasoning_efforts = vec!["low".into()];
    }
    for observation in [
        Some(crate::RuntimeModelCatalog {
            attempt: Some(1),
            ..crate::RuntimeModelCatalog::from_models(models.clone())
        }),
        Some(crate::RuntimeModelCatalog {
            failure: Some(crate::RuntimeModelReadFailure {
                cause: crate::Failure::new(crate::FailureClass::Unavailable, "offline"),
                at_ms: 1,
            }),
            ..crate::RuntimeModelCatalog::from_models(models.clone())
        }),
    ] {
        let plan =
            prepare_composer_plan(prepared(), Some(choices.clone()), observation, false).unwrap();
        assert!(plan.next.can_start);
        assert!(!plan.next.chosen_effort_unavailable);
        assert!(
            plan.next
                .models
                .iter()
                .any(|row| row.selection == model("selected"))
        );
    }
    let current = prepare_composer_plan(
        prepared(),
        Some(choices),
        Some(crate::RuntimeModelCatalog::from_models(models)),
        false,
    )
    .unwrap();
    assert!(current.next.chosen_effort_unavailable);
    assert!(!current.next.can_start);
}

#[test]
fn unedited_target_ignores_stale_observed_owner_runtime_and_choices() {
    let stale = ComposerTargetChoices {
        runtime_id: Some("old-runtime".into()),
        runtime_owner_id: Some("old-owner".into()),
        choices: vec![scoped("owner", "runtime")],
        choice_edited: false,
    };
    assert_eq!(
        normalize_composer_target_choices(stale.clone()),
        ComposerTargetChoices::default()
    );
    let resolved = resolve_composer_target(prepared(), Some(stale), Some(catalog())).unwrap();
    assert_eq!(resolved.model, Some(model("current")));
    assert_eq!(resolved.effective_effort.as_deref(), Some("low"));
}

#[test]
fn target_resolution_requires_the_prepared_owner_runtime_and_scoped_choice() {
    let valid = ComposerTargetChoices {
        runtime_id: Some("runtime".into()),
        runtime_owner_id: Some("owner".into()),
        choices: vec![
            scoped("another-owner", "runtime"),
            scoped("owner", "runtime"),
        ],
        choice_edited: true,
    };
    assert_eq!(normalize_composer_target_choices(valid.clone()), valid);
    let resolved =
        resolve_composer_target(prepared(), Some(valid.clone()), Some(catalog())).unwrap();
    assert_eq!(resolved.model, Some(model("selected")));
    assert_eq!(resolved.effective_effort.as_deref(), Some("high"));
    for wrong_owner in [false, true] {
        let mut stale = valid.clone();
        if wrong_owner {
            stale.runtime_owner_id = Some("another-owner".into());
        } else {
            stale.runtime_id = Some("another-runtime".into());
        }
        assert!(resolve_composer_target(prepared(), Some(stale), Some(catalog())).is_none());
    }
    for row in [
        scoped("another-owner", "runtime"),
        scoped("owner", "another-runtime"),
    ] {
        let mut choices = valid.clone();
        choices.choices = vec![row];
        let resolved = resolve_composer_target(prepared(), Some(choices), Some(catalog())).unwrap();
        assert_eq!(resolved.model, Some(model("current")));
        assert_eq!(resolved.effective_effort.as_deref(), Some("low"));
    }
}

#[test]
fn an_existing_claude_session_can_send_with_an_unlisted_historical_alias() {
    let mut target = prepared();
    target.basis.runtime_type = Some(crate::RuntimeTypeDescriptor {
        id: crate::RuntimeKind::ClaudeCode,
        family_id: String::new(),
        compatible_versions: String::new(),
        can_rename_conversations: false,
        can_delete_conversations: false,
        can_side_chat: false,
        launch_options: false,
        agent_info: false,
        session_options: false,
        native_account_quota: false,
        runtime_authentication: false,
        remote_resources: false,
        supported_protocols: vec![],
        supported_provider_protocols: vec![],
        name: String::new(),
        fields: vec![],
        permission_modes: vec![],
    });
    let mut draft = target.clone();
    draft.request.conversation_id = Some("draft:claude".into());
    let first = prepare_window_composer_plan(
        draft,
        None,
        Some(crate::RuntimeModelCatalog::from_models(vec![])),
        None,
        None,
        false,
    )
    .unwrap();
    assert_eq!(first.claude_catalog_model.as_deref(), Some("current"));
    target.basis.conversation_runtime_id = Some("runtime".into());
    target.basis.turn_settings = vec![crate::conversation::TurnSettings {
        runtime_id: Some("runtime".into()),
        model: Some("historical-alias".into()),
        model_selection: Some(model("historical-alias")),
        effort: Some("high".into()),
        ..Default::default()
    }];
    let mut models = catalog();
    models[0].is_default = true;
    models[1].reasoning_efforts.clear();

    let continued = prepare_composer_plan(
        target.clone(),
        None,
        Some(crate::RuntimeModelCatalog::from_models(models.clone())),
        false,
    )
    .unwrap();
    assert_eq!(
        continued.claude_catalog_model.as_deref(),
        Some("historical-alias")
    );
    let changed = change_composer_target(
        continued.next,
        Default::default(),
        "owner".into(),
        None,
        TurnChoiceChange::Model {
            selection: Some(model("claude-unlisted")),
        },
    )
    .unwrap();
    let replacement = prepare_composer_plan(
        target.clone(),
        Some(changed.choices),
        Some(crate::RuntimeModelCatalog::from_models(models.clone())),
        false,
    )
    .unwrap();
    assert_eq!(
        replacement.claude_catalog_model.as_deref(),
        Some("claude-unlisted")
    );
    assert!(replacement.next.chosen_model_unavailable);

    let next = resolve_composer_target(target, None, Some(models)).unwrap();
    assert!(
        next.can_start,
        "following a historical alias needs no effort override"
    );
    assert_eq!(next.model, Some(model("historical-alias")));
    assert_eq!(next.delivery_model, None);
    assert_eq!(next.delivery_choice, None);

    let mut with_default = catalog();
    with_default[1].is_default = true;
    let mut unrecorded = prepared();
    unrecorded.basis.conversation_runtime_id = Some("runtime".into());
    unrecorded.basis.turn_settings = vec![crate::conversation::TurnSettings {
        runtime_id: Some("runtime".into()),
        effort: Some("high".into()),
        ..Default::default()
    }];
    let next = resolve_composer_target(unrecorded, None, Some(with_default)).unwrap();
    assert_eq!(next.model, None);
    assert_eq!(next.effective_effort.as_deref(), Some("high"));
    assert_eq!(next.delivery_model, None);
    assert_eq!(next.delivery_choice, None);
}

#[test]
fn an_existing_session_without_turn_settings_does_not_reuse_new_session_effort() {
    let mut target = prepared();
    target.basis.conversation_runtime_id = Some("runtime".into());
    target.basis.new_conversation = crate::config::NewConversationChoice::Chosen {
        choice: TurnChoice {
            effort: Some("high".into()),
            ..Default::default()
        },
    };

    let next = resolve_composer_target(target, None, None).unwrap();
    assert!(
        next.can_start,
        "a new session's default effort must not gate an existing session"
    );
    assert_eq!(next.choice.effort, None);
    assert_eq!(next.delivery_choice, None);
}

#[test]
fn continuing_an_existing_conversation_can_follow_an_unknown_runtime_default() {
    let mut target = prepared();
    target.basis.conversation_runtime_id = Some("runtime".into());
    target.basis.turn_settings = vec![crate::conversation::TurnSettings {
        runtime_id: Some("runtime".into()),
        effort: Some("high".into()),
        ..Default::default()
    }];
    let mut mixed = catalog();
    mixed[0].reasoning_efforts = vec!["medium".into()];
    mixed[1].reasoning_efforts.clear();

    for models in [None, Some(mixed.clone())] {
        let next = resolve_composer_target(target.clone(), None, models).unwrap();
        assert!(next.can_start);
        assert_eq!(next.model, None);
        assert_eq!(next.effective_effort.as_deref(), Some("high"));
    }

    let mut with_default = mixed.clone();
    with_default[0].is_default = true;
    let next = resolve_composer_target(target.clone(), None, Some(with_default)).unwrap();
    assert_eq!(next.effective_effort.as_deref(), Some("high"));

    let mut recorded = target.clone();
    recorded.basis.turn_settings[0].model = Some("current".into());
    recorded.basis.turn_settings[0].model_selection = Some(model("current"));
    let mut previous = mixed.clone();
    previous[0].reasoning_efforts.push("high".into());
    let next = resolve_composer_target(recorded, None, Some(previous)).unwrap();
    assert_eq!(next.model, Some(model("current")));
    assert_eq!(next.effective_effort.as_deref(), Some("high"));

    let mut explicit = scoped("owner", "runtime");
    explicit.choice = TurnChoice {
        model: Some(model("retired-model")),
        ..Default::default()
    };
    let choices = ComposerTargetChoices {
        choices: vec![explicit.clone()],
        choice_edited: true,
        ..Default::default()
    };
    let next = resolve_composer_target(target.clone(), Some(choices), Some(mixed.clone())).unwrap();
    assert!(next.chosen_model_unavailable);

    explicit.choice.model = None;
    explicit.choice.effort = Some("high".into());
    let choices = ComposerTargetChoices {
        choices: vec![explicit],
        choice_edited: true,
        ..Default::default()
    };
    let next = resolve_composer_target(target.clone(), Some(choices.clone()), Some(mixed.clone()))
        .unwrap();
    assert!(!next.effort_ready);

    let mut offered = choices.clone();
    offered.choices[0].choice.model = Some(model("current"));
    let next = resolve_composer_target(target.clone(), Some(offered.clone()), Some(mixed.clone()))
        .unwrap();
    assert!(!next.can_start && next.chosen_effort_unavailable);
    assert_eq!(
        next.delivery_choice,
        Some(offered.choices[0].choice.clone())
    );
    mixed[0].reasoning_efforts.push("high".into());
    let next = resolve_composer_target(target.clone(), Some(offered.clone()), Some(mixed.clone()))
        .unwrap();
    assert!(next.can_start && !next.chosen_effort_unavailable);
    assert_eq!(
        next.delivery_choice,
        Some(offered.choices[0].choice.clone())
    );

    for id in [None, Some(LocalConversation::draft_id("test"))] {
        target.request.conversation_id = id;
        let next = resolve_composer_target(target.clone(), None, Some(mixed.clone())).unwrap();
        assert!(!next.effort_ready);
    }
}

#[test]
fn target_changes_keep_other_scopes_without_freezing_observed_defaults() {
    let other = vec![
        scoped("another-owner", "runtime"),
        scoped("owner", "another-runtime"),
    ];
    let choices = ComposerTargetChoices {
        runtime_id: Some("runtime".into()),
        runtime_owner_id: Some("owner".into()),
        choices: other.clone(),
        choice_edited: true,
    };
    let update = change_composer_target(
        next(),
        choices,
        "owner".into(),
        None,
        TurnChoiceChange::Effort {
            level: Some("high".into()),
        },
    )
    .unwrap();
    assert_eq!(&update.choices.choices[..2], &other);
    assert_eq!(
        update.choices.choices[2],
        ComposerRuntimeChoice {
            owner_id: "owner".into(),
            runtime_id: "runtime".into(),
            choice: TurnChoice {
                model: None,
                effort: Some("high".into()),
                permission_mode: None,
            },
        }
    );
    assert_eq!(update.runtime_choices.unwrap().last_chosen.model, None);
    assert!(update.choices.choice_edited);
    let cleared = change_composer_target(
        next(),
        update.choices,
        "owner".into(),
        None,
        TurnChoiceChange::Effort { level: None },
    )
    .unwrap();
    assert_eq!(cleared.choices.choices, other);
    assert_eq!(cleared.choices.runtime_id.as_deref(), Some("runtime"));
    assert_eq!(cleared.choices.runtime_owner_id.as_deref(), Some("owner"));
}

fn retired_target() -> PreparedComposerTarget {
    let mut target = prepared();
    target.request.conversation_id = None;
    target.target.choices = ComposerTargetChoices {
        choices: vec![scoped("owner", "runtime"), scoped("other", "runtime")],
        choice_edited: true,
        ..Default::default()
    };
    let saved = &mut target.target.choices.choices[0].choice;
    saved.model = Some(model("retired"));
    saved.permission_mode = Some("read_only".into());
    target
}

fn refreshed_catalog() -> Vec<RuntimeModel> {
    let mut models = catalog();
    models[1].is_default = true;
    models[1].reasoning_efforts.clear();
    models
}

#[test]
fn a_reusable_preference_is_repaired_once_for_display_delivery_and_promotion() {
    let target = retired_target();
    let original = target.target.choices.clone();
    let plan = prepare_composer_plan(
        target.clone(),
        None,
        Some(crate::RuntimeModelCatalog::from_models(refreshed_catalog())),
        true,
    )
    .unwrap();
    let choice = &plan.choices.choices[0].choice;
    assert_eq!(choice.model, Some(model("selected")));
    assert_eq!(plan.next.model, choice.model);
    assert_eq!(&plan.next.choice, choice);
    assert!(plan.next.effort_ready);
    assert!(!plan.next.chosen_model_unavailable);
    assert_eq!(choice.effort, None);
    assert_eq!(choice.permission_mode.as_deref(), Some("read_only"));
    assert_eq!(plan.choices.choices[1], original.choices[1]);

    let pending = prepare_composer_plan(target.clone(), None, None, true).unwrap();
    assert_eq!(pending.choices, original);
    assert_eq!(pending.next.model, Some(model("retired")));
    let offered = prepare_composer_plan(
        target,
        None,
        Some(crate::RuntimeModelCatalog::from_models(catalog())),
        true,
    )
    .unwrap();
    assert_eq!(offered.choices, original);
    assert!(offered.next.chosen_model_unavailable);
}

#[test]
fn rejection_never_substitutes_a_manual_model_provider_route_draft_or_policy() {
    let mut draft = retired_target();
    draft.context = ComposerContextKey::Conversation {
        owner_id: "owner".into(),
        conversation_id: "draft:mine".into(),
    };
    draft.request.conversation_id = Some("draft:mine".into());
    let mut route = retired_target();
    route.target.choices.choices[0].choice.model = Some(ModelSelection::Managed {
        model_record_key: "route".into(),
    });
    let mut provider = retired_target();
    provider.target.choices.choices[0].choice.model = Some(ModelSelection::Native {
        provider_id: Some("private".into()),
        model_id: "retired".into(),
    });
    let mut policy = retired_target();
    policy.basis.new_conversation = crate::NewConversationChoice::Chosen {
        choice: policy.target.choices.choices.remove(0).choice,
    };
    let mut ambiguous = refreshed_catalog();
    ambiguous[0].is_default = true;
    for (target, reuse, catalog) in [
        (retired_target(), false, refreshed_catalog()),
        (draft, true, refreshed_catalog()),
        (route, true, refreshed_catalog()),
        (provider, true, refreshed_catalog()),
        (policy, true, refreshed_catalog()),
        (retired_target(), true, ambiguous),
    ] {
        let original = target.target.choices.clone();
        let plan = prepare_composer_plan(
            target,
            None,
            Some(crate::RuntimeModelCatalog::from_models(catalog)),
            reuse,
        )
        .unwrap();
        assert_eq!(plan.choices, original);
        assert!(plan.next.chosen_model_unavailable);
        assert!(!plan.next.effort_ready);
        assert_eq!(plan.next.model, None);
        assert_ne!(plan.next.model_name.as_deref(), Some("selected"));
    }
}

#[test]
fn a_retired_explicit_effort_blocks_the_plan() {
    let mut target = retired_target();
    target.target.choices.choices[0].choice.model = Some(model("selected"));
    let mut models = refreshed_catalog();
    models[1].reasoning_efforts = vec!["low".into()];
    let plan = prepare_composer_plan(
        target,
        None,
        Some(crate::RuntimeModelCatalog::from_models(models)),
        false,
    )
    .unwrap();
    assert!(!plan.next.can_start);
    assert!(plan.next.chosen_effort_unavailable);
    assert_eq!(plan.next.choice.effort, plan.next.effective_effort);
    assert_eq!(
        plan.choices.choices[0].choice.effort,
        plan.next.effective_effort
    );
}

#[test]
fn window_choice_stays_stable_when_the_application_last_choice_changes() {
    let mut target = prepared();
    target.request.conversation_id = None;
    target.basis.runtime_type = Some(crate::RuntimeTypeDescriptor {
        id: crate::RuntimeKind::Codex166,
        family_id: String::new(),
        compatible_versions: String::new(),
        can_rename_conversations: false,
        can_delete_conversations: false,
        can_side_chat: false,
        launch_options: false,
        agent_info: false,
        session_options: false,
        native_account_quota: false,
        runtime_authentication: false,
        remote_resources: false,
        supported_protocols: vec![],
        supported_provider_protocols: vec![],
        name: String::new(),
        fields: vec![],
        permission_modes: vec![],
    });
    target.basis.new_conversation = crate::NewConversationChoice::LastChosen;
    target.target.choices = ComposerTargetChoices::default();
    let window = scoped("owner", "runtime");
    let application = crate::RuntimeComposerChoices {
        runtime_id: "runtime".into(),
        runtime_type: crate::RuntimeKind::Codex166,
        last_chosen: TurnChoice {
            model: Some(model("current")),
            ..Default::default()
        },
    };
    let plan = prepare_window_composer_plan(
        target.clone(),
        None,
        Some(crate::RuntimeModelCatalog::from_models(catalog())),
        Some(window.clone()),
        Some(application.clone()),
        false,
    )
    .unwrap();
    assert_eq!(plan.next.model, window.choice.model);
    assert_eq!(plan.choices.choices, vec![window]);

    let untouched = prepare_window_composer_plan(
        target,
        None,
        Some(crate::RuntimeModelCatalog::from_models(catalog())),
        None,
        Some(application),
        false,
    )
    .unwrap();
    assert_eq!(untouched.next.model, Some(model("current")));
}

#[test]
fn the_effective_permission_and_delivery_agree_through_inheritance_edits_and_reset() {
    let mut target = prepared();
    target.request.conversation_id = None;
    target.basis.new_conversation = crate::NewConversationChoice::LastChosen;
    target.basis.agent_permission = Some(crate::AgentPermissionDefault::Fixed {
        mode: "other".into(),
    });
    target.basis.permission_options = Some(crate::PermissionOptions::Known {
        modes: ["inherited", "other"]
            .into_iter()
            .map(|id| crate::PermissionMode {
                id: id.into(),
                label: id.into(),
                detail: String::new(),
            })
            .collect(),
    });
    let window = |permission: Option<&str>| ComposerRuntimeChoice {
        owner_id: "owner".into(),
        runtime_id: "runtime".into(),
        choice: TurnChoice {
            permission_mode: permission.map(str::to_owned),
            ..Default::default()
        },
    };
    let resolve = |permission, choices| {
        prepare_window_composer_plan(
            target.clone(),
            choices,
            None,
            Some(window(permission)),
            None,
            false,
        )
        .unwrap()
    };
    let inherited = resolve(Some("inherited"), None);
    assert_eq!(inherited.execution_source, ComposerExecutionSource::Window);
    assert_eq!(inherited.next.permission_mode.unwrap().id, "other");
    assert_eq!(
        inherited
            .next
            .delivery_choice
            .unwrap()
            .permission_mode
            .as_deref(),
        Some("other")
    );

    for permission in [Some("inherited"), None] {
        let choices = ComposerTargetChoices {
            choice_edited: true,
            choices: vec![window(permission)],
            ..Default::default()
        };
        let edited = resolve(permission, Some(choices));
        assert_eq!(edited.execution_source, ComposerExecutionSource::Draft);
        assert_eq!(
            edited
                .next
                .permission_mode
                .as_ref()
                .map(|mode| mode.id.as_str()),
            permission
        );
        assert_eq!(
            edited
                .next
                .delivery_choice
                .unwrap()
                .permission_mode
                .as_deref(),
            permission
        );
    }
}

#[test]
fn resetting_a_draft_model_survives_saving_the_effective_window_choice() {
    let mut target = prepared();
    target.request.conversation_id = None;
    target.basis.runtime_type = Some(crate::RuntimeTypeDescriptor {
        id: crate::RuntimeKind::Codex166,
        family_id: String::new(),
        compatible_versions: String::new(),
        can_rename_conversations: false,
        can_delete_conversations: false,
        can_side_chat: false,
        launch_options: false,
        agent_info: false,
        session_options: false,
        native_account_quota: false,
        runtime_authentication: false,
        remote_resources: false,
        supported_protocols: vec![],
        supported_provider_protocols: vec![],
        name: String::new(),
        fields: vec![],
        permission_modes: vec![],
    });
    let mut models = catalog();
    models[0].is_default = true;
    let previous = scoped("owner", "runtime");
    let plan = |choices, window| {
        prepare_window_composer_plan(
            target.clone(),
            choices,
            Some(crate::RuntimeModelCatalog::from_models(models.clone())),
            Some(window),
            None,
            false,
        )
        .unwrap()
    };
    let selected = plan(None, previous.clone());
    let reset = edit_composer_execution(selected.next, TurnChoiceChange::Model { selection: None })
        .unwrap();
    let empty_window = ComposerRuntimeChoice {
        choice: reset.clone(),
        ..previous
    };
    let draft = ComposerTargetChoices {
        choices: vec![empty_window.clone()],
        choice_edited: true,
        ..Default::default()
    };
    let applied = plan(Some(draft.clone()), empty_window.clone());
    let saved_window = ComposerRuntimeChoice {
        choice: composer_effective_execution(applied.next)
            .unwrap()
            .last_chosen,
        ..empty_window
    };
    assert_eq!(saved_window.choice.model, Some(model("current")));

    let reopened = plan(Some(draft), saved_window.clone());
    assert_eq!(reopened.execution_source, ComposerExecutionSource::Draft);
    assert_eq!(reopened.next.model, saved_window.choice.model);
    assert_eq!(
        reopened.next.choice.model, None,
        "the picker still follows the agent default"
    );
    assert_eq!(reopened.next.delivery_choice.unwrap(), reset);

    let new_draft = plan(None, saved_window);
    assert_eq!(new_draft.execution_source, ComposerExecutionSource::Window);
    assert_eq!(new_draft.next.choice.model, Some(model("current")));
}

#[test]
fn window_history_repairs_a_retired_model_on_a_mac_draft_but_preserves_an_explicit_choice() {
    let mut target = retired_target();
    target.context = ComposerContextKey::Conversation {
        owner_id: "owner".into(),
        conversation_id: "draft:mine".into(),
    };
    target.request.conversation_id = Some("draft:mine".into());
    let explicit = std::mem::take(&mut target.target.choices);
    let window = explicit.choices[0].clone();
    let inherited = prepare_window_composer_plan(
        target.clone(),
        None,
        Some(crate::RuntimeModelCatalog::from_models(refreshed_catalog())),
        Some(window.clone()),
        None,
        false,
    )
    .unwrap();
    assert_eq!(inherited.next.model, Some(model("selected")));
    assert_eq!(
        inherited.choices.choices[0].choice.model,
        inherited.next.model
    );

    let explicit = prepare_window_composer_plan(
        target,
        Some(explicit),
        Some(crate::RuntimeModelCatalog::from_models(refreshed_catalog())),
        Some(window),
        None,
        false,
    )
    .unwrap();
    assert!(explicit.next.chosen_model_unavailable);
}

#[test]
fn remote_first_send_before_model_catalog_preserves_recorded_high_effort() {
    let mut target = prepared();
    target.basis.runtime_type = Some(crate::RuntimeTypeDescriptor {
        id: crate::RuntimeKind::Codex166,
        family_id: String::new(),
        compatible_versions: String::new(),
        can_rename_conversations: false,
        can_delete_conversations: false,
        can_side_chat: false,
        launch_options: false,
        agent_info: false,
        session_options: false,
        native_account_quota: false,
        runtime_authentication: false,
        remote_resources: false,
        supported_protocols: vec![],
        supported_provider_protocols: vec![],
        name: String::new(),
        fields: vec![],
        permission_modes: vec![],
    });
    target.basis.conversation_runtime_id = Some("runtime".into());
    let native = ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "gpt".into(),
    };
    target.basis.turn_settings = vec![crate::conversation::TurnSettings {
        runtime_id: Some("runtime".into()),
        model: Some("gpt".into()),
        model_selection: Some(native.clone()),
        effort: Some("high".into()),
        ..Default::default()
    }];
    let gateway = ModelSelection::Managed {
        model_record_key: "key".into(),
    };
    target.basis.runtime_choices = Some(crate::RuntimeComposerChoices {
        runtime_id: "runtime".into(),
        runtime_type: crate::RuntimeKind::Codex166,
        last_chosen: TurnChoice {
            model: Some(gateway),
            effort: Some("medium".into()),
            ..Default::default()
        },
    });
    for catalog in [
        None,
        Some(vec![RuntimeModel {
            selection: native.clone(),
            name: "Native".into(),
            reasoning_efforts: vec!["medium".into(), "high".into()],
            provider_model_id: None,
            is_default: false,
            managed_unavailable: None,
        }]),
    ] {
        let next = resolve_composer_target(target.clone(), None, catalog).unwrap();
        assert!(next.can_start);
        assert!(next.continues_existing_conversation);
        assert_eq!(next.delivery_model, None);
        assert_eq!(next.effective_effort.as_deref(), Some("high"));
        assert_eq!(next.delivery_choice, None);
    }
}
