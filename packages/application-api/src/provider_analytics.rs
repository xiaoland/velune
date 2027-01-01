use crate::{BilledCost, ProviderAccountCredits, ProviderAccountProfile, ProviderAccountResets};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ProviderAnalyticsSourceKind {
    ChatgptSubscription,
    OpenAiOrganization,
    AnthropicOrganization,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ProviderAnalyticsSourceState {
    Unsupported,
    Unconfigured,
    Unauthenticated,
    Refreshing,
    Expired,
    Available,
    PartialFailure,
    Failed,
}

#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum,
)]
#[serde(rename_all = "camelCase")]
pub enum ProviderAnalyticsScope {
    SubscriptionAccount,
    Organization,
    Project,
    Workspace,
    ApiKey,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ProviderAnalyticsArea {
    AccountUsage,
    BankedResets,
    Profile,
    ModelUsage,
    OrganizationUsage,
    Costs,
    SpendLimit,
    RateLimits,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAnalyticsFailure {
    pub area: ProviderAnalyticsArea,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAnalyticsUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub requests: u64,
    pub cached_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAnalyticsModelUsage {
    pub model: String,
    pub date: Option<String>,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub input_tokens: Option<u64>,
    pub uncached_input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub requests: Option<u64>,
    pub turns: Option<u64>,
    pub credits: Option<f64>,
    pub relative_usage: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAnalyticsSource {
    pub id: String,
    pub gateway_ids: Vec<String>,
    pub provider_ids: Vec<String>,
    pub provider_names: Vec<String>,
    pub kind: ProviderAnalyticsSourceKind,
    pub identity_key: Option<String>,
    pub profile_identity_key: Option<String>,
    pub organization_id: Option<String>,
    pub label: String,
    pub state: ProviderAnalyticsSourceState,
    pub scope: ProviderAnalyticsScope,
    pub scope_id: Option<String>,
    pub range_start_at_ms: Option<i64>,
    pub range_end_at_ms: Option<i64>,
    pub observed_at_ms: Option<i64>,
    pub data_refreshed_at_ms: Option<i64>,
    pub credits_observed_at_ms: Option<i64>,
    pub reset_count_observed_at_ms: Option<i64>,
    pub reset_grants_observed_at_ms: Option<i64>,
    pub profile_observed_at_ms: Option<i64>,
    #[serde(default)]
    pub model_usage_observed_at_ms: Option<i64>,
    pub stale: bool,
    pub refreshing: bool,
    pub stale_areas: Vec<ProviderAnalyticsArea>,
    pub usage: Option<ProviderAnalyticsUsage>,
    #[serde(default)]
    pub model_usage: Option<Vec<ProviderAnalyticsModelUsage>>,
    pub costs: Option<Vec<BilledCost>>,
    pub profile: Option<ProviderAccountProfile>,
    pub credits: Option<ProviderAccountCredits>,
    pub banked_resets: Option<ProviderAccountResets>,
    pub failures: Vec<ProviderAnalyticsFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAnalyticsOrganizationTotal {
    pub services: Vec<crate::BillingService>,
    pub organization_ids: Vec<String>,
    pub provider_ids: Vec<String>,
    pub scope: ProviderAnalyticsScope,
    pub scope_ids: Vec<String>,
    pub range_start_at_ms: i64,
    pub range_end_at_ms: Option<i64>,
    pub range_end_min_at_ms: i64,
    pub range_end_max_at_ms: i64,
    pub range_is_heterogeneous: bool,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub usage_source_count: u32,
    pub source_count: u32,
    pub costs: Vec<BilledCost>,
    pub cost_source_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAnalyticsDailyTotal {
    pub date: String,
    pub tokens: u64,
    pub source_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAnalyticsChatgptProfileTotal {
    pub profile_count: u32,
    pub profile_reported_count: u32,
    pub lifetime_tokens: Option<u64>,
    pub lifetime_source_count: u32,
    pub daily_reported_profile_count: u32,
    pub daily: Vec<ProviderAnalyticsDailyTotal>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAnalyticsReport {
    pub observed_at_ms: i64,
    pub sources: Vec<ProviderAnalyticsSource>,
    pub chatgpt_profile_totals: ProviderAnalyticsChatgptProfileTotal,
    pub organization_totals: Vec<ProviderAnalyticsOrganizationTotal>,
    #[serde(default)]
    pub comparison_source_ids: Option<Vec<String>>,
}
