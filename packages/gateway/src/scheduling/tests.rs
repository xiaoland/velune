use super::*;

fn test_candidate(limits: &[QuotaLimit]) -> Candidate<'_> {
    Candidate {
        provider: "provider",
        model: "model",
        model_id: "native",
        epoch: 0,
        limits,
        path: &[],
        budget: None,
    }
}

fn window(used_percent: f64) -> QuotaWindow {
    QuotaWindow {
        id: "daily".into(),
        model_ids: None,
        used_percent,
        reset_at_ms: Some(2000),
        window_ms: None,
        observed_at_ms: 0,
        expires_at_ms: 2000,
    }
}

fn half_open(state: &SchedulingState) -> SchedulePermit {
    let initial = state
        .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
        .unwrap();
    initial.cool(Duration::ZERO);
    drop(initial);
    state
        .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
        .unwrap()
}

#[test]
fn permit_rechecks_health_after_ranking() {
    let state = SchedulingState::default();
    let candidates = [test_candidate(&[])];
    let rank = || state.rank("gateway", None, &candidates, &UnknownQuotaSource);
    assert_eq!(rank().unwrap(), [0]);

    let probe = half_open(&state);
    let ranked = rank().unwrap_err();
    let acquired = state
        .acquire("gateway", &candidates[0], &UnknownQuotaSource)
        .err()
        .unwrap();
    assert_eq!(ranked.reason, AdmissionReason::ProviderUnavailable);
    assert_eq!(ranked.reason, acquired.reason);
    assert_eq!(ranked.retry_after, acquired.retry_after);

    drop(probe);
    assert_eq!(rank().unwrap(), [0]);
    state.invalidate_credentials("gateway", "provider");
    assert_eq!(
        rank().unwrap_err().reason,
        AdmissionReason::BindingInvalidated
    );
    assert_eq!(
        state
            .acquire("gateway", &candidates[0], &UnknownQuotaSource)
            .err()
            .unwrap()
            .reason,
        AdmissionReason::BindingInvalidated,
    );
}

#[test]
fn probe_response_restores_admission_and_late_failure_still_cools() {
    let state = SchedulingState::default();
    let probe = half_open(&state);
    assert!(
        state
            .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
            .is_err()
    );
    probe.responded(200);
    let concurrent = state
        .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
        .unwrap();
    assert!(!concurrent.probe);
    probe.cool(Duration::from_secs(5));
    probe.responded(200);
    assert!(
        state
            .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
            .is_err()
    );
}

#[test]
fn cancelled_or_rejected_probe_releases_only_its_lease() {
    let state = SchedulingState::default();
    let probe = half_open(&state);
    probe.responded(429);
    assert!(
        state
            .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
            .is_err()
    );
    drop(probe);
    let replacement = state
        .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
        .unwrap();
    assert!(replacement.probe);
    assert!(
        state
            .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
            .is_err()
    );
    drop(replacement);
    assert!(
        state
            .acquire("gateway", &test_candidate(&[]), &UnknownQuotaSource)
            .is_ok()
    );
}

#[test]
fn old_response_or_drop_cannot_release_new_authentication_probe() {
    let state = SchedulingState::default();
    let old = half_open(&state);
    state.invalidate_credentials("gateway", "provider");
    let candidate = Candidate {
        epoch: 1,
        ..test_candidate(&[])
    };
    let current = state
        .acquire("gateway", &candidate, &UnknownQuotaSource)
        .unwrap();
    old.responded(200);
    drop(old);
    assert!(
        state
            .acquire("gateway", &candidate, &UnknownQuotaSource)
            .is_err()
    );
    current.responded(200);
    assert!(
        state
            .acquire("gateway", &candidate, &UnknownQuotaSource)
            .is_ok()
    );
    state.invalidate_provider("gateway", "provider");
    let candidate = Candidate {
        epoch: 2,
        ..test_candidate(&[])
    };
    let next = state
        .acquire("gateway", &candidate, &UnknownQuotaSource)
        .unwrap();
    next.cool(Duration::from_secs(5));
    current.responded(200);
    current.bind_session(
        "route",
        "model",
        &SessionIdentity {
            namespace: "test".into(),
            id: "session".into(),
        },
    );
    assert!(state.0.lock().unwrap().sessions.is_empty());
    assert!(
        state
            .acquire("gateway", &candidate, &UnknownQuotaSource)
            .is_err()
    );
}

