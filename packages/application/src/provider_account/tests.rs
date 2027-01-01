use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

const TEST_CLIENT_VERSION: &str = "0.166.7";

fn full_entry_key(name: &str) -> EntryKey {
    (name.into(), CollectionScope::Full)
}

#[test]
fn analysis_demand_is_independent_from_settings_and_reports_failure_after_backoff() {
    let service = Arc::new(ProviderAccountService {
        changes: Default::default(),
        home: PathBuf::from("/synthetic"),
        same_accounts: same_account::SameAccountObservations::new(PathBuf::from("/synthetic")),
        state: Mutex::new(State::default()),
    });
    let analysis_key = ("scope".into(), CollectionScope::Analysis);
    {
        let mut state = service.state.lock().unwrap();
        state.bindings.insert(
            ("g".into(), "p".into()),
            Binding::ChatGpt(Capture {
                credential_id: "unused".into(),
                generation: 1,
                codex_client_version: TEST_CLIENT_VERSION.into(),
                cache_key: "scope".into(),
            }),
        );
        state.inflight = MAX_INFLIGHT;
    }
    assert!(
        service
            .query("g", "p", false)
            .unwrap()
            .model_usage
            .is_none()
    );
    let cancel = {
        let state = service.state.lock().unwrap();
        assert!(!state.entries.contains_key(&analysis_key));
        state.entries[&full_entry_key("scope")].cancel.clone()
    };
    service.finish(
        &full_entry_key("scope"),
        &cancel,
        Ok(Collected {
            snapshot: Snapshot {
                identity_key: Some("opaque-account".into()),
                credits: Some(ProviderAccountCredits {
                    has_credits: Some(true),
                    unlimited: Some(false),
                    balance: Some("2".into()),
                }),
                credits_observed: Some(observation_now()),
                ..Snapshot::default()
            },
            succeeded: true,
            ..Collected::default()
        }),
    );
    service.state.lock().unwrap().inflight = MAX_INFLIGHT;
    assert!(service.query_analysis("g", "p", false).unwrap().refreshing);
    let cancel = service.state.lock().unwrap().entries[&analysis_key]
        .cancel
        .clone();
    service.finish(&analysis_key, &cancel, Err("synthetic model error".into()));
    let analysis = service.query_analysis("g", "p", false).unwrap();
    assert_eq!(analysis.state, ProviderAccountState::PartialFailure);
    assert_eq!(
        analysis.failures[0].source,
        ProviderAccountSource::AnalyticsUsage
    );
    assert_eq!(analysis.credits.unwrap().balance.as_deref(), Some("2"));
    assert!(service.query("g", "p", false).unwrap().failures.is_empty());
}

