use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsQuery {
    pub from_ms: i64,
    pub to_ms: i64,
    pub bucket_boundaries_ms: Vec<i64>,
    pub provider_id: Option<String>,
    pub model_record_key: Option<String>,
    pub request_limit: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum AnalyticsOutcome {
    Completed,
    Incomplete,
    Failed,
    Cancelled,
    Rejected,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsTotals {
    pub request_count: u64,
    pub completed_count: u64,
    pub failed_count: u64,
    pub incomplete_count: u64,
    pub rejected_count: u64,
    pub cancelled_count: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub usage_reported_count: u64,
    pub usage_complete_count: u64,
    pub eligible_speed_count: u64,
    pub output_tokens_per_second: Option<f64>,
    pub total_tokens: Option<u64>,
    pub total_reported_count: u64,
    pub input_reported_count: u64,
    pub output_reported_count: u64,
    pub reasoning_reported_count: u64,
    pub cache_reported_count: u64,
    #[serde(default)]
    #[uniffi(default = None)]
    pub first_output_p50_ms: Option<u64>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub first_output_p95_ms: Option<u64>,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub first_output_reported_count: u64,
    #[serde(default)]
    #[uniffi(default = None)]
    pub elapsed_p50_ms: Option<u64>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub elapsed_p95_ms: Option<u64>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub generation_tokens_per_second: Option<f64>,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub eligible_generation_speed_count: u64,
    #[serde(default)]
    #[uniffi(default = None)]
    pub cache_read_tokens: Option<u64>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub cache_hit_ratio: Option<f64>,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub cache_hit_eligible_count: u64,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub logical_request_count: u64,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub failover_attempt_count: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsBucket {
    pub from_ms: i64,
    pub to_ms: i64,
    pub totals: AnalyticsTotals,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsBreakdown {
    pub key: String,
    pub name: String,
    pub provider_id: Option<String>,
    pub model_record_key: Option<String>,
    pub totals: AnalyticsTotals,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsRequest {
    pub request_id: String,
    pub provider_id: String,
    pub provider_name: String,
    pub model_record_key: String,
    pub provider_model_id: String,
    pub protocol: Protocol,
    pub started_at_ms: i64,
    pub terminal_at_ms: i64,
    pub elapsed_ms: u64,
    pub first_output_ms: Option<u64>,
    pub terminal_elapsed_ms: Option<u64>,
    pub output_tokens_per_second: Option<f64>,
    pub status: Option<u16>,
    pub outcome: AnalyticsOutcome,
    pub input_tokens: Option<u64>,
    pub uncached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub usage_reported: bool,
    pub usage_complete: bool,
    #[serde(default)]
    #[uniffi(default = "")]
    pub root_request_id: String,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub attempt_index: u32,
    #[serde(default)]
    #[uniffi(default = None)]
    pub generation_tokens_per_second: Option<f64>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub runtime_name: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub runtime_kind: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub turn_id: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub execution_location: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub correlation_gap: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsReport {
    pub overview: AnalyticsTotals,
    pub trend: Vec<AnalyticsBucket>,
    pub providers: Vec<AnalyticsBreakdown>,
    pub models: Vec<AnalyticsBreakdown>,
    pub requests: Vec<AnalyticsRequest>,
    pub coverage: String,
    pub storage_warning: Option<String>,
    pub dropped_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum AnalyticsModelSource {
    Managed,
    Native,
    Unknown,
}

#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    uniffi::Enum,
)]
#[serde(rename_all = "camelCase")]
pub enum AnalyticsContextZone {
    Smart,
    Caution,
    High,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum AnalyticsContextSource {
    Harness,
    GatewayLastRequest,
    #[default]
    Unknown,
}
