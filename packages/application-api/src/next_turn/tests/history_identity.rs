use super::*;

fn unidentified() -> TurnSettings {
    let mut settings = on("runtime", "gpt");
    settings.model_selection = None;
    settings
}

#[test]
fn bare_history_never_identifies_a_gateway_model() {
    for catalog in [
        None,
        Some(vec![model(managed("key"), "Gateway", &["medium"])]),
    ] {
        let mut target = input(catalog, vec![turn(unidentified())]);
        target.runtime_choices = Some(RuntimeComposerChoices {
            runtime_id: "runtime".into(),
            runtime_type: RuntimeKind::Codex166,
            last_chosen: TurnChoice {
                model: Some(managed("key")),
                effort: Some("medium".into()),
                permission_mode: Some("workspace-write".into()),
            },
        });
        let next = resolve_next_turn(target);
        assert!(next.can_start);
        assert_eq!(next.model, None);
        assert_eq!(next.delivery_model, None);
        assert_eq!(next.effective_effort, None);
        assert_eq!(next.permission_mode, None);
    }
}

#[test]
fn identified_gateway_history_is_independent_of_other_providers_names() {
    let mut settings = on("runtime", "gpt");
    settings.model_selection = Some(managed("key"));
    let mut target = input(None, vec![turn(settings)]);
    let mut other = provider();
    other.id = "other".into();
    other.models[0].record_key = "other-key".into();
    target.providers.push(other);
    let next = resolve_next_turn(target);
    assert!(next.can_start);
    assert_eq!(next.model, Some(managed("key")));
    assert_eq!(next.delivery_model, None);
}

#[test]
fn same_named_gateway_providers_cannot_own_unidentified_history() {
    let mut target = input(None, vec![turn(unidentified())]);
    let mut other = provider();
    other.id = "other".into();
    other.models[0].record_key = "other-key".into();
    target.providers.push(other);
    target.runtime_choices = Some(RuntimeComposerChoices {
        runtime_id: "runtime".into(),
        runtime_type: RuntimeKind::Codex166,
        last_chosen: TurnChoice {
            model: Some(managed("other-key")),
            ..Default::default()
        },
    });
    let next = resolve_next_turn(target);
    assert!(next.can_start);
    assert_eq!(next.model, None);
    assert_eq!(next.delivery_model, None);
}

#[test]
fn known_native_history_requires_an_observed_matching_catalog_for_override() {
    let selection = ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "gpt".into(),
    };
    let mut settings = on("runtime", "gpt");
    settings.model_selection = Some(selection.clone());
    let mut default = model(managed("key"), "Gateway", &["medium"]);
    default.is_default = true;
    for catalog in [None, Some(vec![default])] {
        let next = resolve_next_turn(input(catalog, vec![turn(settings.clone())]));
        assert!(next.can_start);
        assert_eq!(next.delivery_model, None);
        assert!(!matches!(next.model, Some(ModelSelection::Managed { .. })));
    }
    let next = resolve_next_turn(input(
        Some(vec![model(selection.clone(), "Native", &["high"])]),
        vec![turn(settings)],
    ));
    assert_eq!(next.model, Some(selection.clone()));
    assert_eq!(next.delivery_model, None);
}

#[test]
fn confirmed_gateway_history_without_a_key_follows_only_a_unique_model() {
    let mut settings = unidentified();
    settings.model_provider = Some("velune".into());
    settings.effort = Some("high".into());
    let mut target = input(None, vec![turn(settings)]);
    let next = resolve_next_turn(target.clone());
    assert_eq!(next.model, Some(managed("key")));
    assert_eq!(next.delivery_model, None);
    assert_eq!(next.effective_effort.as_deref(), Some("high"));

    let mut other = provider();
    other.id = "other".into();
    other.models[0].record_key = "other-key".into();
    target.providers.push(other);
    assert_eq!(resolve_next_turn(target.clone()).model, None);
    target.providers.clear();
    assert_eq!(resolve_next_turn(target).model, None);
}

fn provided(provider: &str, id: &str) -> ModelSelection {
    ModelSelection::Native {
        provider_id: Some(provider.into()),
        model_id: id.into(),
    }
}

#[test]
fn saved_choice_without_a_provider_finds_its_only_native_model() {
    let catalog = vec![
        model(provided("openai", "gpt"), "GPT", &["high"]),
        model(managed("key"), "gpt", &["low"]),
    ];
    let mut target = input(Some(catalog), vec![]);
    target.kept = Some(TurnChoice {
        model: Some(native("gpt")),
        effort: Some("high".into()),
        ..Default::default()
    });
    let next = resolve_next_turn(target);
    assert!(next.can_start);
    let expected = Some(provided("openai", "gpt"));
    assert_eq!(next.model, expected);
    assert_eq!(next.delivery_model, expected);
    assert_eq!(next.delivery_choice.unwrap().model, expected);
    assert_eq!(next.effective_effort.as_deref(), Some("high"));
}

#[test]
fn saved_choice_without_a_provider_does_not_pick_between_providers() {
    let catalog = vec![
        model(provided("one", "gpt"), "GPT", &[]),
        model(provided("two", "gpt"), "GPT", &[]),
    ];
    let mut target = input(Some(catalog), vec![]);
    target.kept = Some(TurnChoice {
        model: Some(native("gpt")),
        ..Default::default()
    });
    let next = resolve_next_turn(target);
    assert!(next.chosen_model_unavailable);
    assert_eq!(next.model, None);
}