#[test]
fn credits_query_preserves_scope_and_adopts_newer_full_usage() {
    let service = Arc::new(ProviderAccountService {
        changes: Default::default(),
        home: PathBuf::from("/synthetic"),
        same_accounts: same_account::SameAccountObservations::new(PathBuf::from("/synthetic")),
        state: Mutex::new(State::default()),
    });
    let credits_key = ("scope".into(), CollectionScope::Credits);
    let full_key = full_entry_key("scope");
    {
        let mut state = service.state.lock().unwrap();
        state.bindings.insert(
            ("g".into(), "p".into()),
            Binding::ChatGpt(Capture {
                credential_id: "unused".into(),
                generation: 1,
                codex_client_version: TEST_CLIENT_VERSION.into(),
                cache_key: "scope".into(),
            }),
        );
        state.inflight = MAX_INFLIGHT;
    }

    let (initial, _) = service.query_credits("g", "p", false).unwrap().unwrap();
    assert!(initial.refreshing);
    assert!(initial.observation.is_none());
    let cancel = {
        let state = service.state.lock().unwrap();
        assert!(!state.entries.contains_key(&full_key));
        state.entries[&credits_key].cancel.clone()
    };
    let observation = |balance: &str, observed: Observation| Collected {
        snapshot: Snapshot {
            identity_key: Some("opaque-account".into()),
            credits: Some(ProviderAccountCredits {
                has_credits: Some(true),
                unlimited: Some(false),
                balance: Some(balance.into()),
            }),
            credits_observed: Some(observed),
            ..Snapshot::default()
        },
        succeeded: true,
        ..Collected::default()
    };
    let zero = Observation {
        at: "first".into(),
        instant: Instant::now() - Duration::from_secs(1),
    };
    service.finish(&credits_key, &cancel, Ok(observation("0", zero)));
    service.state.lock().unwrap().inflight = MAX_INFLIGHT;
    let (cached, identity) = service.query_credits("g", "p", false).unwrap().unwrap();
    assert_eq!(cached.observation.unwrap().balance.as_deref(), Some("0"));
    assert_eq!(identity.as_deref(), Some("opaque-account"));
    assert!(!cached.refreshing);
    assert!(service.query("g", "p", false).unwrap().refreshing);

    let full_cancel = service.state.lock().unwrap().entries[&full_key]
        .cancel
        .clone();
    let mut newer = observation("4.5", observation_now());
    newer
        .failures
        .push(failure(ProviderAccountSource::Profile, "合成失败"));
    service.finish(&full_key, &full_cancel, Ok(newer));
    let (new, _) = service.query_credits("g", "p", false).unwrap().unwrap();
    assert_eq!(new.observation.unwrap().balance.as_deref(), Some("4.5"));
    assert!(!new.stale);
    assert!(!new.failed);
    assert!(!new.refreshing);
    let full = service.query("g", "p", false).unwrap();
    assert_eq!(full.state, ProviderAccountState::PartialFailure);
    assert_eq!(full.failures[0].source, ProviderAccountSource::Profile);
}

#[test]
fn profile_fixture_maps_root_stats_metadata_and_raw_daily_dates() {
    let payload = serde_json::json!({
        "stats": {
            "lifetime_tokens": 123456,
            "peak_daily_tokens": 45678,
            "longest_running_turn_sec": 7200,
            "current_streak_days": 3,
            "longest_streak_days": 9,
            "daily_usage_buckets": [{"start_date":"2026-11-15","tokens":321}],
            "fast_mode_usage_percentage": 12.5,
            "most_used_reasoning_effort": "medium",
            "most_used_reasoning_effort_percentage": 55.0,
            "unique_skills_used": 2,
            "total_skills_used": 6,
            "total_threads": 8,
            "top_invocations": [{"type":"skill","skill_name":"sample","usage_count":4}]
        },
        "metadata": {"stats_as_of":"2026-11-15","generated_at":"2026-11-16T10:00:00Z","stats_error":null}
    });
    let mut collected = Collected::default();
    collect_profile_payload(payload, &mut collected);
    assert!(collected.succeeded && collected.failures.is_empty());
    assert!(collected.snapshot.profile_observed.is_some());
    let profile = collected.snapshot.profile.unwrap();
    assert_eq!(profile.lifetime_tokens, Some(123456));
    assert_eq!(profile.peak_daily_tokens, Some(45678));
    assert_eq!(profile.longest_task_seconds, Some(7200));
    assert_eq!(profile.current_streak_days, Some(3));
    assert_eq!(profile.longest_streak_days, Some(9));
    assert_eq!(profile.fast_mode_percent, Some(12.5));
    assert_eq!(profile.reasoning_effort.as_deref(), Some("medium"));
    assert_eq!(profile.reasoning_effort_percent, Some(55.0));
    assert_eq!(profile.skills_explored, Some(2));
    assert_eq!(profile.total_skills_used, Some(6));
    assert_eq!(profile.total_threads, Some(8));
    assert_eq!(
        profile.daily.unwrap(),
        [ProviderAccountDailyUsage {
            date: "2026-11-15".into(),
            tokens: 321
        }]
    );
    assert_eq!(profile.stats_as_of.as_deref(), Some("2026-11-15"));
    assert_eq!(
        profile.generated_at.as_deref(),
        Some("2026-11-16T10:00:00Z")
    );
    let invocations = profile.top_invocations.unwrap();
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0].kind, "skill");
    assert_eq!(invocations[0].display_name, "sample");
    assert_eq!(invocations[0].usage_count, 4);
}

