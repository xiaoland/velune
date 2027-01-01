use super::*;

pub(super) fn empty_status(
    gateway_id: &str,
    provider_id: &str,
    state: ProviderAccountState,
    message: Option<&str>,
) -> ProviderAccountStatus {
    ProviderAccountStatus {
        gateway_id: gateway_id.into(),
        provider_id: provider_id.into(),
        identity_key: None,
        profile_identity_key: None,
        state,
        fetched_at: None,
        credits_observed_at: None,
        reset_count_observed_at: None,
        reset_grants_observed_at: None,
        profile_observed_at: None,
        model_usage_observed_at: None,
        refreshing: false,
        stale: false,
        stale_sources: Vec::new(),
        credits: None,
        banked_resets: None,
        profile: None,
        model_usage: None,
        failures: message
            .map(|message| {
                vec![ProviderAccountFailure {
                    source: ProviderAccountSource::Usage,
                    message: message.into(),
                }]
            })
            .unwrap_or_default(),
    }
}

pub(super) fn status_from_entry(
    gateway_id: &str,
    provider_id: &str,
    entry: &Entry,
) -> ProviderAccountStatus {
    let snapshot = entry.snapshot.clone().unwrap_or_default();
    let state = account_state(
        entry.running,
        entry.expired,
        !entry.failures.is_empty(),
        snapshot.credits.is_some()
            || snapshot.resets.is_some()
            || snapshot.profile.is_some()
            || snapshot.model_usage.observed_at().is_some(),
    );
    let mut stale_sources = Vec::new();
    if snapshot
        .credits_observed
        .as_ref()
        .is_some_and(|observed| observed.instant.elapsed() >= TTL)
    {
        stale_sources.push(ProviderAccountSource::Usage);
    }
    if snapshot
        .reset_count_observed
        .as_ref()
        .is_some_and(|observed| observed.instant.elapsed() >= TTL)
    {
        stale_sources.push(ProviderAccountSource::Usage);
    }
    if snapshot
        .reset_grants_observed
        .as_ref()
        .is_some_and(|observed| observed.instant.elapsed() >= TTL)
    {
        stale_sources.push(ProviderAccountSource::Resets);
    }
    if snapshot
        .profile_observed
        .as_ref()
        .is_some_and(|observed| observed.instant.elapsed() >= TTL)
    {
        stale_sources.push(ProviderAccountSource::Profile);
    }
    if snapshot.model_usage.observed_at().is_some()
        && (snapshot.model_usage.is_stale()
            || entry
                .failures
                .iter()
                .any(|failure| failure.source == ProviderAccountSource::AnalyticsUsage))
    {
        stale_sources.push(ProviderAccountSource::AnalyticsUsage);
    }
    stale_sources.sort_by_key(|source| match source {
        ProviderAccountSource::Usage => 0,
        ProviderAccountSource::Resets => 1,
        ProviderAccountSource::Profile => 2,
        ProviderAccountSource::AnalyticsUsage => 3,
    });
    stale_sources.dedup();
    ProviderAccountStatus {
        gateway_id: gateway_id.into(),
        provider_id: provider_id.into(),
        identity_key: snapshot.identity_key,
        profile_identity_key: snapshot.profile_identity_key,
        state,
        fetched_at: entry.fetched_at.clone(),
        credits_observed_at: snapshot
            .credits_observed
            .as_ref()
            .map(|observed| observed.at.clone()),
        reset_count_observed_at: snapshot
            .reset_count_observed
            .as_ref()
            .map(|observed| observed.at.clone()),
        reset_grants_observed_at: snapshot
            .reset_grants_observed
            .as_ref()
            .map(|observed| observed.at.clone()),
        profile_observed_at: snapshot
            .profile_observed
            .as_ref()
            .map(|observed| observed.at.clone()),
        model_usage_observed_at: snapshot
            .model_usage
            .observed_at()
            .map(|observed| observed.at.clone()),
        refreshing: entry.running,
        stale: !stale_sources.is_empty(),
        stale_sources,
        credits: snapshot.credits,
        banked_resets: snapshot.resets,
        profile: snapshot.profile,
        model_usage: snapshot.model_usage.into_rows(),
        failures: entry.failures.clone(),
    }
}

pub(super) fn merge_analytics_status(
    full: &mut ProviderAccountStatus,
    analysis: ProviderAccountStatus,
) {
    let expired = full.state == ProviderAccountState::Expired
        || analysis.state == ProviderAccountState::Expired;
    full.identity_key = full.identity_key.take().or(analysis.identity_key);
    full.profile_identity_key = full
        .profile_identity_key
        .take()
        .or(analysis.profile_identity_key);
    if analysis.fetched_at > full.fetched_at {
        full.fetched_at = analysis.fetched_at;
    }
    full.model_usage = analysis.model_usage;
    full.model_usage_observed_at = analysis.model_usage_observed_at;
    full.refreshing |= analysis.refreshing;
    full.stale |= analysis.stale;
    full.stale_sources.extend(analysis.stale_sources);
    full.failures.extend(analysis.failures);
    let has_data = full.credits.is_some()
        || full.banked_resets.is_some()
        || full.profile.is_some()
        || full.model_usage.is_some();
    full.state = account_state(
        full.refreshing,
        expired,
        !full.failures.is_empty(),
        has_data,
    );
}

fn account_state(
    refreshing: bool,
    expired: bool,
    failed: bool,
    has_data: bool,
) -> ProviderAccountState {
    match (refreshing, expired, failed, has_data) {
        (true, _, _, _) => ProviderAccountState::Refreshing,
        (_, true, _, _) => ProviderAccountState::Expired,
        (_, _, true, true) => ProviderAccountState::PartialFailure,
        (_, _, true, false) => ProviderAccountState::Failed,
        (_, _, false, true) => ProviderAccountState::Available,
        _ => ProviderAccountState::Refreshing,
    }
}
