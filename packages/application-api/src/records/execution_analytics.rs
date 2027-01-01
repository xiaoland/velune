use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionAnalyticsOutcome {
    Completed,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionAnalyticsKind {
    UserTurn,
    ContextMaintenance,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionAnalyticsQuery {
    pub from_ms: i64,
    pub to_ms: i64,
    pub runtime_id: Option<String>,
    pub model_source: Option<AnalyticsModelSource>,
    pub model_label: Option<String>,
    pub effort: Option<String>,
    pub execution_location: Option<String>,
    pub outcome: Option<ExecutionAnalyticsOutcome>,
    pub turn_limit: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionAnalyticsTotals {
    pub turn_count: u64,
    pub completed_count: u64,
    pub failed_count: u64,
    pub cancelled_count: u64,
    pub unknown_count: u64,
    pub completion_rate: Option<f64>,
    pub wall_p50_ms: Option<u64>,
    pub wall_p95_ms: Option<u64>,
    pub total_wall_ms: u64,
    pub total_gateway_model_ms: Option<u64>,
    pub gateway_model_covered_count: u64,
    pub total_human_wait_ms: u64,
    pub total_observed_tool_ms: Option<u64>,
    pub observed_tool_covered_count: u64,
    pub total_unattributed_ms: u64,
    pub tool_call_count: u64,
    pub tool_failed_count: u64,
    pub compaction_count: u64,
    pub runtime_failure_count: u64,
    pub runtime_retry_count: u64,
    pub sub_agent_count: u64,
    pub background_task_count: u64,
    pub gateway_request_count: u64,
    pub gateway_failover_count: u64,
    pub gateway_input_tokens: Option<u64>,
    pub gateway_output_tokens: Option<u64>,
    pub gateway_cache_read_tokens: Option<u64>,
    pub gateway_usage_covered_count: u64,
    pub harness_input_tokens: Option<u64>,
    pub harness_output_tokens: Option<u64>,
    pub harness_cache_read_tokens: Option<u64>,
    pub harness_usage_covered_count: u64,
    pub harness_cost_micro_usd: Option<u64>,
    pub harness_cost_covered_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionComparisonGroup {
    pub key: String,
    pub name: String,
    pub subtitle: Option<String>,
    pub runtime_id: Option<String>,
    pub model_source: Option<AnalyticsModelSource>,
    pub model_label: Option<String>,
    pub effort: Option<String>,
    pub execution_location: Option<String>,
    pub totals: ExecutionAnalyticsTotals,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionTurnSummary {
    pub turn_id: String,
    pub activity_id: String,
    pub execution_id: String,
    pub conversation_id: String,
    pub runtime_id: String,
    pub runtime_name: String,
    pub runtime_kind: String,
    pub execution_location: String,
    pub execution_kind: ExecutionAnalyticsKind,
    pub model_source: AnalyticsModelSource,
    pub model_record_key: Option<String>,
    pub model_label: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub wall_duration_ms: u64,
    pub gateway_model_active_ms: Option<u64>,
    pub human_wait_ms: u64,
    pub observed_tool_active_ms: Option<u64>,
    pub unattributed_ms: u64,
    pub outcome: ExecutionAnalyticsOutcome,
    pub tool_call_count: u32,
    pub tool_failed_count: u32,
    pub compaction_count: u32,
    pub runtime_failure_count: u32,
    pub runtime_retry_count: u32,
    pub sub_agent_count: u32,
    pub background_task_count: u32,
    pub gateway_request_count: u32,
    pub gateway_failover_count: u32,
    pub gateway_input_tokens: Option<u64>,
    pub gateway_output_tokens: Option<u64>,
    pub gateway_cache_read_tokens: Option<u64>,
    pub harness_input_tokens: Option<u64>,
    pub harness_output_tokens: Option<u64>,
    pub harness_cache_read_tokens: Option<u64>,
    pub harness_cache_write_tokens: Option<u64>,
    pub harness_reasoning_tokens: Option<u64>,
    pub harness_context_tokens: Option<u64>,
    pub harness_context_window: Option<u64>,
    pub harness_session_cost_micro_usd: Option<u64>,
    pub gateway_correlation_gap: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub context_tokens: Option<u64>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub context_window: Option<u64>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub context_utilization_ratio: Option<f64>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub context_zone: Option<AnalyticsContextZone>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub context_source: Option<AnalyticsContextSource>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionTurnActivity {
    pub seq: u32,
    pub kind: String,
    pub label: String,
    pub status: String,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub duration_ms: Option<u64>,
    pub reference_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionTurnDetail {
    pub turn: ExecutionTurnSummary,
    pub activities: Vec<ExecutionTurnActivity>,
    pub requests: Vec<AnalyticsRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionAnalyticsReport {
    pub overview: ExecutionAnalyticsTotals,
    pub by_runtime: Vec<ExecutionComparisonGroup>,
    pub by_model: Vec<ExecutionComparisonGroup>,
    pub by_effort: Vec<ExecutionComparisonGroup>,
    pub by_location: Vec<ExecutionComparisonGroup>,
    pub turns: Vec<ExecutionTurnSummary>,
    pub storage_warning: Option<String>,
    pub dropped_count: u64,
    #[serde(default)]
    #[uniffi(default = [])]
    pub by_context_zone: Vec<ExecutionContextZoneGroup>,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub cache_cold_reload_count: u64,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub cache_cold_reload_uncached_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionContextZoneGroup {
    pub context_zone: AnalyticsContextZone,
    pub totals: ExecutionAnalyticsTotals,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SessionAnalyticsQuery {
    pub from_ms: i64,
    pub to_ms: i64,
    pub session_limit: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SessionTurnPoint {
    pub turn_id: String,
    pub runtime_id: String,
    pub runtime_name: String,
    pub model_label: Option<String>,
    pub execution_kind: ExecutionAnalyticsKind,
    pub outcome: ExecutionAnalyticsOutcome,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub wall_duration_ms: u64,
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub context_utilization_ratio: Option<f64>,
    pub context_zone: AnalyticsContextZone,
    pub context_source: AnalyticsContextSource,
    pub compaction_count: u32,
    pub context_drop_tokens: Option<u64>,
    pub idle_gap_ms: Option<u64>,
    pub cache_input_tokens: Option<u64>,
    pub cache_hit_ratio: Option<f64>,
    pub cache_cold_reload: bool,
    pub cache_cold_reload_uncached_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SessionAnalyticsSummary {
    pub conversation_id: String,
    pub display_label: String,
    pub runtime_names: Vec<String>,
    pub is_multi_runtime: bool,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub totals: ExecutionAnalyticsTotals,
    pub by_context_zone: Vec<ExecutionContextZoneGroup>,
    pub briefing_tax_confirmed: bool,
    pub briefing_tax_ratio: Option<f64>,
    pub cache_cold_reload_count: u64,
    pub cache_cold_reload_uncached_tokens: u64,
    pub turns: Vec<SessionTurnPoint>,
    pub turns_truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SessionAnalyticsReport {
    pub from_ms: i64,
    pub to_ms: i64,
    pub sessions: Vec<SessionAnalyticsSummary>,
    pub sessions_truncated: bool,
    pub unlinked_turn_count: u64,
    pub storage_warning: Option<String>,
    pub dropped_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SessionComparisonReport {
    pub from_ms: i64,
    pub to_ms: i64,
    pub left: SessionAnalyticsSummary,
    pub right: SessionAnalyticsSummary,
    pub storage_warning: Option<String>,
    pub dropped_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionDiagnosticExport {
    pub schema_version: String,
    pub json: String,
    pub truncated: bool,
}
