use super::*;

pub(super) fn report_service(provider: &ProviderSummary) -> Option<BillingService> {
    if provider.execution_backend != ExecutionBackend::Http
        || provider.request_profile != RequestProfile::Native
        || provider.authentication_source != crate::ProviderAuthenticationSource::ApiKey
    {
        return None;
    }
    velune_application_api::billing_service(&provider.endpoint)
}

pub(super) fn account_source(
    gateway_id: String,
    provider_id: String,
    provider_name: String,
    status: ProviderAccountStatus,
) -> ProviderAnalyticsSource {
    let identity_key = status.identity_key.clone();
    let id = identity_key
        .as_ref()
        .map(|key| format!("chatgpt:{key}"))
        .unwrap_or_else(|| format!("chatgpt:provider:{gateway_id}:{provider_id}"));
    ProviderAnalyticsSource {
        id,
        gateway_ids: vec![gateway_id],
        provider_ids: vec![provider_id],
        provider_names: vec![provider_name.clone()],
        kind: ProviderAnalyticsSourceKind::ChatgptSubscription,
        identity_key,
        profile_identity_key: status.profile_identity_key,
        organization_id: None,
        label: format!("ChatGPT 订阅账户：{provider_name}"),
        state: account_state(status.state),
        scope: ProviderAnalyticsScope::SubscriptionAccount,
        scope_id: None,
        range_start_at_ms: None,
        range_end_at_ms: None,
        observed_at_ms: status.fetched_at.as_deref().and_then(parse_rfc3339_ms),
        data_refreshed_at_ms: None,
        credits_observed_at_ms: status
            .credits_observed_at
            .as_deref()
            .and_then(parse_rfc3339_ms),
        reset_count_observed_at_ms: status
            .reset_count_observed_at
            .as_deref()
            .and_then(parse_rfc3339_ms),
        reset_grants_observed_at_ms: status
            .reset_grants_observed_at
            .as_deref()
            .and_then(parse_rfc3339_ms),
        profile_observed_at_ms: status
            .profile_observed_at
            .as_deref()
            .and_then(parse_rfc3339_ms),
        model_usage_observed_at_ms: status
            .model_usage_observed_at
            .as_deref()
            .and_then(parse_rfc3339_ms),
        stale: status.stale,
        refreshing: status.refreshing,
        stale_areas: status
            .stale_sources
            .into_iter()
            .map(|source| match source {
                ProviderAccountSource::Usage => ProviderAnalyticsArea::AccountUsage,
                ProviderAccountSource::Resets => ProviderAnalyticsArea::BankedResets,
                ProviderAccountSource::Profile => ProviderAnalyticsArea::Profile,
                ProviderAccountSource::AnalyticsUsage => ProviderAnalyticsArea::ModelUsage,
            })
            .collect(),
        usage: None,
        model_usage: status.model_usage,
        costs: None,
        profile: status.profile,
        credits: status.credits,
        banked_resets: status.banked_resets,
        failures: status.failures.into_iter().map(account_failure).collect(),
    }
}

fn account_state(state: ProviderAccountState) -> ProviderAnalyticsSourceState {
    match state {
        ProviderAccountState::Unsupported => ProviderAnalyticsSourceState::Unsupported,
        ProviderAccountState::Unauthenticated => ProviderAnalyticsSourceState::Unauthenticated,
        ProviderAccountState::Refreshing => ProviderAnalyticsSourceState::Refreshing,
        ProviderAccountState::Expired => ProviderAnalyticsSourceState::Expired,
        ProviderAccountState::Available => ProviderAnalyticsSourceState::Available,
        ProviderAccountState::PartialFailure => ProviderAnalyticsSourceState::PartialFailure,
        ProviderAccountState::Failed => ProviderAnalyticsSourceState::Failed,
    }
}

fn account_failure(failure: ProviderAccountFailure) -> ProviderAnalyticsFailure {
    let area = match failure.source {
        ProviderAccountSource::Usage => ProviderAnalyticsArea::AccountUsage,
        ProviderAccountSource::Resets => ProviderAnalyticsArea::BankedResets,
        ProviderAccountSource::Profile => ProviderAnalyticsArea::Profile,
        ProviderAccountSource::AnalyticsUsage => ProviderAnalyticsArea::ModelUsage,
    };
    ProviderAnalyticsFailure {
        area,
        message: failure.message,
    }
}