#[test]
fn missing_or_partial_daily_bucket_invalidates_profile_payload() {
    for bucket in [
        serde_json::json!({"tokens":4}),
        serde_json::json!({"start_date":"2026-11-15"}),
        serde_json::json!({"start_date":"","tokens":4}),
        serde_json::json!({"start_date":"2026-11-15","tokens":-1}),
    ] {
        let mut collected = Collected::default();
        collect_profile_payload(
            serde_json::json!({
                "stats":{"lifetime_tokens":10,"daily_usage_buckets":[
                    {"start_date":"2026-11-14","tokens":5}, bucket
                ]}, "metadata":{"generated_at":"2026-11-16T10:00:00Z"}
            }),
            &mut collected,
        );
        assert!(!collected.succeeded);
        assert!(collected.snapshot.profile.is_none());
        assert!(collected.snapshot.profile_observed.is_none());
        assert_eq!(collected.failures.len(), 1);
        assert_eq!(collected.failures[0].source, ProviderAccountSource::Profile);
        assert!(collected.failures[0].message.contains("响应格式无效"));
    }
}

#[test]
fn profile_admission_distinguishes_missing_fields_from_explicit_empty_reports() {
    for (payload, accepted, diagnostic) in [
        (
            serde_json::json!({"stats":{},"metadata":{}}),
            false,
            "未报告可用统计",
        ),
        (
            serde_json::json!({"stats":{"lifetime_tokens":0},"metadata":{}}),
            true,
            "",
        ),
        (
            serde_json::json!({"stats":{"daily_usage_buckets":[]},"metadata":{}}),
            true,
            "",
        ),
        (
            serde_json::json!({"stats":{},"metadata":{"generated_at":"2026-11-16"}}),
            true,
            "",
        ),
        (
            serde_json::json!({"stats":{"lifetime_tokens":10},"metadata":{"stats_error":"synthetic unavailable"}}),
            false,
            "暂时无法提供账户用量统计",
        ),
    ] {
        let mut collected = Collected::default();
        collect_profile_payload(payload, &mut collected);
        assert_eq!(collected.succeeded, accepted);
        assert_eq!(collected.snapshot.profile.is_some(), accepted);
        assert_eq!(collected.snapshot.profile_observed.is_some(), accepted);
        if accepted {
            assert!(collected.failures.is_empty());
        } else {
            assert!(
                collected
                    .failures
                    .iter()
                    .any(|failure| failure.source == ProviderAccountSource::Profile
                        && failure.message.contains(diagnostic))
            );
        }
    }
}

