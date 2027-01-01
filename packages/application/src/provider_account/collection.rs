use super::*;
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct UsageResponse {
    credits: Option<UsageCredits>,
    rate_limit_reset_credits: Option<UsageResetCount>,
}
#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct CreditsResponse {
    credits: Option<UsageCredits>,
}
#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct UsageCredits {
    has_credits: Option<bool>,
    unlimited: Option<bool>,
    balance: Option<UsageBalance>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum UsageBalance {
    Text(String),
    Number(serde_json::Number),
}

impl From<UsageBalance> for String {
    fn from(balance: UsageBalance) -> Self {
        match balance {
            UsageBalance::Text(text) => text,
            UsageBalance::Number(number) => number.to_string(),
        }
    }
}
#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct UsageResetCount {
    available_count: Option<i64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct ResetResponse {
    available_count: Option<i64>,
    credits: Option<Vec<ResetGrant>>,
}
#[derive(Debug, Deserialize)]
struct ResetGrant {
    id: String,
    reset_type: String,
    status: String,
    #[serde(default)]
    granted_at: Option<String>,
    #[serde(default)]
    expires_at: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct ProfileResponse {
    stats: ProfileStats,
    metadata: ProfileMetadata,
}
#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct ProfileStats {
    lifetime_tokens: Option<i64>,
    peak_daily_tokens: Option<i64>,
    longest_running_turn_sec: Option<i64>,
    current_streak_days: Option<i64>,
    longest_streak_days: Option<i64>,
    daily_usage_buckets: Option<Vec<DailyBucket>>,
    top_invocations: Option<Vec<TopInvocation>>,
    fast_mode_usage_percentage: Option<f64>,
    most_used_reasoning_effort: Option<String>,
    most_used_reasoning_effort_percentage: Option<f64>,
    unique_skills_used: Option<i64>,
    total_skills_used: Option<i64>,
    total_threads: Option<i64>,
}
#[derive(Debug, Deserialize)]
#[serde(try_from = "RawDailyBucket")]
struct DailyBucket {
    start_date: String,
    tokens: i64,
}
#[derive(Debug, Deserialize)]
struct RawDailyBucket {
    start_date: String,
    tokens: i64,
}
impl TryFrom<RawDailyBucket> for DailyBucket {
    type Error = &'static str;

    fn try_from(bucket: RawDailyBucket) -> Result<Self, Self::Error> {
        if bucket.start_date.trim().is_empty() || bucket.tokens < 0 {
            return Err("invalid daily usage bucket");
        }
        Ok(Self {
            start_date: bucket.start_date,
            tokens: bucket.tokens,
        })
    }
}
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TopInvocation {
    #[serde(rename = "type")]
    kind: Option<String>,
    plugin_id: Option<String>,
    plugin_name: Option<String>,
    skill_id: Option<String>,
    skill_name: Option<String>,
    usage_count: Option<i64>,
}
#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct ProfileMetadata {
    stats_as_of: Option<String>,
    generated_at: Option<String>,
    stats_error: Option<String>,
}

pub(super) fn collect(
    home: PathBuf,
    capture: Capture,
    scope: CollectionScope,
    mut cancel: tokio::sync::watch::Receiver<bool>,
) -> Result<Collected, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "账户报告采集无法启动".to_owned())?;
    runtime.block_on(async move {
        tokio::select! {
            result = tokio::time::timeout(Duration::from_secs(60), collect_async(home, capture, scope)) => {
                match result {
                    Ok(result) => result,
                    Err(_) => Err("账户报告采集超时".to_owned()),
                }
            }
            _ = cancel.changed() => Err("账户报告采集已取消".to_owned()),
        }
    })
}

pub(super) fn collect_usage_payload(
    payload: Value,
    scope: CollectionScope,
    collected: &mut Collected,
) {
    let usage = match scope {
        CollectionScope::Credits => {
            serde_json::from_value::<CreditsResponse>(payload).map(|response| UsageResponse {
                credits: response.credits,
                rate_limit_reset_credits: None,
            })
        }
        _ => serde_json::from_value(payload),
    };
    match usage {
        Ok(usage) => {
            let credits = usage.credits.map(|credits| ProviderAccountCredits {
                has_credits: credits.has_credits,
                unlimited: credits.unlimited,
                balance: credits.balance.map(String::from),
            });
            let count = usage
                .rate_limit_reset_credits
                .and_then(|summary| summary.available_count);
            collected.snapshot.credits = credits;
            if count.is_some() {
                collected.snapshot.resets = Some(ProviderAccountResets {
                    available_count: count,
                    grants: None,
                });
                collected.snapshot.reset_count_observed = Some(observation_now());
            }
            if collected.snapshot.credits.is_some()
                || count.is_some()
                || scope == CollectionScope::Credits
            {
                if collected.snapshot.credits.is_some() {
                    collected.snapshot.credits_observed = Some(observation_now());
                }
                collected.succeeded = true;
            } else {
                collected.failures.push(failure(
                    ProviderAccountSource::Usage,
                    "额度响应未报告 credits 余额或重置权益次数",
                ));
            }
        }
        Err(_) => collected.failures.push(failure(
            ProviderAccountSource::Usage,
            "额度响应格式无效，请稍后刷新",
        )),
    }
}

