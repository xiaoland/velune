use super::*;
use serde_json::Value;

fn antigravity_fixture(home: &std::path::Path, executable: &str) -> GatewayConfig {
    use crate::config::{Protocol, ProviderDefinition, RequestProfile};
    GatewayConfig {
        id: "synthetic-gateway".into(),
        name: "Synthetic gateway".into(),
        providers: vec![ProviderDefinition {
            enabled: true,
            id: "agy".into(),
            name: "Fixture".into(),
            execution_backend: ExecutionBackend::AntigravityCli {
                binary: home.join(executable).to_string_lossy().into_owned(),
                ssh_destination: None,
            },
            quota_source: ProviderQuotaSource::None,
            protocol: Protocol::Messages,
            request_profile: RequestProfile::Native,
            endpoint: String::new(),
            authentication: crate::provider_authentication::ProviderAuthentication {
                material: AuthenticationMaterial::AntigravityCli,
                generation: 1,
            },
            quota_authentication: Default::default(),
            billing: Default::default(),
            models: Vec::new(),
            budget: None,
            quota_limits: Vec::new(),
            codex_client_version: None,
        }],
        routes: Vec::new(),
    }
}

fn wait_for(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "quota worker did not settle");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn antigravity_quota_samples_on_demand_and_expires_refresh_failures() {
    let home = std::env::temp_dir().join(crate::new_record_key());
    let gateway = antigravity_fixture(&home, "missing-agy");
    let service = SubscriptionQuota::new(home.clone(), &[gateway], Default::default());
    let gateway_id = "synthetic-gateway";
    let provider_id = "agy";
    let view = service.source(gateway_id);
    {
        let state = service.state.lock().unwrap();
        assert_eq!(state.inflight, 0);
        assert!(
            state
                .entries
                .values()
                .next()
                .unwrap()
                .demand_until
                .is_none()
        );
    }
    let initial = service
        .query(gateway_id, provider_id, false)
        .unwrap()
        .observation;
    assert!(matches!(initial.freshness, QuotaFreshness::Unknown));
    assert!(initial.refreshing);
    wait_for(|| service.state.lock().unwrap().inflight == 0);
    {
        let mut state = service.state.lock().unwrap();
        let entry = state.entries.values_mut().next().unwrap();
        assert!(entry.demand_until.is_some());
        let now = now_ms();
        entry.observed_at_ms = now;
        entry.expires_at_ms = now + 60_000;
        entry.windows.push(QuotaWindow {
            id: "fixture-group".into(),
            model_ids: Some(vec!["fixture-model".into()]),
            used_percent: 50.0,
            reset_at_ms: None,
            window_ms: None,
            observed_at_ms: now,
            expires_at_ms: now + 60_000,
        });
    }
    assert!(matches!(
        view.snapshot(provider_id),
        QuotaSnapshot::Known { .. }
    ));
    let checking = service
        .refresh_provider(gateway_id, provider_id)
        .unwrap()
        .observation;
    assert!(checking.refreshing);
    assert!(matches!(checking.freshness, QuotaFreshness::Stale));
    wait_for(|| service.state.lock().unwrap().inflight == 0);
    let result = service
        .query(gateway_id, provider_id, false)
        .unwrap()
        .observation;
    assert!(matches!(result.freshness, QuotaFreshness::Stale));
    assert!(!result.refreshing);
    assert!(result.problem.unwrap().contains("上次观测仅供参考"));
    assert_eq!(result.windows.len(), 1);
    assert!(
        result.windows[0]
            .expires_at_ms
            .is_some_and(|expiry| expiry <= now_ms())
    );
    assert!(matches!(
        view.snapshot(provider_id),
        QuotaSnapshot::Stale { .. }
    ));
    assert!(!home.exists());
}

#[cfg(unix)]
#[test]
fn antigravity_quota_keeps_late_samples_with_their_execution_binding() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let home = std::env::temp_dir().join(crate::new_record_key());
    fs::create_dir(&home).unwrap();
    let binary = home.join("fixture-agy");
    fs::write(
            &binary,
            r#"#!/bin/sh
if [ "$1" = --version ]; then
    printf '1.5.9\n'
    exit 0
fi
if [ "$1" = acp ]; then
    IFS= read -r request
    printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
    IFS= read -r request
    printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"fixture-session","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-medium","name":"Gemini 4 Hydrogen (Medium)"}]}}}'
    exit 0
