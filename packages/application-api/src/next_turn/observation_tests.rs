use super::tests::{input, model, native};
use super::*;

#[test]
fn failed_catalog_keeps_and_identifies_the_saved_native_choice() {
    let selection = ModelSelection::Native {
        provider_id: Some("provider".into()),
        model_id: "saved".into(),
    };
    let offered = model(selection.clone(), "Saved", &[]);
    let basis = crate::ComposerTargetBasis {
        request: crate::ComposerTargetRequest {
            runtime_id: "runtime".into(),
            conversation_id: None,
        },
        owner_id: "one".into(),
        context: crate::ComposerContextKey::NewConversation,
        default_runtime_id: "runtime".into(),
        input: input(None, vec![]),
        history_input: None,
    };
    let choices = crate::ComposerTargetChoices {
        choice_edited: true,
        choices: vec![crate::ComposerRuntimeChoice {
            owner_id: "one".into(),
            runtime_id: "runtime".into(),
            choice: TurnChoice {
                model: Some(native("saved")),
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    let plan = crate::resolve_composer_plan(
        basis,
        choices,
        Some(crate::RuntimeModelCatalog {
            last_good: Some(crate::RuntimeModelKnown {
                models: vec![offered.clone()],
                observed_at_ms: 1,
                fresh: false,
            }),
            failure: Some(crate::RuntimeModelReadFailure {
                cause: crate::Failure::new(crate::FailureClass::Unavailable, "offline"),
                at_ms: 2,
            }),
            ..Default::default()
        }),
        false,
    )
    .unwrap();
    assert_eq!(plan.next.choice.model, Some(selection));
    assert!(plan.next.can_start);
    assert!(plan.next.models.contains(&offered));
}

#[test]
fn retained_catalog_uses_same_saved_identity_for_history_summary_and_composer() {
    let selection = ModelSelection::Native {
        provider_id: Some("provider".into()),
        model_id: "saved".into(),
    };
    let offered = model(selection.clone(), "Saved", &["low"]);
    let observation = crate::RuntimeModelCatalog {
        last_good: Some(crate::RuntimeModelKnown {
            models: vec![offered.clone()],
            observed_at_ms: 1,
            fresh: false,
        }),
        failure: Some(crate::RuntimeModelReadFailure {
            cause: crate::Failure::new(crate::FailureClass::Unavailable, "offline"),
            at_ms: 2,
        }),
        ..Default::default()
    };
    let mut basis = input(None, vec![]);
    basis.kept = Some(TurnChoice {
        model: Some(native("saved")),
        effort: Some("high".into()),
        ..Default::default()
    });
    let history = resolve_observed_history_turn(basis.clone(), None, Some(observation.clone()));
    let summary = resolve_observed_next_turn(basis, Some(observation));
    for next in [history, summary] {
        assert_eq!(next.choice.model, Some(selection.clone()));
        assert_eq!(next.models, vec![offered.clone()]);
        assert!(next.can_start);
        assert!(!next.chosen_effort_unavailable);
    }
    assert_eq!(
        runtime_model_entry(Some(native("saved")), vec![offered.clone()]),
        Some(offered)
    );
}

#[test]
fn transport_failure_retains_rows_without_rejecting_a_saved_choice() {
    let mut basis = input(None, vec![]);
    basis.kept = Some(TurnChoice {
        model: Some(native("saved")),
        effort: Some("high".into()),
        ..Default::default()
    });
    let catalog = crate::RuntimeModelCatalog {
        last_good: Some(crate::RuntimeModelKnown {
            models: vec![model(native("other"), "Other", &["low"])],
            observed_at_ms: 1,
            fresh: true,
        }),
        ..Default::default()
    };
    let retained = retain_runtime_model_observation(Some(catalog));
    let next = resolve_observed_next_turn(basis, Some(retained));
    assert!(next.can_start);
    assert!(!next.chosen_model_unavailable);
    assert_eq!(next.choice.model, Some(native("saved")));
    assert_eq!(next.models.len(), 1);
}

#[test]
fn unread_effort_can_be_changed_on_current_model() {
    let mut basis = input(None, vec![]);
    basis.conversation_runtime_id = Some("runtime".into());
    basis.turn_settings.push(TurnSettings {
        runtime_id: Some("runtime".into()),
        model_selection: Some(native("current")),
        effort: Some("medium".into()),
        ..Default::default()
    });
    let next = resolve_next_turn(basis);
    assert!(!next.effort_ready);
    assert_eq!(next.effective_effort.as_deref(), Some("medium"));
    let changed = change_next_turn(
        next,
        None,
        TurnChoiceChange::Effort {
            level: Some("high".into()),
        },
    )
    .expect("unread capability must allow explicit choice");
    assert_eq!(changed.choice.effort.as_deref(), Some("high"));
}