#[test]
fn quota_rejections_keep_their_reason_and_retry_time() {
    let limits = [QuotaLimit {
        window_id: "daily".into(),
        max_used_percent: 80,
        daily_percent: None,
        keep_pace: false,
    }];
    let candidate = test_candidate(&limits);
    for snapshot in [
        QuotaSnapshot::Known {
            available: Some(false),
            windows: vec![],
        },
        QuotaSnapshot::Known {
            available: Some(true),
            windows: vec![],
        },
    ] {
        let blocked = quota_margin(&candidate, snapshot, 1000).unwrap_err();
        assert_eq!(blocked.reason, AdmissionReason::QuotaWindowMissing);
        assert_eq!(blocked.retry_after, None);
    }
    for snapshot in [
        QuotaSnapshot::Known {
            available: Some(false),
            windows: vec![window(80.0)],
        },
        QuotaSnapshot::Known {
            available: Some(true),
            windows: vec![window(80.0)],
        },
    ] {
        let blocked = quota_margin(&candidate, snapshot, 1000).unwrap_err();
        assert_eq!(blocked.reason, AdmissionReason::QuotaExhausted);
        assert_eq!(blocked.retry_after, Some(Duration::from_secs(1)));
    }
    let mut expired = window(10.0);
    expired.expires_at_ms = 1000;
    assert_eq!(
        quota_margin(
            &candidate,
            QuotaSnapshot::Known {
                available: Some(true),
                windows: vec![expired]
            },
            1000
        )
        .unwrap_err()
        .reason,
        AdmissionReason::QuotaPending
    );
    assert_eq!(
        quota_margin(&test_candidate(&[]), QuotaSnapshot::Unknown, 1000).unwrap(),
        None
    );
    for available in [Some(false), Some(true), None] {
        assert_eq!(
            quota_margin(
                &test_candidate(&[]),
                QuotaSnapshot::Known {
                    available,
                    windows: vec![window(100.0)]
                },
                1000
            )
            .unwrap(),
            Some(0.0)
        );
        assert!(
            quota_margin(
                &candidate,
                QuotaSnapshot::Known {
                    available,
                    windows: vec![window(10.0)]
                },
                1000
            )
            .is_ok()
        );
    }
}

#[test]
fn pending_quota_is_included_in_the_next_retry() {
    let state = SchedulingState::default();
    let limits = [QuotaLimit {
        window_id: "daily".into(),
        max_used_percent: 80,
        daily_percent: None,
        keep_pace: false,
    }];
    let limited = test_candidate(&limits);
    let rank_error = state
        .rank("gateway", None, &[limited], &UnknownQuotaSource)
        .unwrap_err();
    assert_eq!(rank_error.reason, AdmissionReason::QuotaPending);
    assert_eq!(
        state.next_retry("gateway", &[test_candidate(&limits)], &UnknownQuotaSource),
        Some(Duration::from_secs(1))
    );
}

#[test]
fn load_preference_rotates_idle_accounts_and_skips_active_ones() {
    let state = SchedulingState::default();
    let path = [Arc::new(crate::ModelRoute {
        record_key: "pool".into(),
        name: "pool".into(),
        members: vec!["a".into(), "b".into()],
        weights: Default::default(),
        sticky: None,
        strategy: RoutingStrategy::Smart,
        preference: Some(crate::RoutePreference::Load),
        standby: vec![],
        quota_limits: Default::default(),
        enabled: true,
    })];
    let candidates = ["a", "b"].map(|id| Candidate {
        provider: id,
        model: id,
        path: &path,
        ..test_candidate(&[])
    });
    let first = || {
        state
            .rank("g", None, &candidates, &UnknownQuotaSource)
            .unwrap()[0]
    };
    assert_eq!(first(), 0);
    assert_eq!(first(), 1);
    let a = state
        .acquire("g", &candidates[0], &UnknownQuotaSource)
        .unwrap();
    assert_eq!(first(), 1);
    assert_eq!(first(), 1);
    drop(a);
    assert_eq!(first(), 0);
}

