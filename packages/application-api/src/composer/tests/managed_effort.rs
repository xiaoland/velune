use super::*;
use crate::{ModelSelection, RuntimeModel, TurnChoice};

#[test]
fn a_validated_managed_effort_applies_only_to_the_matching_choice_before_catalog_read() {
    let prepared = prepared();
    let mut basis = ComposerTargetBasis {
        request: prepared.request,
        owner_id: prepared.owner_id,
        context: prepared.context,
        default_runtime_id: prepared.default_runtime_id,
        input: prepared.basis,
        history_input: None,
    };
    let selected = ModelSelection::Managed {
        model_record_key: "managed".into(),
    };
    basis.input.known_efforts = Some(
        crate::ModelEfforts::new(
            "runtime".into(),
            Some(selected.clone()),
            crate::EffortSource::ManagedConfiguration,
        )
        .known(Some(vec!["low".into(), "high".into()]), 1),
    );
    let mut choices = ComposerTargetChoices {
        choice_edited: true,
        choices: vec![scoped("owner", "runtime")],
        ..Default::default()
    };
    choices.choices[0].choice.model = Some(selected.clone());
    let resolved = resolve_composer_target_basis(basis.clone(), choices.clone(), None).unwrap();
    assert_eq!(resolved.model, Some(selected.clone()));
    assert_eq!(resolved.effective_effort.as_deref(), Some("high"));

    let mut unread = basis.clone();
    unread.input.known_efforts = None;
    let unknown = resolve_composer_target_basis(unread, choices.clone(), None).unwrap();
    assert!(unknown.can_start);
    assert_eq!(unknown.effective_effort.as_deref(), Some("high"));

    let catalog = vec![RuntimeModel {
        selection: selected,
        name: "Managed".into(),
        provider_model_id: Some("managed-model".into()),
        reasoning_efforts: Some(vec!["low".into()]),
        is_default: false,
        managed_unavailable: None,
    }];
    let observed = resolve_composer_target_basis(
        basis.clone(),
        choices.clone(),
        Some(crate::RuntimeModelCatalog::from_models(catalog)),
    )
    .unwrap();
    assert!(observed.can_start);
    assert!(!observed.chosen_effort_unavailable);
    for choice in [
        TurnChoice {
            effort: Some("low".into()),
            ..choices.choices[0].choice.clone()
        },
        scoped("owner", "runtime").choice,
    ] {
        choices.choices[0].choice = choice;
        let next = resolve_composer_target_basis(basis.clone(), choices.clone(), None).unwrap();
        assert!(next.can_start);
        assert_eq!(next.effective_effort, choices.choices[0].choice.effort);
    }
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
            reasoning_efforts: Some(vec!["medium".into(), "high".into()]),
            provider_model_id: None,
            is_default: false,
            managed_unavailable: None,
        }]),
    ] {
        let next = resolve_test_composer_target(target.clone(), None, catalog).unwrap();
        assert!(next.can_start);
        assert!(next.continues_existing_conversation);
        assert_eq!(next.delivery_model, None);
        assert_eq!(next.effective_effort.as_deref(), Some("high"));
        assert_eq!(next.delivery_choice, None);
    }
}
