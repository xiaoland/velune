use super::*;
use serde_json::Value;

fn codex_draft() -> ProviderDraft {
    let template = crate::provider_templates()
        .into_iter()
        .find(|template| template.id == "codexSubscription")
        .unwrap();
    ProviderDraft {
        id: "subscription".into(),
        name: "Subscription".into(),
        protocol: template.protocol,
        endpoint: template.endpoint,
        execution_backend: template.execution_backend,
        request_profile: template.request_profile,
        authentication_source: template.authentication_source,
        quota_source: template.quota_source,
        models: vec![],
        budget: None,
        quota_limits: vec![],
        codex_client_version: None,
        enabled: true,
    }
}

fn save(gateways: &mut Vec<GatewayConfig>, draft: &ProviderDraft) -> Result<(), Error> {
    edit_provider(
        gateways,
        "default",
        ProviderEdit::Save {
            provider: draft.clone(),
            authentication: AuthenticationEdit::Keep,
            quota_authentication: None,
        },
        &|_| unreachable!(),
    )
    .map(|_| ())
}

#[test]
fn codex_version_defaults_and_persists_without_changing_login() {
    let mut gateways = vec![];
    let mut draft = codex_draft();
    save(&mut gateways, &draft).unwrap();
    let login = gateways[0].providers[0].authentication.clone();
    let automatic = serde_json::to_value(&gateways[0]).unwrap();

    assert!(
        automatic["providers"][0]
            .get("codexClientVersion")
            .is_none()
    );
    let old_config: GatewayConfig = serde_json::from_value(automatic.clone()).unwrap();
    assert_eq!(serde_json::to_value(&old_config).unwrap(), automatic);
    assert_eq!(
        old_config.to_gateway_config().unwrap().providers[0]
            .codex_client_version
            .as_deref(),
        Some(crate::default_codex_client_version()),
    );

    draft.codex_client_version = Some(" 0.166.0 ".into());
    save(&mut gateways, &draft).unwrap();
    let stored = serde_json::to_string(&gateways[0]).unwrap();
    let reloaded: GatewayConfig = serde_json::from_str(&stored).unwrap();
    assert_eq!(
        GatewaySummary::from(&reloaded).providers[0]
            .codex_client_version
            .as_deref(),
        Some("0.166.0"),
    );
    assert_eq!(
        reloaded.to_gateway_config().unwrap().providers[0]
            .codex_client_version
            .as_deref(),
        Some("0.166.0"),
    );

    draft.codex_client_version = Some(" ".into());
    save(&mut gateways, &draft).unwrap();
    let current: Value = serde_json::to_value(&gateways[0]).unwrap();
    assert_eq!(current, automatic);
    assert_eq!(gateways[0].providers[0].authentication, login);
}

#[test]
fn invalid_codex_version_is_rejected() {
    let mut gateways = vec![];
    let mut draft = codex_draft();
    save(&mut gateways, &draft).unwrap();
    for value in ["0.167", "0.167.0-preview", "0.167.0\r\nVersion: 1.0.0"] {
        draft.codex_client_version = Some(value.into());
        assert!(save(&mut gateways.clone(), &draft).is_err());
    }
}

