use super::*;
use crate::{ModelSelection, RuntimeModel, TurnChoice};

#[test]
fn a_validated_managed_effort_applies_only_to_the_matching_choice_before_catalog_read() {
    let prepared = prepared();
    let basis = ComposerTargetBasis {
        request: prepared.request,
        owner_id: prepared.owner_id,
        context: prepared.context,
        default_runtime_id: prepared.default_runtime_id,
        input: prepared.basis,
        validated_managed_effort: Some(ManagedComposerEffort {
            model_record_key: "managed".into(),
            effort: "high".into(),
        }),
        history_input: None,
    };
    let selected = ModelSelection::Managed {
        model_record_key: "managed".into(),
    };
    let mut choices = ComposerTargetChoices {
        choice_edited: true,
        choices: vec![scoped("owner", "runtime")],
        ..Default::default()
    };
    choices.choices[0].choice.model = Some(selected.clone());
    let resolved = resolve_composer_target_basis(basis.clone(), choices.clone(), None).unwrap();
    assert_eq!(resolved.model, Some(selected.clone()));
    assert_eq!(resolved.effective_effort.as_deref(), Some("high"));

    let mut old_reply = serde_json::to_value(&basis).unwrap();
    old_reply
        .as_object_mut()
        .unwrap()
        .remove("validatedManagedEffort");
    let old = serde_json::from_value(old_reply).unwrap();
    let unknown = resolve_composer_target_basis(old, choices.clone(), None).unwrap();
    assert!(unknown.can_start);
    assert_eq!(unknown.effective_effort.as_deref(), Some("high"));

    let catalog = vec![RuntimeModel {
        selection: selected,
        name: "Managed".into(),
        provider_model_id: Some("managed-model".into()),
        reasoning_efforts: vec!["low".into()],
        is_default: false,
        managed_unavailable: None,
    }];
    let observed =
        resolve_composer_target_basis(basis.clone(), choices.clone(), Some(catalog)).unwrap();
    assert!(!observed.can_start);
    assert!(observed.chosen_effort_unavailable);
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
