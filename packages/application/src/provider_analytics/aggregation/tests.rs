use super::*;
use crate::ProviderAccountDailyUsage;

const START: i64 = 1_800_000_000_000;
const END: i64 = 1_800_086_400_000;

fn source(
    id: &str,
    kind: ProviderAnalyticsSourceKind,
    identity: Option<&str>,
) -> ProviderAnalyticsSource {
    ProviderAnalyticsSource {
        id: id.into(),
        gateway_ids: vec!["gateway-a".into()],
        provider_ids: vec![id.into()],
        provider_names: vec![id.into()],
        kind,
        identity_key: identity.map(str::to_owned),
        profile_identity_key: None,
        organization_id: None,
        label: id.into(),
        state: ProviderAnalyticsSourceState::Available,
        scope: ProviderAnalyticsScope::SubscriptionAccount,
        scope_id: None,
        range_start_at_ms: None,
        range_end_at_ms: None,
        observed_at_ms: Some(START),
        data_refreshed_at_ms: None,
        credits_observed_at_ms: None,
        reset_count_observed_at_ms: None,
        reset_grants_observed_at_ms: None,
        profile_observed_at_ms: None,
        model_usage_observed_at_ms: None,
        stale: false,
        refreshing: false,
        stale_areas: Vec::new(),
        usage: None,
        model_usage: None,
        costs: None,
        profile: None,
        credits: None,
        banked_resets: None,
        failures: Vec::new(),
    }
}

#[test]
fn comparison_uses_one_observation_for_overlapping_organization_scopes() {
    let make_source = |id: &str, scope, scope_id, observed| {
        let mut source = organization(
            id,
            id,
            "same-org",
            (scope, scope_id),
            START..END,
            Some((100, 30)),
            None,
        );
        source.observed_at_ms = Some(observed);
        source
    };
    let report = aggregate_report(
        vec![
            make_source("org-old", ProviderAnalyticsScope::Organization, None, START),
            make_source("org-new", ProviderAnalyticsScope::Organization, None, END),
            make_source(
                "key",
                ProviderAnalyticsScope::ApiKey,
                Some("sample-key"),
                END,
            ),
        ],
        END,
    )
    .unwrap();
    assert_eq!(report.comparison_source_ids.unwrap(), ["org-new"]);
    assert_eq!(report.sources.len(), 3);
    assert_eq!(report.organization_totals[0].input_tokens, Some(100));
}

fn profile(
    lifetime: Option<i64>,
    daily: Option<Vec<(&str, i64)>>,
) -> crate::ProviderAccountProfile {
    crate::ProviderAccountProfile {
        lifetime_tokens: lifetime,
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
        daily: daily.map(|rows| {
            rows.into_iter()
                .map(|(date, tokens)| ProviderAccountDailyUsage {
                    date: date.into(),
                    tokens,
                })
                .collect()
        }),
        top_invocations: None,
        stats_as_of: None,
        generated_at: None,
    }
}

fn organization(
    id: &str,
    identity: &str,
    organization_id: &str,
    (scope, scope_id): (ProviderAnalyticsScope, Option<&str>),
    range: std::ops::Range<i64>,
    usage: Option<(u64, u64)>,
    costs: Option<Vec<(&str, f64)>>,
) -> ProviderAnalyticsSource {
    let mut row = source(
        id,
        ProviderAnalyticsSourceKind::OpenAiOrganization,
        Some(identity),
    );
    row.organization_id = Some(organization_id.into());
    row.scope = scope;
    row.scope_id = scope_id.map(str::to_owned);
    row.range_start_at_ms = Some(range.start);
    row.range_end_at_ms = Some(range.end);
    row.usage = usage.map(|(input, output)| ProviderAnalyticsUsage {
        input_tokens: input,
        output_tokens: output,
        requests: 1,
        cached_input_tokens: None,
        cache_creation_input_tokens: None,
    });
    row.costs = costs.map(|items| {
        items
            .into_iter()
            .map(|(currency, amount)| crate::BilledCost {
                amount,
                currency: currency.into(),
            })
            .collect()
    });
    row
}