fi
[ "$1" = -p ] && [ "$2" = /usage ] || exit 1
directory="${0%/*}"
report=$(/bin/cat "$directory/report.json") || exit 1
: > "$directory/started"
while [ -f "$directory/hold" ]; do /bin/sleep 0.02; done
printf '%s\n' "$report"
"#,
        )
        .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let mut report: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/antigravity-quota/usage.json"
    ))
    .unwrap();
    report["command"]["data"]["groups"][0]["buckets"][0]["remaining_fraction"] = 0.2.into();
    let original_reset = report["command"]["data"]["groups"][0]["buckets"][1]["reset_time"].clone();
    report["command"]["data"]["groups"][0]["buckets"][1]["remaining_fraction"] = 0.0.into();
    report["command"]["data"]["groups"][0]["buckets"][1]["reset_time"] =
        "2000-01-01T00:00:00Z".into();
    fs::write(home.join("hold"), b"").unwrap();
    fs::write(
        home.join("report.json"),
        serde_json::to_vec(&report).unwrap(),
    )
    .unwrap();

    let mut gateway = antigravity_fixture(&home, "fixture-agy");
    gateway.providers[0]
        .quota_limits
        .push(crate::config::QuotaLimit {
            window_id: "gemini-weekly".into(),
            max_used_percent: 20,
            daily_percent: None,
            keep_pace: false,
        });
    let service = SubscriptionQuota::new(home.clone(), &[gateway], Default::default());
    let gateway_id = "synthetic-gateway";
    let provider_id = "agy";
    let view = service.source(gateway_id);
    assert!(
        service
            .query(gateway_id, provider_id, false)
            .unwrap()
            .observation
            .refreshing
    );
    wait_for(|| home.join("started").exists());
    assert!(
        service
            .refresh_provider(gateway_id, provider_id)
            .unwrap()
            .observation
            .refreshing
    );
    report["command"]["data"]["groups"][0]["buckets"][0]["remaining_fraction"] = 0.8.into();
    fs::write(
        home.join("report.json"),
        serde_json::to_vec(&report).unwrap(),
    )
    .unwrap();
    fs::remove_file(home.join("hold")).unwrap();
    wait_for(|| {
        !service
            .history(gateway_id, provider_id, 0)
            .unwrap()
            .points
            .is_empty()
    });
    let history = service.history(gateway_id, provider_id, 0).unwrap();
    assert_eq!(history.points.len(), 1);
    assert_eq!(history.points[0].windows.len(), 5);
    let weekly = history.points[0]
        .windows
        .iter()
        .find(|window| window.id == "gemini-weekly")
        .unwrap();
    assert_eq!(weekly.used_percent, 20.0);
    assert!(matches!(
        service
            .query(gateway_id, provider_id, false)
            .unwrap()
            .observation
            .freshness,
        QuotaFreshness::Fresh
    ));
    assert!(
        service
            .state
            .lock()
            .unwrap()
            .entries
            .values()
            .next()
            .unwrap()
            .expires_at_ms
            > now_ms()
    );
    let alerts = service.alerts(0);
    assert_eq!(alerts.alerts.len(), 1);
    assert!(matches!(alerts.alerts[0].kind, QuotaAlertKind::CapReached));
    assert_eq!(alerts.alerts[0].window_id.as_deref(), Some("gemini-weekly"));
    assert!(matches!(
        view.snapshot(provider_id),
        QuotaSnapshot::Known { .. }
    ));

    fs::remove_file(home.join("started")).unwrap();
    fs::write(home.join("hold"), b"").unwrap();
    report["command"]["data"]["groups"][0]["buckets"][0]["remaining_fraction"] = 0.0.into();
    report["command"]["data"]["groups"][0]["buckets"][1]["reset_time"] = original_reset;
    fs::write(
        home.join("report.json"),
        serde_json::to_vec(&report).unwrap(),
    )
    .unwrap();
    assert!(
        service
            .refresh_provider(gateway_id, provider_id)
            .unwrap()
            .observation
            .refreshing
    );
    wait_for(|| home.join("started").exists());
    assert_eq!(service.state.lock().unwrap().inflight, 1);

    let changed = antigravity_fixture(&home, "other-agy");
    let next = service.fork_configuration(&[changed]);
    let unread = next.alerts(0);
    assert!(unread.alerts.is_empty());
    assert_eq!(unread.cursor, alerts.cursor);
    next.state
        .lock()
        .unwrap()
        .entries
        .values_mut()
        .next()
        .unwrap()
        .retry_at = Instant::now() + Duration::from_secs(3600);
    let new = next
        .query(gateway_id, provider_id, false)
        .unwrap()
        .observation;
    assert!(matches!(new.freshness, QuotaFreshness::Unknown));
    assert!(!new.refreshing);
    fs::remove_file(home.join("hold")).unwrap();
    wait_for(|| service.state.lock().unwrap().inflight == 0);

    let old = service
        .query(gateway_id, provider_id, false)
        .unwrap()
        .observation;
    assert!(
        matches!(old.freshness, QuotaFreshness::Fresh),
        "{:?}",
        old.problem
    );
    assert_eq!(old.windows.len(), 5);
    assert!(
        old.windows
            .iter()
            .any(|window| window.used_percent == 100.0)
    );
    assert!(matches!(
        view.snapshot(provider_id),
        QuotaSnapshot::Known { .. }
    ));
    assert!(next.alerts(alerts.cursor).alerts.is_empty());
    assert!(
        next.query(gateway_id, provider_id, false)
            .unwrap()
            .observation
            .windows
            .is_empty()
    );
    assert!(
        next.history(gateway_id, provider_id, 0)
            .unwrap()
            .points
            .is_empty()
    );
    assert_eq!(
        service
            .history(gateway_id, provider_id, 0)
            .unwrap()
            .points
            .len(),
        1
    );
    assert_eq!(next.state.lock().unwrap().inflight, 0);
    fs::remove_dir_all(&home).unwrap();
}