#[test]
fn reset_payload_merge_preserves_reported_counts_rows_and_observation_owners() {
    let rows = serde_json::json!([
        {"id":"expired","reset_type":"codex_rate_limits","status":"available", "granted_at":"2025-01-01", "expires_at":"2026-01-01T00:00:00Z", "title":"Earlier grant", "description":"Keep original detail"},
        {"id":"used","reset_type":"codex_rate_limits","status":"redeemed"},
        {"id":"new","reset_type":"other","status":"available"}
    ]);
    for (payload, count, row_count, refresh_count, failure_expected) in [
        (serde_json::json!({"credits":null}), 3, None, false, true),
        (
            serde_json::json!({"available_count":2,"credits":rows.clone()}),
            2,
            Some(3),
            true,
            false,
        ),
        (
            serde_json::json!({"available_count":0,"credits":[]}),
            0,
            Some(0),
            true,
            false,
        ),
        (
            serde_json::json!({"credits":rows}),
            3,
            Some(3),
            false,
            false,
        ),
    ] {
        let mut collected = Collected::default();
        collect_usage_payload(
            serde_json::json!({
                "rate_limit_reset_credits":{"available_count":3}
            }),
            CollectionScope::Full,
            &mut collected,
        );
        assert_eq!(
            collected.snapshot.resets.as_ref().unwrap().available_count,
            Some(3)
        );
        assert!(collected.snapshot.reset_count_observed.is_some());
        assert!(collected.snapshot.reset_grants_observed.is_none());
        collected.snapshot.reset_count_observed.as_mut().unwrap().at = "earlier-count".into();
        collect_reset_payload(payload, &mut collected);
        let result = collected.snapshot.resets.unwrap();
        assert_eq!(result.available_count, Some(count));
        assert_eq!(result.grants.as_ref().map(Vec::len), row_count);
        assert_eq!(
            collected.snapshot.reset_count_observed.unwrap().at != "earlier-count",
            refresh_count
        );
        assert_eq!(
            collected.snapshot.reset_grants_observed.is_some(),
            row_count.is_some()
        );
        assert!(collected.succeeded);
        assert_eq!(collected.failures.len(), usize::from(failure_expected));
        if failure_expected {
            assert_eq!(collected.failures[0].source, ProviderAccountSource::Resets);
            assert!(collected.failures[0].message.contains("未报告明细"));
        }
        if row_count == Some(3) {
            let grants = result.grants.unwrap();
            assert_eq!(
                grants
                    .iter()
                    .map(|grant| (
                        grant.id.as_str(),
                        grant.reset_type.as_str(),
                        grant.status.as_str()
                    ))
                    .collect::<Vec<_>>(),
                [
                    ("expired", "codex_rate_limits", "available"),
                    ("used", "codex_rate_limits", "redeemed"),
                    ("new", "other", "available"),
                ]
            );
            assert_eq!(grants[0].granted_at.as_deref(), Some("2025-01-01"));
            assert_eq!(
                grants[0].expires_at.as_deref(),
                Some("2026-01-01T00:00:00Z")
            );
            assert_eq!(grants[0].title.as_deref(), Some("Earlier grant"));
            assert_eq!(
                grants[0].description.as_deref(),
                Some("Keep original detail")
            );
            assert!(grants[1].expires_at.is_none());
        }
    }
}

#[test]
fn successful_usage_does_not_refresh_retained_profile_timestamp() {
    let service = ProviderAccountService {
        changes: Default::default(),
        home: PathBuf::from("/synthetic"),
        same_accounts: same_account::SameAccountObservations::new(PathBuf::from("/synthetic")),
        state: Mutex::new(State::default()),
    };
    let cancel = tokio::sync::watch::channel(false).0;
    let (sender, _) = tokio::sync::watch::channel(false);
    let old_profile_observation = Observation {
        at: "2026-01-01T00:00:00Z".into(),
        instant: Instant::now() - TTL - Duration::from_secs(1),
    };
    service.state.lock().unwrap().entries.insert(
        full_entry_key("scope"),
        Entry {
            snapshot: Some(Snapshot {
                profile: Some(ProviderAccountProfile {
                    lifetime_tokens: Some(10),
                    peak_daily_tokens: None,
                    longest_task_seconds: None,
                    current_streak_days: None,
                    longest_streak_days: None,
                    fast_mode_percent: None,
                    reasoning_effort: None,
                    reasoning_effort_percent: None,
                    skills_explored: None,
                    total_skills_used: None,
                    total_threads: None,
                    daily: None,
                    top_invocations: None,
                    stats_as_of: None,
                    generated_at: None,
                }),
                profile_observed: Some(old_profile_observation),
                ..Snapshot::default()
            }),
            failures: Vec::new(),
            expired: false,
            running: true,
            force_pending: false,
            fetched: None,
            fetched_at: None,
            retry_at: Instant::now(),
            cancel,
        },
    );
    service.state.lock().unwrap().inflight = 1;
    let now = observation_now();
    service.finish(
        &full_entry_key("scope"),
        &sender,
        Ok(Collected {
            snapshot: Snapshot {
                credits: Some(ProviderAccountCredits {
                    has_credits: Some(true),
                    unlimited: Some(false),
                    balance: Some("12.5".into()),
                }),
                credits_observed: Some(now),
                ..Snapshot::default()
            },
            failures: vec![failure(
                ProviderAccountSource::Profile,
                "暂时无法读取账户用量，请稍后刷新",
            )],
            expired: false,
            succeeded: true,
        }),
    );
    let state = service.state.lock().unwrap();
    let status = status_from_entry("g", "p", &state.entries[&full_entry_key("scope")]);
    assert_eq!(status.credits.unwrap().balance.as_deref(), Some("12.5"));
    assert_eq!(status.profile.as_ref().unwrap().lifetime_tokens, Some(10));
    assert_eq!(
        status.profile_observed_at.as_deref(),
        Some("2026-01-01T00:00:00Z")
    );
    assert!(status.stale);
    assert_eq!(status.stale_sources, vec![ProviderAccountSource::Profile]);
}