#[test]
fn daily_limit_serializes_only_the_last_percentage_point_across_sessions() {
    struct Remaining;
    impl QuotaSource for Remaining {
        fn snapshot(&self, _: &str) -> QuotaSnapshot {
            let now = crate::analytics::now_ms();
            QuotaSnapshot::Known {
                available: Some(true),
                windows: vec![QuotaWindow {
                    // The scheduler reads its clock before asking for the quota.
                    observed_at_ms: now - 1_000,
                    expires_at_ms: now + 60_000,
                    reset_at_ms: None,
                    ..window(30.)
                }],
            }
        }
        fn daily(&self, _: &str, _: &QuotaWindow, now: i64) -> Option<(f64, i64)> {
            Some((13., now + 60_000))
        }
    }
    let limits = [QuotaLimit {
        max_used_percent: 100,
        window_id: "daily".into(),
        daily_percent: Some(14),
        keep_pace: false,
    }];
    let state = SchedulingState::default();
    let first = state
        .acquire("g", &test_candidate(&limits), &Remaining)
        .unwrap();
    assert!(first.refresh_after);
    let blocked = state
        .acquire("g", &test_candidate(&limits), &Remaining)
        .err()
        .unwrap();
    assert_eq!(blocked.reason, AdmissionReason::Busy);
    drop(first);
    assert!(
        state
            .acquire("g", &test_candidate(&limits), &Remaining)
            .is_ok()
    );
}

#[test]
fn expiring_preview_and_dispatch_use_the_same_earliest_fresh_reset() {
    struct Source(i64);
    impl QuotaSource for Source {
        fn snapshot(&self, provider: &str) -> QuotaSnapshot {
            let period = |delay, used| QuotaWindow {
                observed_at_ms: self.0 - 1000,
                expires_at_ms: self.0 + 60_000,
                reset_at_ms: Some(self.0 + delay),
                ..window(used)
            };
            let windows = match provider {
                "chat" => vec![period(500_000, 37.)],
                "devin" => vec![
                    QuotaWindow {
                        id: "weekly".into(),
                        ..period(100_000, 100.)
                    },
                    period(30_000, 60.),
                ],
                _ => return QuotaSnapshot::Unknown,
            };
            QuotaSnapshot::Known {
                windows,
                available: None,
            }
        }
    }
    let source = Source(crate::analytics::now_ms());
    let state = SchedulingState::default();
    let ids = ["api", "chat", "devin"];
    let path = [Arc::new(crate::ModelRoute {
        record_key: "pool".into(),
        name: "pool".into(),
        members: ids.map(String::from).into(),
        weights: Default::default(),
        sticky: None,
        strategy: RoutingStrategy::Smart,
        preference: Some(crate::RoutePreference::Expiring),
        standby: vec![],
        quota_limits: Default::default(),
        enabled: true,
    })];
    let candidates = ids.map(|id| Candidate {
        provider: id,
        model: id,
        path: &path,
        ..test_candidate(&[])
    });
    let preview = state.plan("g", None, &candidates, &source, false);
    assert_eq!(preview.order, [2, 1, 0]);
    assert_eq!(preview.decisions[2].reset_at_ms, Some(source.0 + 30_000));
    assert_eq!(preview.decisions[2].depleted_windows, ["weekly"]);
    assert_eq!(preview.decisions[0].reset_at_ms, None);
    assert_eq!(
        state.rank("g", None, &candidates, &source).unwrap(),
        preview.order
    );
}
