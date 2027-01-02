use super::*;

#[test]
fn unknown_catalog_does_not_block_or_invent_delivery_choices() {
    let target = input(None, vec![]);
    let resolvers: [fn(NextTurnInput) -> NextTurn; 2] =
        [resolve_next_turn, |input| resolve_history_turn(input, None)];
    for resolve in resolvers {
        let next = resolve(target.clone());
        assert!(next.can_start);
        assert_eq!(next.delivery_model, None);
        assert_eq!(next.effective_effort, None);
        let mut explicit = target.clone();
        let choice = TurnChoice {
            model: Some(native("unobserved")),
            effort: Some("high".into()),
            ..Default::default()
        };
        explicit.kept = Some(choice.clone());
        let next = resolve(explicit);
        assert!(next.can_start);
        assert_eq!(next.delivery_model, choice.model);
        assert_eq!(next.delivery_choice, Some(choice));
    }
}

#[test]
fn history_prefers_recorded_model_then_current_but_rejects_deleted_managed_model() {
    let mut current = on("runtime", "current");
    current.model_selection = Some(native("current"));
    let mut original = on("runtime", "retired");
    original.model_selection = Some(native("retired"));
    let mut target = input(
        Some(vec![model(native("current"), "Current", &["medium"])]),
        vec![turn(current)],
    );
    assert_eq!(
        resolve_history_turn(target.clone(), Some(original.clone())).delivery_model,
        Some(native("current"))
    );
    target
        .catalog
        .as_mut()
        .unwrap()
        .last_good
        .as_mut()
        .unwrap()
        .models
        .push(model(native("retired"), "Original", &["high"]));
    assert_eq!(
        resolve_history_turn(target.clone(), Some(original.clone())).delivery_model,
        Some(native("retired"))
    );
    original.model_selection = Some(managed("deleted"));
    for catalog in [None, target.catalog.clone()] {
        target.catalog = catalog;
        let next = resolve_history_turn(target.clone(), Some(original.clone()));
        assert!(!next.can_start);
        assert_eq!(
            next.model_unavailable_reason,
            Some(ManagedModelUnavailableReason::Missing)
        );
    }
}

#[test]
fn editing_a_retired_model_follows_current_settings() {
    let mut default = model(native("new"), "New", &["medium"]);
    default.is_default = true;
    let mut target = input(Some(vec![default]), vec![turn(on("runtime", "retired"))]);
    let edit = resolve_history_turn(target.clone(), None);
    assert!(edit.can_start);
    assert_eq!(edit.model, None);
    assert_eq!(edit.delivery_model, None);
    target.kept = Some(TurnChoice {
        model: Some(native("new")),
        ..Default::default()
    });
    let changed = resolve_history_turn(target.clone(), None);
    assert!(!changed.chosen_model_unavailable);
    assert_eq!(changed.model, Some(native("new")));
    target.kept = None;
    target.runtime_type.as_mut().unwrap().id = RuntimeKind::ClaudeCode;
    let alias = resolve_history_turn(target, None);
    assert_eq!(alias.model, Some(native("retired")));
    assert!(!alias.chosen_model_unavailable);
}
