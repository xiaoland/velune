use super::*;
use velune_gateway::{
    CreditBudget, ProviderBudget, RoutePreference, UnknownQuotaSource, runtime::preview_route,
};

fn nested(address: &str) -> GatewayConfig {
    let mut config = gateway_config(Api::Responses, address);
    config
        .providers
        .push(provider("c", Api::Responses, address));
    let mut inner = config.routes[0].clone();
    inner.record_key = "accounts".into();
    inner.strategy = RoutingStrategy::Rotate;
    config.routes[0].strategy = RoutingStrategy::Rotate;
    config.routes[0].members = vec!["accounts".into(), "c-model".into()];
    config.routes.push(inner);
    config
}

#[tokio::test]
async fn nested_routes_count_once_and_previews_never_consume_a_turn() {
    let (upstream, address) = Upstream::start().await;
    let config = nested(&address);
    let health = SchedulingState::default();
    let runner = Runner::start(
        config.clone(),
        RunnerLaunch {
            health: health.clone(),
            ..RunnerLaunch::new(Arc::new(Keys))
        },
        None,
    )
    .unwrap();
    for id in ["a", "c", "b", "c", "a"] {
        upstream.reply(id, Reply::json(200, Api::Responses.success()));
        for _ in 0..2 {
            let plan = preview_route(&config, "route", &health, &UnknownQuotaSource).unwrap();
            assert_eq!(plan[0].model, format!("{id}-model"));
        }
        let sent = send(&runner, Api::Responses, "velune/model/route", false).await;
        assert_eq!(sent.status, 200, "{}", sent.body);
    }
    assert_eq!(
        upstream.hits(),
        [
            "/a/v1/responses",
            "/c/v1/responses",
            "/b/v1/responses",
            "/c/v1/responses",
            "/a/v1/responses"
        ]
    );
}

#[test]
fn routes_reject_cycles_and_duplicate_leaves_even_with_different_paths() {
    let mut config = nested("https://example.org");
    assert!(config.validate().is_ok());
    config.routes[1].members.push("route".into());
    assert!(config.validate().is_err());
    config.routes[1].members.pop();
    config.routes[0].members.push("b-model".into());
    assert!(config.validate().is_err());
}

struct Budget {
    daily_used: f64,
    credits: u64,
    window: QuotaWindow,
}

impl Budget {
    // The scheduler samples its clock before asking for a cached observation.
    fn new(daily_used: f64, credits: u64) -> Self {
        let mut w = quota_window(None);
        w.used_percent = 60.;
        w.window_ms = Some(1000000);
        w.reset_at_ms = Some(w.observed_at_ms + 700000);
        Self {
            daily_used,
            credits,
            window: w,
        }
    }
}

impl QuotaSource for Budget {
    fn snapshot(&self, _: &str) -> QuotaSnapshot {
        QuotaSnapshot::Known {
            available: Some(true),
            windows: vec![self.window.clone()],
        }
    }
    fn daily(&self, _: &str, _: &QuotaWindow, now: i64) -> Option<(f64, i64)> {
        Some((self.daily_used, now + 60000))
    }
    fn usd_cents(&self, _: &str, _: &CreditBudget) -> Option<u64> {
        Some(self.credits)
    }
}
#[test]
fn smart_routes_block_daily_and_credit_limits_before_using_standby() {
    let mut config = nested("https://example.org");
    config.routes[0].standby = vec!["c-model".into()];
    config.providers[0].quota_limits = vec![QuotaLimit {
        window_id: "daily".into(),
        max_used_percent: 100,
        daily_percent: Some(14),
        keep_pace: false,
    }];
    config.providers[1].budget = Some(ProviderBudget {
        credits: Some(CreditBudget {
            reserve_cents: 100,
            ..Default::default()
        }),
        ..Default::default()
    });
    let health = SchedulingState::default();
    let plan = preview_route(&config, "route", &health, &Budget::new(14., 100)).unwrap();
    assert_eq!(plan[0].model, "c-model");
    assert_eq!(plan[0].reason, "standby");
    assert_eq!(plan[1].reason, "daily_limit");
    assert_eq!(
        plan[1].blocked_limit.as_ref().unwrap().daily_percent,
        Some(14)
    );
    assert!(plan[1].retry_at_ms.is_some());
    assert_eq!(plan[2].reason, "credit_reserve");
    assert!(plan[1].rank.is_none());
    let plan = preview_route(&config, "route", &health, &Budget::new(13., 100)).unwrap();
    assert_eq!(plan[0].model, "a-model");
    config.providers[0].quota_limits[0].keep_pace = true;
    let plan = preview_route(&config, "route", &health, &Budget::new(13., 101)).unwrap();
    assert_eq!(plan[0].model, "b-model");
    assert_eq!(plan[2].reason, "quota_pacing");
}
#[test]
fn smart_routes_prefer_explicit_free_models_but_never_promote_a_backup() {
    let mut config = gateway_config(Api::Responses, "https://example.org");
    config.routes[0].strategy = RoutingStrategy::Smart;
    config.routes[0].preference = Some(RoutePreference::FreeFirst);
    config.providers[1].budget = Some(ProviderBudget {
        free_models: vec!["b-native".into()],
        ..Default::default()
    });
    let health = SchedulingState::default();
    let plan = preview_route(&config, "route", &health, &UnknownQuotaSource).unwrap();
    assert_eq!(plan[0].model, "b-model");
    config.routes[0].standby.push("b-model".into());
    let plan = preview_route(&config, "route", &health, &UnknownQuotaSource).unwrap();
    assert_eq!(plan[0].model, "a-model");
}