#[test]
fn canceled_collector_cannot_write_after_binding_retirement() {
    let service = ProviderAccountService {
        changes: Default::default(),
        home: PathBuf::from("/synthetic"),
        same_accounts: same_account::SameAccountObservations::new(PathBuf::from("/synthetic")),
        state: Mutex::new(State::default()),
    };
    let (cancel, _) = tokio::sync::watch::channel(false);
    cancel.send_replace(true);
    let (job, _) = tokio::sync::watch::channel(false);
    let key = full_entry_key("scope");
    service.state.lock().unwrap().entries.insert(
        key.clone(),
        Entry {
            snapshot: None,
            failures: Vec::new(),
            expired: false,
            running: true,
            force_pending: false,
            fetched: None,
            fetched_at: None,
            retry_at: Instant::now(),
            cancel: job,
        },
    );
    service.state.lock().unwrap().inflight = 1;
    service.finish(&key, &cancel, Err("late response".into()));
    let state = service.state.lock().unwrap();
    assert!(state.entries[&key].running);
    assert!(state.entries[&key].failures.is_empty());
    assert_eq!(state.inflight, 0);
}

#[test]
fn capacity_wait_is_pollable_and_retries_when_a_slot_opens() {
    let home = std::env::temp_dir().join(format!(
        "velune-provider-account-test-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let service = Arc::new(ProviderAccountService {
        changes: Default::default(),
        home: home.clone(),
        same_accounts: same_account::SameAccountObservations::new(home.clone()),
        state: Mutex::new(State::default()),
    });
    let key = full_entry_key("scope");
    {
        let mut state = service.state.lock().unwrap();
        state.bindings.insert(
            ("g".into(), "p".into()),
            Binding::ChatGpt(Capture {
                credential_id: "missing-session".into(),
                generation: 1,
                codex_client_version: TEST_CLIENT_VERSION.into(),
                cache_key: "scope".into(),
            }),
        );
        state.inflight = MAX_INFLIGHT;
        for index in 0..MAX_INFLIGHT {
            state.entries.insert(
                full_entry_key(&format!("occupied-{index}")),
                Entry {
                    snapshot: None,
                    failures: Vec::new(),
                    expired: false,
                    running: true,
                    force_pending: false,
                    fetched: None,
                    fetched_at: None,
                    retry_at: Instant::now(),
                    cancel: tokio::sync::watch::channel(false).0,
                },
            );
        }
    }
    let waiting = service.query("g", "p", true).unwrap();
    assert!(waiting.refreshing);
    assert_eq!(waiting.state, ProviderAccountState::Refreshing);
    assert!(!service.state.lock().unwrap().entries[&key].running);
    assert!(service.state.lock().unwrap().entries[&key].force_pending);

    service.state.lock().unwrap().inflight = MAX_INFLIGHT - 1;
    let started = service.query("g", "p", false).unwrap();
    assert!(started.refreshing);
    assert!(service.state.lock().unwrap().entries[&key].running);
    assert!(!service.state.lock().unwrap().entries[&key].force_pending);

    for _ in 0..100 {
        let state = service.state.lock().unwrap();
        let entry = &state.entries[&key];
        if !entry.running && !entry.failures.is_empty() {
            assert_eq!(entry.failures[0].source, ProviderAccountSource::Usage);
            let _ = std::fs::remove_dir_all(&home);
            return;
        }
        drop(state);
        std::thread::sleep(Duration::from_millis(10));
    }
    let state = service.state.lock().unwrap();
    let entry = &state.entries[&key];
    let detail = format!(
        "running={}, expired={}, inflight={}, failures={}, force_pending={}",
        entry.running,
        entry.expired,
        state.inflight,
        entry.failures.len(),
        entry.force_pending,
    );
    drop(state);
    let _ = std::fs::remove_dir_all(&home);
    panic!("the pending refresh did not complete after capacity opened: {detail}");
}