#[test]
fn chatgpt_profiles_deduplicate_by_profile_identity_and_keep_unknown_coverage() {
    let mut first = source(
        "codex-personal",
        ProviderAnalyticsSourceKind::ChatgptSubscription,
        Some("account-a"),
    );
    first.profile_identity_key = Some("subject-a".into());
    first.profile = Some(profile(Some(0), Some(vec![("2026-11-15", 0)])));

    let mut duplicate_workspace = source(
        "codex-workspace",
        ProviderAnalyticsSourceKind::ChatgptSubscription,
        Some("account-b"),
    );
    duplicate_workspace.profile_identity_key = Some("subject-a".into());
    duplicate_workspace.observed_at_ms = Some(END);
    duplicate_workspace.profile = Some(profile(Some(4), Some(vec![("2026-11-15", 4)])));

    let mut profile_missing = source(
        "codex-workspace-refreshing",
        ProviderAnalyticsSourceKind::ChatgptSubscription,
        Some("account-cached-separately"),
    );
    profile_missing.profile_identity_key = Some("subject-a".into());
    profile_missing.observed_at_ms = Some(END + 1);
    profile_missing.refreshing = true;

    let mut other = source(
        "codex-other",
        ProviderAnalyticsSourceKind::ChatgptSubscription,
        Some("account-c"),
    );
    other.profile_identity_key = Some("subject-c".into());
    other.profile = Some(profile(Some(8), None));

    let report = aggregate_report(
        vec![first, duplicate_workspace, profile_missing, other],
        END,
    )
    .unwrap();
    let total = report.chatgpt_profile_totals;
    assert_eq!(total.profile_count, 2);
    assert_eq!(total.profile_reported_count, 2);
    assert_eq!(total.lifetime_tokens, Some(12));
    assert_eq!(total.lifetime_source_count, 2);
    assert_eq!(total.daily_reported_profile_count, 1);
    assert_eq!(total.daily.len(), 1);
    assert_eq!(total.daily[0].date, "2026-11-15");
    assert_eq!(total.daily[0].tokens, 4);
    assert_eq!(total.daily[0].source_count, 1);
}

#[test]
fn organization_scope_wins_and_same_org_different_keys_do_not_double_count() {
    let root_one = organization(
        "key-one",
        "same-org-scope",
        "org-a",
        (ProviderAnalyticsScope::Organization, None),
        START..END,
        Some((100, 20)),
        Some(vec![("usd", 2.5)]),
    );
    let root_duplicate = organization(
        "key-two",
        "same-org-scope",
        "org-a",
        (ProviderAnalyticsScope::Organization, None),
        START..END,
        Some((100, 20)),
        Some(vec![("USD", 2.5)]),
    );
    let project = organization(
        "project",
        "project-a",
        "org-a",
        (ProviderAnalyticsScope::Project, Some("proj-a")),
        START..END,
        Some((50, 10)),
        Some(vec![("USD", 1.25)]),
    );
    let report = aggregate_report(vec![root_one, root_duplicate, project], END).unwrap();
    assert_eq!(report.sources.len(), 3);
    assert_eq!(report.organization_totals.len(), 1);
    let total = &report.organization_totals[0];
    assert_eq!(total.scope, ProviderAnalyticsScope::Organization);
    assert!(total.scope_ids.is_empty());
    assert_eq!(total.organization_ids, vec!["org-a"]);
    assert_eq!(total.source_count, 1);
    assert_eq!(total.usage_source_count, 1);
    assert_eq!(total.input_tokens, Some(100));
    assert_eq!(total.output_tokens, Some(20));
    assert_eq!(total.cost_source_count, 1);
    assert_eq!(total.costs[0].currency, "USD");
    assert_eq!(total.costs[0].amount, 2.5);
}