pub(super) fn collect_reset_payload(payload: Value, collected: &mut Collected) {
    match serde_json::from_value::<ResetResponse>(payload) {
        Ok(resets) => {
            let grants = resets.credits.map(|credits| {
                credits
                    .into_iter()
                    .map(|grant| ProviderAccountResetGrant {
                        id: grant.id,
                        reset_type: grant.reset_type,
                        status: grant.status,
                        granted_at: grant.granted_at,
                        expires_at: grant.expires_at,
                        title: grant.title,
                        description: grant.description,
                    })
                    .collect()
            });
            let old_count = collected
                .snapshot
                .resets
                .as_ref()
                .and_then(|resets| resets.available_count);
            collected.snapshot.resets = Some(ProviderAccountResets {
                available_count: resets.available_count.or(old_count),
                grants: grants.clone(),
            });
            if resets.available_count.is_some() {
                collected.snapshot.reset_count_observed = Some(observation_now());
            }
            if grants.is_some() {
                collected.snapshot.reset_grants_observed = Some(observation_now());
            }
            collected.succeeded |= resets.available_count.is_some() || grants.is_some();
            if grants.is_none() {
                collected.failures.push(failure(
                    ProviderAccountSource::Resets,
                    "重置权益响应未报告明细",
                ));
            }
        }
        Err(_) => collected.failures.push(failure(
            ProviderAccountSource::Resets,
            "重置权益响应格式无效，请稍后刷新",
        )),
    }
}

pub(super) fn collect_profile_payload(payload: Value, collected: &mut Collected) {
    match serde_json::from_value::<ProfileResponse>(payload) {
        Ok(profile) => {
            let has_stats_error = profile
                .metadata
                .stats_error
                .as_ref()
                .is_some_and(|message| !message.is_empty());
            if has_stats_error {
                collected.failures.push(failure(
                    ProviderAccountSource::Profile,
                    "提供商暂时无法提供账户用量统计",
                ));
            }
            let has_profile_data = profile.stats.lifetime_tokens.is_some()
                || profile.stats.peak_daily_tokens.is_some()
                || profile.stats.longest_running_turn_sec.is_some()
                || profile.stats.current_streak_days.is_some()
                || profile.stats.longest_streak_days.is_some()
                || profile.stats.daily_usage_buckets.is_some()
                || profile.stats.top_invocations.is_some()
                || profile.stats.fast_mode_usage_percentage.is_some()
                || profile.stats.most_used_reasoning_effort.is_some()
                || profile
                    .stats
                    .most_used_reasoning_effort_percentage
                    .is_some()
                || profile.stats.unique_skills_used.is_some()
                || profile.stats.total_skills_used.is_some()
                || profile.stats.total_threads.is_some()
                || profile.metadata.stats_as_of.is_some()
                || profile.metadata.generated_at.is_some();
            let daily = profile.stats.daily_usage_buckets.map(|buckets| {
                buckets
                    .into_iter()
                    .map(|bucket| ProviderAccountDailyUsage {
                        date: bucket.start_date,
                        tokens: bucket.tokens,
                    })
                    .collect()
            });
            let top_invocations = profile.stats.top_invocations.map(|items| {
                items
                    .into_iter()
                    .map(|item| {
                        let kind = item.kind.unwrap_or_else(|| "unknown".into());
                        let display_name = item
                            .skill_name
                            .as_ref()
                            .or(item.plugin_name.as_ref())
                            .cloned()
                            .unwrap_or_else(|| "Unknown".into());
                        ProviderAccountTopInvocation {
                            kind,
                            display_name,
                            usage_count: item.usage_count.unwrap_or(0),
                            plugin_id: item.plugin_id,
                            plugin_name: item.plugin_name,
                            skill_id: item.skill_id,
                            skill_name: item.skill_name,
                        }
                    })
                    .collect()
            });
            if has_profile_data && !has_stats_error {
                collected.snapshot.profile = Some(ProviderAccountProfile {
                    lifetime_tokens: profile.stats.lifetime_tokens,
                    peak_daily_tokens: profile.stats.peak_daily_tokens,
                    longest_task_seconds: profile.stats.longest_running_turn_sec,
                    current_streak_days: profile.stats.current_streak_days,
                    longest_streak_days: profile.stats.longest_streak_days,
                    fast_mode_percent: profile.stats.fast_mode_usage_percentage,
                    reasoning_effort: profile.stats.most_used_reasoning_effort,
                    reasoning_effort_percent: profile.stats.most_used_reasoning_effort_percentage,
                    skills_explored: profile.stats.unique_skills_used,
                    total_skills_used: profile.stats.total_skills_used,
                    total_threads: profile.stats.total_threads,
                    daily,
                    top_invocations,
                    stats_as_of: profile.metadata.stats_as_of,
                    generated_at: profile.metadata.generated_at,
                });
                collected.snapshot.profile_observed = Some(observation_now());
                collected.succeeded = true;
            } else {
                collected.failures.push(failure(
                    ProviderAccountSource::Profile,
                    "账户响应未报告可用统计",
                ));
            }
        }
        Err(_) => collected.failures.push(failure(
            ProviderAccountSource::Profile,
            "账户用量响应格式无效，请稍后刷新",
        )),
    }
}

