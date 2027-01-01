use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ProviderAccountState {
    Unsupported,
    Unauthenticated,
    Refreshing,
    Expired,
    Available,
    PartialFailure,
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ProviderAccountSource {
    Usage,
    Resets,
    Profile,
    AnalyticsUsage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountFailure {
    pub source: ProviderAccountSource,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountCredits {
    pub has_credits: Option<bool>,
    pub unlimited: Option<bool>,
    pub balance: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountResetGrant {
    pub id: String,
    pub reset_type: String,
    pub status: String,
    pub granted_at: Option<String>,
    pub expires_at: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountResets {
    pub available_count: Option<i64>,
    pub grants: Option<Vec<ProviderAccountResetGrant>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountDailyUsage {
    pub date: String,
    pub tokens: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountTopInvocation {
    pub kind: String,
    pub display_name: String,
    pub usage_count: i64,
    pub plugin_id: Option<String>,
    pub plugin_name: Option<String>,
    pub skill_id: Option<String>,
    pub skill_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountProfile {
    pub lifetime_tokens: Option<i64>,
    pub peak_daily_tokens: Option<i64>,
    pub longest_task_seconds: Option<i64>,
    pub current_streak_days: Option<i64>,
    pub longest_streak_days: Option<i64>,
    pub fast_mode_percent: Option<f64>,
    pub reasoning_effort: Option<String>,
    pub reasoning_effort_percent: Option<f64>,
    pub skills_explored: Option<i64>,
    pub total_skills_used: Option<i64>,
    pub total_threads: Option<i64>,
    pub daily: Option<Vec<ProviderAccountDailyUsage>>,
    pub top_invocations: Option<Vec<ProviderAccountTopInvocation>>,
    pub stats_as_of: Option<String>,
    pub generated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountStatus {
    pub gateway_id: String,
    pub provider_id: String,
    pub identity_key: Option<String>,
    pub profile_identity_key: Option<String>,
    pub state: ProviderAccountState,
    pub fetched_at: Option<String>,
    pub credits_observed_at: Option<String>,
    pub reset_count_observed_at: Option<String>,
    pub reset_grants_observed_at: Option<String>,
    pub profile_observed_at: Option<String>,
    #[serde(default)]
    pub model_usage_observed_at: Option<String>,
    pub refreshing: bool,
    pub stale: bool,
    pub stale_sources: Vec<ProviderAccountSource>,
    pub credits: Option<ProviderAccountCredits>,
    pub banked_resets: Option<ProviderAccountResets>,
    pub profile: Option<ProviderAccountProfile>,
    #[serde(default)]
    pub model_usage: Option<Vec<crate::ProviderAnalyticsModelUsage>>,
    pub failures: Vec<ProviderAccountFailure>,
}