#[test]
fn fallback_child_totals_choose_one_scope_dimension_and_preserve_missing_values() {
    let project_a = organization(
        "project-a-key-1",
        "project-a",
        "org-a",
        (ProviderAnalyticsScope::Project, Some("proj-a")),
        START..END,
        Some((10, 2)),
        None,
    );
    let project_a_duplicate = organization(
        "project-a-key-2",
        "project-a",
        "org-a",
        (ProviderAnalyticsScope::Project, Some("proj-a")),
        START..END,
        Some((10, 2)),
        None,
    );
    let project_b = organization(
        "project-b",
        "project-b",
        "org-a",
        (ProviderAnalyticsScope::Project, Some("proj-b")),
        START..END,
        Some((0, 0)),
        None,
    );
    let api_key = organization(
        "api-key",
        "api-key-a",
        "org-a",
        (ProviderAnalyticsScope::ApiKey, Some("key-a")),
        START..END,
        Some((99, 99)),
        None,
    );
    let report = aggregate_report(
        vec![project_a, project_a_duplicate, project_b, api_key],
        END,
    )
    .unwrap();
    assert_eq!(report.organization_totals.len(), 1);
    let total = &report.organization_totals[0];
    assert_eq!(total.scope, ProviderAnalyticsScope::Project);
    assert_eq!(total.scope_ids, vec!["proj-a", "proj-b"]);
    assert_eq!(total.source_count, 2);
    assert_eq!(total.input_tokens, Some(10));
    assert_eq!(total.output_tokens, Some(2));
    assert_eq!(total.cost_source_count, 0);
    assert!(total.costs.is_empty());
}

#[test]
fn organization_aggregates_preserve_heterogeneous_ends_and_partial_coverage() {
    let mut no_usage = organization(
        "org-a-costs",
        "org-a",
        "org-a",
        (ProviderAnalyticsScope::Organization, None),
        START..END,
        None,
        Some(vec![("USD", 1.0), ("EUR", 2.0)]),
    );
    no_usage.failures.push(ProviderAnalyticsFailure {
        area: ProviderAnalyticsArea::OrganizationUsage,
        message: "synthetic usage unavailable".into(),
    });
    let exact_window = organization(
        "org-b-usage",
        "org-b",
        "org-b",
        (ProviderAnalyticsScope::Organization, None),
        START..END,
        Some((0, 0)),
        None,
    );
    let adjacent_window = organization(
        "org-c-usage",
        "org-c",
        "org-c",
        (ProviderAnalyticsScope::Organization, None),
        START..END - 3_600_000,
        Some((7, 1)),
        Some(vec![("USD", 4.0)]),
    );
    let report = aggregate_report(vec![no_usage, exact_window, adjacent_window], END).unwrap();
    assert_eq!(report.organization_totals.len(), 1);
    let total = &report.organization_totals[0];
    assert_eq!(total.source_count, 3);
    assert_eq!(total.usage_source_count, 2);
    assert_eq!(total.input_tokens, Some(7));
    assert_eq!(total.output_tokens, Some(1));
    assert_eq!(total.cost_source_count, 2);
    assert_eq!(total.costs.len(), 2);
    assert_eq!(total.range_end_at_ms, None);
    assert_eq!(total.range_end_min_at_ms, END - 3_600_000);
    assert_eq!(total.range_end_max_at_ms, END);
    assert!(total.range_is_heterogeneous);
}

#[test]
fn same_scope_complementary_partial_reports_keep_each_known_metric_once() {
    let usage_only = organization(
        "provider-key-usage",
        "same-logical-scope",
        "org-a",
        (ProviderAnalyticsScope::Organization, None),
        START..END,
        Some((10, 3)),
        None,
    );
    let costs_only = organization(
        "provider-key-costs",
        "same-logical-scope",
        "org-a",
        (ProviderAnalyticsScope::Organization, None),
        START..END - 3_600_000,
        None,
        Some(vec![("USD", 1.75)]),
    );
    let report = aggregate_report(vec![usage_only, costs_only], END).unwrap();
    assert_eq!(report.organization_totals.len(), 1);
    let total = &report.organization_totals[0];
    assert_eq!(total.source_count, 1);
    assert_eq!(total.usage_source_count, 1);
    assert_eq!(total.cost_source_count, 1);
    assert_eq!(total.input_tokens, Some(10));
    assert_eq!(total.output_tokens, Some(3));
    assert_eq!(total.costs.len(), 1);
    assert_eq!(total.costs[0].amount, 1.75);
    assert_eq!(
        total.provider_ids,
        vec!["provider-key-costs", "provider-key-usage"]
    );
    assert_eq!(total.range_end_at_ms, None);
    assert_eq!(total.range_end_min_at_ms, END - 3_600_000);
    assert_eq!(total.range_end_max_at_ms, END);
    assert!(total.range_is_heterogeneous);
}