async fn collect_async(
    home: PathBuf,
    capture: Capture,
    scope: CollectionScope,
) -> Result<Collected, String> {
    use crate::subscription_auth::{AccountDataEndpoint as Endpoint, account_identity};
    let mut collected = Collected::default();
    let primary_source = scope.primary_source();
    let identity = match account_identity(&home, &capture.credential_id, capture.generation) {
        Ok(identity) => identity,
        Err(CredentialResolutionError::AuthenticationExpired) => {
            collected.expired = true;
            collected
                .failures
                .push(failure(primary_source, "ChatGPT 订阅授权已过期"));
            return Ok(collected);
        }
        Err(CredentialResolutionError::StaleBinding) => {
            collected.failures.push(failure(
                primary_source,
                "提供商认证已改变，请重新登录后刷新",
            ));
            return Ok(collected);
        }
        Err(_) => {
            collected
                .failures
                .push(failure(primary_source, "订阅登录信息不可用，请重新登录"));
            return Ok(collected);
        }
    };
    collected.snapshot.identity_key = Some(identity.account_scope_key);
    collected.snapshot.profile_identity_key = Some(identity.profile_subject_key);
    if scope == CollectionScope::Analysis {
        model_usage::collect(&home, &capture, identity.analytics_kind, &mut collected).await;
        return Ok(collected);
    }

    let usage = fetch_json(
        &home,
        &capture,
        Endpoint::Usage,
        ProviderAccountSource::Usage,
        &mut collected,
    )
    .await;
    if let Some(payload) = usage {
        collect_usage_payload(payload, scope, &mut collected);
    }

    if scope == CollectionScope::Credits {
        return Ok(collected);
    }

    let resets = fetch_json(
        &home,
        &capture,
        Endpoint::Resets,
        ProviderAccountSource::Resets,
        &mut collected,
    )
    .await;
    if let Some(payload) = resets {
        collect_reset_payload(payload, &mut collected);
    }

    let profile = fetch_json(
        &home,
        &capture,
        Endpoint::Profile,
        ProviderAccountSource::Profile,
        &mut collected,
    )
    .await;
    if let Some(payload) = profile {
        collect_profile_payload(payload, &mut collected);
    }
    Ok(collected)
}

pub(super) async fn fetch_json(
    home: &Path,
    capture: &Capture,
    endpoint: crate::subscription_auth::AccountDataEndpoint,
    source: ProviderAccountSource,
    collected: &mut Collected,
) -> Option<Value> {
    match crate::subscription_auth::read_provider_account_data(
        home.to_path_buf(),
        capture.credential_id.clone(),
        capture.generation,
        endpoint,
        &capture.codex_client_version,
    )
    .await
    {
        Ok(value) => Some(value),
        Err(CredentialResolutionError::AuthenticationExpired) => {
            collected.expired = true;
            collected
                .failures
                .push(failure(source, "ChatGPT 订阅授权已过期"));
            None
        }
        Err(CredentialResolutionError::StaleBinding) => {
            collected
                .failures
                .push(failure(source, "提供商认证已改变，请重新登录后刷新"));
            None
        }
        Err(_) => {
            collected
                .failures
                .push(failure(source, source_unavailable(source)));
            None
        }
    }
}

fn source_unavailable(source: ProviderAccountSource) -> &'static str {
    match source {
        ProviderAccountSource::Usage => "暂时无法读取额度数据，请稍后刷新",
        ProviderAccountSource::Resets => "暂时无法读取重置权益明细，请稍后刷新",
        ProviderAccountSource::Profile => "暂时无法读取账户用量，请稍后刷新",
        ProviderAccountSource::AnalyticsUsage => "暂时无法读取订阅模型用量，请稍后刷新",
    }
}

pub(super) fn failure(source: ProviderAccountSource, message: &str) -> ProviderAccountFailure {
    ProviderAccountFailure {
        source,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credits_payload_keeps_numeric_zero_and_ignores_reset_fields() {
        let response = serde_json::from_value::<CreditsResponse>(serde_json::json!({
            "credits": {"balance": 0},
            "rate_limit_reset_credits": "unrecognized schema",
        }))
        .unwrap();
        let balance = response.credits.unwrap().balance.map(String::from);
        assert_eq!(balance.as_deref(), Some("0"));
    }
}