#[test]
fn cache_key_is_opaque_and_scoped_to_credentials_and_client_version() {
    let a = cache_key("session-id", 1, TEST_CLIENT_VERSION);
    assert!(a.starts_with("sha256:"));
    assert!(!a.contains("session-id"));
    assert_ne!(a, cache_key("session-id", 2, TEST_CLIENT_VERSION));
    assert_ne!(a, cache_key("another", 1, TEST_CLIENT_VERSION));
    assert_ne!(a, cache_key("session-id", 1, "0.166.8"));
}

fn account_gateway(enabled: bool) -> GatewayConfig {
    GatewayConfig {
        id: "gateway".into(),
        name: "Synthetic gateway".into(),
        providers: vec![crate::config::ProviderDefinition {
            enabled,
            id: "provider".into(),
            name: "Synthetic provider".into(),
            protocol: crate::config::Protocol::Responses,
            endpoint: "https://example.invalid/v1".into(),
            execution_backend: crate::config::ExecutionBackend::Http,
            request_profile: crate::config::RequestProfile::Native,
            quota_source: crate::config::ProviderQuotaSource::None,
            authentication: crate::provider_authentication::ProviderAuthentication {
                material: AuthenticationMaterial::CodexSubscription {
                    credential_id: "synthetic-credential".into(),
                    configured: true,
                },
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

#[test]
fn disabling_a_provider_cancels_its_account_collection_entry() {
    let service = ProviderAccountService {
        changes: Default::default(),
        home: PathBuf::from("/synthetic"),
        same_accounts: same_account::SameAccountObservations::new(PathBuf::from("/synthetic")),
        state: Mutex::new(State::default()),
    };
    let enabled = account_gateway(true);
    service.configure(std::slice::from_ref(&enabled));
    let key = ("gateway".to_owned(), "provider".to_owned());
    let cache = {
        let state = service.state.lock().unwrap();
        match &state.bindings[&key] {
            Binding::ChatGpt(capture) => capture.cache_key.clone(),
            _ => panic!("the configured subscription must bind account collection"),
        }
    };
    let entry_key = (cache, CollectionScope::Full);
    let cancel = tokio::sync::watch::channel(false).0;
    service.state.lock().unwrap().entries.insert(
        entry_key.clone(),
        Entry {
            snapshot: None,
            failures: Vec::new(),
            expired: false,
            running: true,
            force_pending: false,
            fetched: None,
            fetched_at: None,
            retry_at: Instant::now(),
            cancel: cancel.clone(),
        },
    );

    let mut disabled = enabled;
    disabled.providers[0].enabled = false;
    service.configure(std::slice::from_ref(&disabled));

    let state = service.state.lock().unwrap();
    assert!(!state.bindings.contains_key(&key));
    assert!(
        !state.entries.contains_key(&entry_key),
        "a disabled provider must not keep a background account collection entry",
    );
    assert!(
        *cancel.borrow(),
        "the removed collection receives its cancellation"
    );
}