#[test]
fn devin_and_antigravity_windows_drive_smart_and_protect_caps_at_gateway_ingress() {
    use crate::config::{ModelRoute, ProviderModel, QuotaLimit, RoutingStrategy};
    use reqwest::{Client, StatusCode};
    use velune_gateway::{
        CredentialResolutionError, CredentialResolver, CredentialTarget, ResolvedCredential,
        Runner, RunnerLaunch,
    };

    #[derive(Default)]
    struct Attempts(Mutex<Vec<String>>);
    impl CredentialResolver for Attempts {
        fn resolve(
            &self,
            reference: String,
            _: CredentialTarget,
        ) -> velune_ai::OperationFuture<Result<ResolvedCredential, CredentialResolutionError>>
        {
            self.0.lock().unwrap().push(reference);
            Box::pin(async { Err(CredentialResolutionError::Unavailable) })
        }
    }

    let home = std::env::temp_dir().join(crate::new_record_key());
    let mut gateway = antigravity_fixture(&home, "fixture-agy");
    let model = |record_key: &str, provider_model_id: &str| ProviderModel {
        record_key: record_key.into(),
        provider_model_id: provider_model_id.into(),
        nickname: record_key.into(),
        icon: None,
        context_window: None,
        max_output_tokens: None,
        reasoning_levels: None,
        request_parameters: None,
        pi_projection: None,
    };
    let mut backup = gateway.providers[0].clone();
    backup.id = "devin".into();
    backup.authentication.material = AuthenticationMaterial::DevinCli;
    backup.execution_backend = ExecutionBackend::DevinCli {
        binary: "/fixture/devin".into(),
        ssh_destination: Some("second-fixture-target".into()),
    };
    backup.models = vec![model("backup-model", "other-variant")];
    backup.quota_limits.push(QuotaLimit {
        window_id: "window:604800".into(),
        max_used_percent: 80,
        daily_percent: None,
        keep_pace: false,
    });
    gateway.providers[0].models = vec![
        model("primary-model", "hydrogen"),
        model("other-model", "argon"),
    ];
    gateway.providers[0].quota_limits.push(QuotaLimit {
        window_id: "gemini-weekly".into(),
        max_used_percent: 70,
        daily_percent: None,
        keep_pace: false,
    });
    gateway.providers.push(backup);
    gateway.routes.push(ModelRoute {
        record_key: "smart-fixture".into(),
        name: "Smart fixture".into(),
        members: vec!["primary-model".into(), "backup-model".into()],
        strategy: RoutingStrategy::Smart,
        sticky: Some(false),
        preference: None,
        standby: vec![],
        quota_limits: Default::default(),
        weights: BTreeMap::new(),
        enabled: true,
    });
    gateway.validate().unwrap();
    let service = SubscriptionQuota::new(home, std::slice::from_ref(&gateway), Default::default());
    let now = now_ms();
    let sample = |id: &str, scope: &[&str], used_percent, expiry| QuotaWindow {
        id: id.into(),
        model_ids: Some(scope.iter().map(|id| (*id).to_owned()).collect()),
        used_percent,
        reset_at_ms: None,
        window_ms: None,
        observed_at_ms: now,
        expires_at_ms: expiry,
    };
    for (provider, windows) in [
        (
            "agy",
            vec![
                sample("gemini-weekly", &["hydrogen"], 65.0, now + 60_000),
                sample("argon-weekly", &["argon"], 95.0, now + 60_000),
                sample("unknown-group", &[], 100.0, now),
            ],
        ),
        (
            "devin",
            crate::devin_quota::windows(&serde_json::json!({
                "dailyQuotaRemainingPercent": 85, "dailyQuotaResetAtUnix": now / 1000 + 86400,
                "weeklyQuotaRemainingPercent": 80, "weeklyQuotaResetAtUnix": now / 1000 + 604800,
            }), now, 60_000).unwrap(),
        ),
    ] {
        let mut state = service.state.lock().unwrap();
        let entry = state
            .entries
            .get_mut(&(gateway.id.clone(), provider.into()))
            .unwrap();
        entry.observed_at_ms = now;
        entry.expires_at_ms = windows
            .iter()
            .map(|window| window.expires_at_ms)
            .min()
            .unwrap();
        entry.windows = windows;
        entry.retry_at = Instant::now() + Duration::from_secs(3600);
    }
    let primary_ref = gateway.providers[0].credential_reference();
    let backup_ref = gateway.providers[1].credential_reference();
    let attempts = Arc::new(Attempts::default());
    let runner = Runner::start(
        gateway.to_gateway_config().unwrap(),
        RunnerLaunch {
            quotas: service.source(&gateway.id),
            ..RunnerLaunch::new(attempts.clone())
        },
        None,
    )
    .unwrap();
    let request = |model| {
        Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .unwrap()
            .post(format!("{}/messages", runner.endpoint()))
            .bearer_auth(runner.token())
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .body(
                serde_json::json!({
                    "model": format!("velune/model/{model}"),
                    "max_tokens": 64,
                    "messages": [{"role":"user","content":"fixture"}],
                })
                .to_string(),
            )
            .send()
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        request("smart-fixture").await.unwrap();
        let first = std::mem::take(&mut *attempts.0.lock().unwrap());
        assert_eq!(first.first(), Some(&backup_ref));

        // Daily allowance is still plentiful, but the weekly ceiling alone
        // must block both direct and routed requests before resolving a login.
        service
            .state
            .lock()
            .unwrap()
            .entries
            .get_mut(&(gateway.id.clone(), "devin".into()))
            .unwrap()
            .windows[1]
            .used_percent = 80.0;
        assert_eq!(
            request("backup-model").await.unwrap().status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert!(attempts.0.lock().unwrap().is_empty());
        request("smart-fixture").await.unwrap();
        let next = std::mem::take(&mut *attempts.0.lock().unwrap());
        assert_eq!(next, std::slice::from_ref(&primary_ref));

        let key = (gateway.id.clone(), "agy".into());
        service
            .state
            .lock()
            .unwrap()
            .entries
            .get_mut(&key)
            .unwrap()
            .windows[0]
            .used_percent = 80.0;
        assert_eq!(
            request("primary-model").await.unwrap().status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        assert!(attempts.0.lock().unwrap().is_empty());

        request("other-model").await.unwrap();
        let other = std::mem::take(&mut *attempts.0.lock().unwrap());
        assert_eq!(other, [primary_ref]);

        service
            .state
            .lock()
            .unwrap()
            .entries
            .get_mut(&key)
            .unwrap()
            .windows[0]
            .model_ids = Some(Vec::new());
        let missing = request("primary-model").await.unwrap();
        assert_eq!(missing.status(), StatusCode::SERVICE_UNAVAILABLE);
        let error: Value = serde_json::from_slice(&missing.bytes().await.unwrap()).unwrap();
        assert_eq!(error["error"]["code"], "quota_window_missing");
        assert!(attempts.0.lock().unwrap().is_empty());
    });
}

#[test]
fn configuration_fork_preserves_quota_and_does_not_cancel_the_running_version() {
    let home = std::env::temp_dir().join(format!("velune-quota-fork-{}", crate::new_record_key()));
    let provider = crate::config::ProviderDefinition {
        id: "fixture".into(),
        name: "Fixture".into(),
        protocol: crate::config::Protocol::Responses,
        endpoint: crate::subscription_auth::ENDPOINT.into(),
        execution_backend: crate::config::ExecutionBackend::Http,
        request_profile: crate::config::RequestProfile::CodexResponses,
        codex_client_version: Some("0.166.7".into()),
        quota_source: crate::config::ProviderQuotaSource::CodexUsage,
        authentication: crate::provider_authentication::ProviderAuthentication {
            material: AuthenticationMaterial::CodexSubscription {
                credential_id: "synthetic".into(),
                configured: true,
            },
            generation: 1,
        },
        quota_authentication: Default::default(),
        billing: Default::default(),
        models: Vec::new(),
        budget: None,
        quota_limits: Vec::new(),
        enabled: true,
    };
    let mut gateways = vec![GatewayConfig {
        id: "fixture".into(),
        name: "Fixture".into(),
        providers: vec![provider],
        routes: Vec::new(),
    }];
    let service = SubscriptionQuota::new(home.clone(), &gateways, Default::default());
    let now = now_ms();
    let old_cancellation = {
        let mut state = service.state.lock().unwrap();
        let entry = state
            .entries
            .get_mut(&("fixture".into(), "fixture".into()))
            .unwrap();
        entry.observed_at_ms = now;
        entry.expires_at_ms = now + 60_000;
        entry.windows = vec![QuotaWindow {
            id: "fixture-window".into(),
            model_ids: None,
            used_percent: 98.0,
            reset_at_ms: Some(now + 60_000),
            window_ms: Some(300_000),
            observed_at_ms: now,
            expires_at_ms: now + 60_000,
        }];
        entry.cancel.subscribe()
    };
    gateways[0].providers[0].name = "Saved label".into();
    let next = service.fork_configuration(&gateways);
    let old_epoch = service.state.lock().unwrap().entries[&("fixture".into(), "fixture".into())]
        .binding
        .as_ref()
        .unwrap()
        .epoch();
    let point = crate::QuotaHistoryPoint {
        observed_at_ms: now,
        available: Some(true),
        windows: Vec::new(),
        balances: Vec::new(),
    };
    service
        .history
        .record("fixture", "fixture", &old_epoch, point.clone());
    let observation = next.query("fixture", "fixture", false).unwrap().observation;
    assert!(matches!(observation.freshness, QuotaFreshness::Fresh));
    assert_eq!(observation.windows[0].used_percent, 98.0);
    assert!(!observation.refreshing);
    gateways[0].providers[0].codex_client_version = Some("0.166.8".into());
    next.configure(&gateways);
    {
        let state = next.state.lock().unwrap();
        let entry = &state.entries[&("fixture".into(), "fixture".into())];
        assert!(!fresh(entry));
        let binding = entry.binding.as_ref().unwrap();
        assert_eq!(binding.codex_client_version.as_deref(), Some("0.166.8"));
        assert_eq!(binding.epoch(), old_epoch);
    }
    assert_eq!(
        next.history("fixture", "fixture", 0).unwrap().points,
        vec![point.clone()]
    );
    gateways[0].providers[0].authentication.generation = 2;
    next.configure(&gateways);
    let new_epoch = next.state.lock().unwrap().entries[&("fixture".into(), "fixture".into())]
        .binding
        .as_ref()
        .unwrap()
        .epoch();
    next.history
        .record("fixture", "fixture", &new_epoch, point.clone());
    service
        .history
        .record("fixture", "fixture", &old_epoch, point.clone());
    assert_eq!(
        next.history("fixture", "fixture", 0).unwrap().points,
        vec![point]
    );
    assert!(!*old_cancellation.borrow());
    let old = service
        .query("fixture", "fixture", false)
        .unwrap()
        .observation;
    assert!(matches!(old.freshness, QuotaFreshness::Fresh));
    assert_eq!(old.windows[0].used_percent, 98.0);
    next.configure(&[]);
    service.history.record(
        "fixture",
        "fixture",
        &old_epoch,
        crate::QuotaHistoryPoint {
            observed_at_ms: now,
            available: Some(true),
            windows: Vec::new(),
            balances: Vec::new(),
        },
    );
    assert!(
        std::fs::read_dir(home.join("quota-history"))
            .unwrap()
            .next()
            .is_none()
    );
    service.stop();
    next.stop();
    let _ = std::fs::remove_dir_all(home);
}

#[test]
#[ignore = "reads the local Devin subscription via an existing CLI login"]
fn devin_live_existing_subscription_reports_both_limits_to_history_and_routing() {
    let home = tempfile::tempdir().unwrap();
    let mut gateway = antigravity_fixture(home.path(), "devin");
    let provider = &mut gateway.providers[0];
    provider.id = "devin".into();
    provider.authentication.material = AuthenticationMaterial::DevinCli;
    provider.execution_backend = ExecutionBackend::DevinCli {
        binary: std::env::var("VELUNE_TEST_DEVIN_BINARY").unwrap(),
        ssh_destination: None,
    };
    // This is the persisted source of subscriptions created before quota support.
    assert_eq!(provider.quota_source, ProviderQuotaSource::None);
    let id = &gateway.id;
    let service = SubscriptionQuota::new(
        home.path().into(),
        std::slice::from_ref(&gateway),
        Default::default(),
    );
    let view = service.source(id);
    let first = service.refresh_provider(id, "devin").unwrap();
    assert!(first.observation.refreshing);
    wait_for(|| {
        !service
            .query(id, "devin", false)
            .unwrap()
            .observation
            .refreshing
    });
    let QuotaSnapshot::Known { windows, .. } = view.snapshot("devin") else {
        panic!("no fresh quota windows");
    };
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].window_ms, Some(86_400_000));
    assert_eq!(windows[1].window_ms, Some(604_800_000));
    for w in &windows {
        assert!(w.reset_at_ms.unwrap() > w.observed_at_ms);
        println!(
            "{} remaining {}%, reset {:?}",
            w.id,
            100. - w.used_percent,
            w.reset_at_ms
        );
    }
    wait_for(|| {
        service
            .history(id, "devin", 0)
            .unwrap()
            .points
            .iter()
            .any(|point| point.windows.len() == 2)
    });
    // The same login should be usable without a managed model selection.
    let login = crate::native_quota_source::Capture::Devin {
        target: velune_agent_runtime::execution::ExecutionTarget::Local,
        home: None,
        settings: Default::default(),
    };
    let budget = velune_agent_runtime::probe::ProbeBudget::new(Duration::from_secs(15));
    let native = login.read(60_000, &budget).unwrap();
    assert_eq!(native.len(), 2);
    assert_eq!(native[1].reset_at_ms, windows[1].reset_at_ms);
    service.stop();
}