#[tokio::test]
async fn daily_budget_applies_to_direct_calls_and_nested_failover() {
    let (upstream, address) = Upstream::start().await;
    let mut config = nested(&address);
    config.routes[0].standby = vec!["c-model".into()];
    config.providers[0].quota_limits = vec![QuotaLimit {
        window_id: "daily".into(),
        max_used_percent: 100,
        daily_percent: Some(14),
        keep_pace: false,
    }];
    config.providers[1].budget = Some(ProviderBudget {
        credits: Some(CreditBudget {
            reserve_cents: 100,
            ..Default::default()
        }),
        ..Default::default()
    });
    let runner = Runner::start(
        config,
        RunnerLaunch {
            quotas: Arc::new(Budget::new(14., 100)),
            ..RunnerLaunch::new(Arc::new(Keys))
        },
        None,
    )
    .unwrap();
    for model in [
        "velune/model/a-model",
        "velune/model/b-model",
        "velune/model/accounts",
    ] {
        let response = send(&runner, Api::Responses, model, false).await;
        assert_eq!(response.status, 429, "{model} {}", response.body);
    }
    upstream.reply("c", Reply::json(200, Api::Responses.success()));
    let response = send(&runner, Api::Responses, "velune/model/route", false).await;
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(upstream.hits(), ["/c/v1/responses"]);
}

fn daily(allowance: u8) -> QuotaLimit {
    QuotaLimit {
        window_id: "daily".into(),
        max_used_percent: 100,
        daily_percent: Some(allowance),
        keep_pace: false,
    }
}

#[test]
fn route_quota_uses_outermost_matching_provider_window_without_mutating_defaults() {
    let mut config = nested("https://example.org");
    let provider = config.providers[0].id.clone();
    config.providers[0].quota_limits = vec![daily(14)];
    config.routes[1]
        .quota_limits
        .insert(provider.clone(), vec![daily(10)]);
    let allowed = |config: &GatewayConfig, key, used| {
        let plan = preview_route(
            config,
            key,
            &SchedulingState::default(),
            &Budget::new(used, 200),
        )
        .unwrap();
        plan.iter()
            .find(|item| item.model == "a-model")
            .unwrap()
            .rank
            .is_some()
    };
    assert!(!allowed(&config, "route", 11.));
    config.routes[0]
        .quota_limits
        .insert(provider.clone(), vec![daily(20)]);
    assert!(allowed(&config, "route", 15.));
    assert!(!allowed(&config, "route", 20.));
    assert!(!allowed(&config, "accounts", 11.));
    assert!(allowed(&config, "a-model", 11.));
    assert!(!allowed(&config, "a-model", 14.));
    let mut other = daily(5);
    other.window_id = "missing".into();
    config.providers[0].quota_limits.push(other);
    assert!(!allowed(&config, "route", 1.));
    for bad in [
        vec![daily(0)],
        vec![daily(101)],
        vec![daily(14), daily(15)],
        vec![],
    ] {
        config.routes[0].quota_limits.insert(provider.clone(), bad);
        assert!(config.validate().is_err());
    }
    config.routes[0].quota_limits.clear();
    config.routes[1]
        .quota_limits
        .insert(config.providers[2].id.clone(), vec![daily(14)]);
    assert!(config.validate().is_err());
}

#[tokio::test]
async fn daily_exception_is_scoped_to_one_turn_and_one_logical_model() {
    let (upstream, address) = Upstream::start().await;
    let mut config = nested(&address);
    config.providers[0].quota_limits = vec![daily(14)];
    config.providers[1].quota_limits = vec![QuotaLimit {
        max_used_percent: 60,
        ..daily(14)
    }];
    let runner = Runner::start(
        config,
        RunnerLaunch {
            quotas: Arc::new(Budget::new(14., 100)),
            ..RunnerLaunch::new(Arc::new(Keys))
        },
        None,
    )
    .unwrap();
    let accounts = "velune/model/accounts";
    assert_eq!(
        send(&runner, Api::Responses, accounts, false).await.status,
        429
    );
    runner.begin_turn(Some("accounts")).unwrap();
    assert!(runner.begin_user_turn().is_err());
    assert_eq!(
        send(&runner, Api::Responses, "velune/model/a-model", false)
            .await
            .status,
        429
    );
    for _ in 0..2 {
        upstream.reply("a", Reply::json(200, Api::Responses.success()));
        let result = send(&runner, Api::Responses, accounts, false).await;
        assert_eq!(result.status, 200, "{}", result.body);
    }
    runner.finish_user_turn();
    runner.begin_user_turn().unwrap();
    assert_eq!(
        send(&runner, Api::Responses, accounts, false).await.status,
        429
    );
    runner.finish_user_turn();
    // The foreground prompt can settle while a subagent keeps the runner alive.
    runner.begin_turn(Some("accounts")).unwrap();
    runner.clear_daily_exception();
    assert_eq!(
        send(&runner, Api::Responses, accounts, false).await.status,
        429
    );
    runner.finish_user_turn();
    assert_eq!(upstream.hits(), ["/a/v1/responses", "/a/v1/responses"]);
}
