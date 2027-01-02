use super::*;

fn model(key: &str) -> ProviderModel {
    ProviderModel {
        record_key: key.into(),
        provider_model_id: format!("{key}-model"),
        nickname: key.into(),
        icon: None,
        context_window: None,
        max_output_tokens: None,
        reasoning_levels: None,
        request_parameters: None,
        pi_projection: None,
    }
}

fn provider(key: &str, enabled: bool) -> ProviderDefinition {
    ProviderDefinition {
        id: key.into(),
        name: key.into(),
        protocol: Protocol::Responses,
        endpoint: "http://127.0.0.1:1/v1".into(),
        execution_backend: ExecutionBackend::Http,
        request_profile: RequestProfile::Native,
        quota_source: ProviderQuotaSource::None,
        authentication: Default::default(),
        quota_authentication: Default::default(),
        billing: Default::default(),
        models: vec![model(key)],
        budget: None,
        quota_limits: Vec::new(),
        codex_client_version: None,
        enabled,
    }
}

fn route(key: &str, members: &[&str], enabled: bool) -> ModelRoute {
    ModelRoute {
        record_key: key.into(),
        name: key.into(),
        members: members.iter().map(|member| member.to_string()).collect(),
        strategy: RoutingStrategy::Order,
        weights: Default::default(),
        sticky: None,
        preference: None,
        standby: Vec::new(),
        quota_limits: Default::default(),
        enabled,
    }
}

fn gateway() -> GatewayConfig {
    GatewayConfig {
        id: "default".into(),
        name: "default".into(),
        providers: vec![provider("running", true), provider("stopped", false)],
        routes: vec![
            route("disabled-route", &["running"], false),
            route("empty-route", &["stopped"], true),
        ],
    }
}

#[test]
fn dispatch_returns_the_same_typed_reason_instead_of_a_missing_fallback() {
    let gateway = gateway();
    for (key, reason) in [
        ("missing", Reason::Missing),
        ("stopped", Reason::ProviderDisabled),
        ("disabled-route", Reason::RouteDisabled),
        ("empty-route", Reason::NoAvailableMembers),
    ] {
        let error = match gateway.resolve_dispatch(key) {
            Err(error) => error,
            Ok(_) => panic!("{key} unexpectedly resolved"),
        };
        assert_eq!(error, reason, "{key}");
        let failure = error.failure();
        assert_eq!(failure.message, reason.message(), "{key}");
        assert_eq!(failure.code, reason.code(), "{key}");
        assert_eq!(failure.phase, "managed_model_selection", "{key}");
    }
    assert_eq!(
        gateway
            .resolve_dispatch("running")
            .unwrap()
            .model()
            .record_key,
        "running"
    );
}