pub(super) fn billing_source(
    gateway_id: String,
    provider: ProviderSummary,
    service: BillingService,
    status: ProviderBillingStatus,
) -> ProviderAnalyticsSource {
    let configuration = status.configuration.clone();
    let (organization_id, scope, scope_id) = match configuration.as_ref() {
        Some(configuration) => {
            let (scope, id) = match &configuration.scope {
                BillingScope::Organization => (ProviderAnalyticsScope::Organization, None),
                BillingScope::Project { id } => (ProviderAnalyticsScope::Project, Some(id.clone())),
                BillingScope::Workspace { id } => {
                    (ProviderAnalyticsScope::Workspace, Some(id.clone()))
                }
                BillingScope::ApiKey { id } => (ProviderAnalyticsScope::ApiKey, Some(id.clone())),
            };
            (Some(configuration.organization_id.clone()), scope, id)
        }
        None => (None, ProviderAnalyticsScope::Organization, None),
    };
    let kind = match service {
        BillingService::OpenAi => ProviderAnalyticsSourceKind::OpenAiOrganization,
        BillingService::Anthropic => ProviderAnalyticsSourceKind::AnthropicOrganization,
    };
    let identity_key = configuration.as_ref().map(|configuration| {
        digest(&format!(
            "provider-report-v1\0{:?}\0{}\0{:?}\0{}",
            configuration.service,
            configuration.organization_id,
            configuration.scope,
            match &configuration.scope {
                BillingScope::Organization => "".to_owned(),
                BillingScope::Project { id }
                | BillingScope::Workspace { id }
                | BillingScope::ApiKey { id } => id.clone(),
            }
        ))
    });
    let report = status.report;
    let mut failures = Vec::new();
    if let Some(report) = &report {
        failures.extend(
            report
                .problems
                .iter()
                .map(|problem| ProviderAnalyticsFailure {
                    area: billing_problem_area(problem),
                    message: problem.clone(),
                }),
        );
    }
    if let Some(problem) = status.problem {
        failures.push(ProviderAnalyticsFailure {
            area: ProviderAnalyticsArea::OrganizationUsage,
            message: problem,
        });
    }
    ProviderAnalyticsSource {
        id: format!(
            "billing:provider:{gateway_id}:{}:{}",
            provider.id,
            service_tag(service)
        ),
        gateway_ids: vec![gateway_id],
        provider_ids: vec![provider.id],
        provider_names: vec![provider.name.clone()],
        kind,
        identity_key,
        profile_identity_key: None,
        organization_id,
        label: configuration.as_ref().map_or_else(
            || format!("{} 组织报表（未配置）", service_name(service)),
            |configuration| {
                format!(
                    "{} 组织 {}",
                    service_name(service),
                    configuration.organization_id
                )
            },
        ),
        state: billing_state(
            configuration.is_some(),
            status.authentication.binding_confirmed,
            status.refreshing,
            status.stale,
            report.as_ref(),
            !failures.is_empty(),
        ),
        scope,
        scope_id,
        range_start_at_ms: report.as_ref().map(|value| value.starting_at_ms),
        range_end_at_ms: report.as_ref().map(|value| value.ending_at_ms),
        observed_at_ms: report.as_ref().map(|value| value.observed_at_ms),
        data_refreshed_at_ms: report.as_ref().and_then(|value| value.data_refreshed_at_ms),
        credits_observed_at_ms: None,
        reset_count_observed_at_ms: None,
        reset_grants_observed_at_ms: None,
        profile_observed_at_ms: None,
        model_usage_observed_at_ms: report
            .as_ref()
            .filter(|r| r.model_usage.is_some())
            .map(|r| r.observed_at_ms),
        stale: status.stale,
        refreshing: status.refreshing,
        stale_areas: if status.stale {
            report.as_ref().map_or_else(Vec::new, |report| {
                let mut areas = Vec::new();
                if report.usage.is_some() {
                    areas.push(ProviderAnalyticsArea::OrganizationUsage);
                }
                if report.model_usage.is_some() {
                    areas.push(ProviderAnalyticsArea::ModelUsage);
                }
                if report.costs.is_some() {
                    areas.push(ProviderAnalyticsArea::Costs);
                }
                areas
            })
        } else {
            Vec::new()
        },
        usage: report.as_ref().and_then(|report| {
            report.usage.as_ref().map(|usage| ProviderAnalyticsUsage {
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                requests: usage.requests,
                cached_input_tokens: usage.cached_input_tokens,
                cache_creation_input_tokens: usage.cache_creation_input_tokens,
            })
        }),
        model_usage: report
            .as_ref()
            .and_then(|report| report.model_usage.clone()),
        costs: report.and_then(|value| value.costs),
        profile: None,
        credits: None,
        banked_resets: None,
        failures,
    }
}

fn billing_state(
    configured: bool,
    binding_confirmed: bool,
    refreshing: bool,
    stale: bool,
    report: Option<&velune_application_api::BillingReport>,
    has_failures: bool,
) -> ProviderAnalyticsSourceState {
    if !configured {
        return ProviderAnalyticsSourceState::Unconfigured;
    }
    if !binding_confirmed {
        return ProviderAnalyticsSourceState::Unauthenticated;
    }
    if refreshing {
        return ProviderAnalyticsSourceState::Refreshing;
    }
    if stale && report.is_some() {
        return ProviderAnalyticsSourceState::Expired;
    }
    if has_failures {
        return ProviderAnalyticsSourceState::PartialFailure;
    }
    if report.is_some() {
        ProviderAnalyticsSourceState::Available
    } else {
        ProviderAnalyticsSourceState::Failed
    }
}

fn billing_problem_area(problem: &str) -> ProviderAnalyticsArea {
    if problem.starts_with("费用：") {
        ProviderAnalyticsArea::Costs
    } else if problem.starts_with("支出限额：") {
        ProviderAnalyticsArea::SpendLimit
    } else if problem.starts_with("配置速率上限：") {
        ProviderAnalyticsArea::RateLimits
    } else {
        ProviderAnalyticsArea::OrganizationUsage
    }
}

fn service_name(service: BillingService) -> &'static str {
    match service {
        BillingService::OpenAi => "OpenAI",
        BillingService::Anthropic => "Anthropic",
    }
}
fn service_tag(service: BillingService) -> &'static str {
    match service {
        BillingService::OpenAi => "openai",
        BillingService::Anthropic => "anthropic",
    }
}
fn digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}
fn parse_rfc3339_ms(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|date| date.timestamp_millis())
}