#[test]
fn disabling_and_reenabling_a_provider_preserves_route_membership_and_config_bytes() {
    let mut gateways = vec![];
    let mut draft = codex_draft();
    draft.models = vec![velune_application_api::ProviderModel {
        record_key: "model-key".into(),
        provider_model_id: "gpt-synthetic".into(),
        nickname: String::new(),
        icon: None,
        context_window: None,
        max_output_tokens: None,
        reasoning_levels: None,
        request_parameters: None,
    }];
    save(&mut gateways, &draft).unwrap();
    edit_provider(
        &mut gateways,
        "default",
        ProviderEdit::SaveRoute {
            route: ModelRoute {
                record_key: "route-key".into(),
                name: "Synthetic route".into(),
                members: vec!["model-key".into()],
                strategy: RoutingStrategy::Order,
                weights: Default::default(),
                sticky: None,
                preference: None,
                standby: Vec::new(),
                quota_limits: Default::default(),
                enabled: true,
            },
        },
        &|_| unreachable!(),
    )
    .unwrap();
    let before = serde_json::to_string(&gateways[0]).unwrap();
    let reloaded: GatewayConfig = serde_json::from_str(&before).unwrap();
    assert!(
        reloaded.providers[0].enabled,
        "missing enabled means enabled"
    );
    assert!(reloaded.routes[0].enabled, "missing enabled means enabled");

    draft.enabled = false;
    save(&mut gateways, &draft).unwrap();
    assert!(!gateways[0].providers[0].enabled);
    assert_eq!(gateways[0].routes[0].members, ["model-key"]);
    assert!(
        serde_json::to_string(&gateways[0])
            .unwrap()
            .contains("\"enabled\":false")
    );

    draft.enabled = true;
    save(&mut gateways, &draft).unwrap();
    assert_eq!(
        serde_json::to_string(&gateways[0]).unwrap(),
        before,
        "re-enabling must restore the exact configuration bytes",
    );

    let mut disabled_route = gateways[0].routes[0].clone();
    disabled_route.enabled = false;
    edit_provider(
        &mut gateways,
        "default",
        ProviderEdit::SaveRoute {
            route: disabled_route,
        },
        &|_| unreachable!(),
    )
    .unwrap();
    assert!(!gateways[0].routes[0].enabled);
    assert_eq!(gateways[0].routes[0].members, ["model-key"]);
    let mut restored_route = gateways[0].routes[0].clone();
    restored_route.enabled = true;
    edit_provider(
        &mut gateways,
        "default",
        ProviderEdit::SaveRoute {
            route: restored_route,
        },
        &|_| unreachable!(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(&gateways[0]).unwrap(),
        before,
        "re-enabling a route must restore the exact configuration bytes",
    );
}

#[test]
fn availability_only_detection_covers_provider_and_route_toggles() {
    let mut gateways = vec![];
    let mut draft = codex_draft();
    draft.models = vec![velune_application_api::ProviderModel {
        record_key: "model".into(),
        provider_model_id: "gpt-synthetic".into(),
        nickname: String::new(),
        icon: None,
        context_window: None,
        max_output_tokens: None,
        reasoning_levels: None,
        request_parameters: None,
    }];
    save(&mut gateways, &draft).unwrap();
    let mut disabled = draft.clone();
    disabled.enabled = false;
    assert!(availability_only_save(
        &gateways,
        "default",
        &ProviderEdit::Save {
            provider: disabled,
            authentication: AuthenticationEdit::Keep,
            quota_authentication: None,
        },
    ));
    let mut renamed = draft.clone();
    renamed.name = "Renamed".into();
    assert!(!availability_only_save(
        &gateways,
        "default",
        &ProviderEdit::Save {
            provider: renamed,
            authentication: AuthenticationEdit::Keep,
            quota_authentication: None,
        },
    ));

    let route = ModelRoute {
        record_key: "route".into(),
        name: "Route".into(),
        members: vec!["model".into()],
        strategy: RoutingStrategy::Order,
        weights: Default::default(),
        sticky: None,
        preference: None,
        standby: Vec::new(),
        quota_limits: Default::default(),
        enabled: true,
    };
    edit_provider(
        &mut gateways,
        "default",
        ProviderEdit::SaveRoute {
            route: route.clone(),
        },
        &|_| unreachable!(),
    )
    .unwrap();
    let mut disabled_route = route.clone();
    disabled_route.enabled = false;
    assert!(availability_only_save(
        &gateways,
        "default",
        &ProviderEdit::SaveRoute {
            route: disabled_route,
        },
    ));
    let mut changed_route = route;
    changed_route.name = "Changed".into();
    assert!(!availability_only_save(
        &gateways,
        "default",
        &ProviderEdit::SaveRoute {
            route: changed_route,
        },
    ));
}
