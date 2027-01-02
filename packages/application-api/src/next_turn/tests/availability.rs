use super::*;

fn route(key: &str, member: &str, enabled: bool) -> ModelRoute {
    ModelRoute {
        record_key: key.into(),
        name: format!("Route {key}"),
        members: vec![member.into()],
        strategy: RoutingStrategy::Order,
        weights: Default::default(),
        sticky: None,
        preference: None,
        standby: Vec::new(),
        quota_limits: Default::default(),
        enabled,
    }
}

fn pending_managed_input(route: ModelRoute, turns: Vec<TranscriptTurn>) -> NextTurnInput {
    let mut input = input(None, turns);
    input.routes = vec![route];
    input
}

#[test]
fn a_disabled_provider_model_leaves_the_picker_and_blocks_instead_of_falling_back() {
    let mut current = on("runtime", "key");
    current.model_selection = Some(managed("key"));
    let mut read = pending_managed_input(route("route", "key", true), vec![turn(current)]);
    read.providers[0].enabled = false;
    let mut default = model(native("default"), "Default", &[]);
    default.is_default = true;
    read.catalog = Some(crate::RuntimeModelCatalog::from_models(vec![
        default,
        model(managed("key"), "gpt · Provider", &[]),
        model(managed("route"), "Route route", &[]),
    ]));

    let next = resolve_next_turn(read);
    assert!(
        !next
            .models
            .iter()
            .any(|model| model.selection == managed("key"))
    );
    assert_eq!(next.model, None);
    assert!(next.chosen_model_unavailable);
    assert_eq!(
        next.model_unavailable_reason,
        Some(ManagedModelUnavailableReason::ProviderDisabled)
    );
    assert_eq!(next.model_name.as_deref(), Some("gpt · Provider"));
    let route = next
        .models
        .iter()
        .find(|model| model.selection == managed("route"))
        .expect("a memberless route remains visible as unavailable");
    assert_eq!(
        route.managed_unavailable,
        Some(ManagedModelUnavailableReason::NoAvailableMembers)
    );
}

#[test]
fn a_disabled_route_leaves_the_picker_but_keeps_its_name_and_reason() {
    let mut read = pending_managed_input(route("route", "key", false), vec![]);
    read.kept = Some(TurnChoice {
        model: Some(managed("route")),
        ..TurnChoice::default()
    });

    let next = resolve_next_turn(read);
    assert!(
        !next
            .models
            .iter()
            .any(|model| model.selection == managed("route"))
    );
    assert!(
        next.models
            .iter()
            .any(|model| model.selection == managed("key"))
    );
    assert!(next.chosen_model_unavailable);
    assert_eq!(next.model, None);
    assert_eq!(
        next.model_unavailable_reason,
        Some(ManagedModelUnavailableReason::RouteDisabled)
    );
    assert_eq!(next.model_name.as_deref(), Some("Route route"));
}

#[test]
fn a_route_without_available_members_is_visible_but_cannot_be_sent() {
    let mut read = pending_managed_input(route("route", "key", true), vec![]);
    read.providers[0].enabled = false;
    read.kept = Some(TurnChoice {
        model: Some(managed("route")),
        ..TurnChoice::default()
    });

    let next = resolve_next_turn(read);
    let offered = next
        .models
        .iter()
        .find(|model| model.selection == managed("route"))
        .expect("the route explains why it is unavailable");
    assert_eq!(
        offered.managed_unavailable,
        Some(ManagedModelUnavailableReason::NoAvailableMembers)
    );
    assert!(next.chosen_model_unavailable);
    assert_eq!(
        next.model_unavailable_reason,
        Some(ManagedModelUnavailableReason::NoAvailableMembers)
    );
}
