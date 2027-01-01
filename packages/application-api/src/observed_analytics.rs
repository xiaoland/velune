use crate::{AnalyticsRequest, ExecutionTurnActivity, ExecutionTurnSummary, SessionTurnPoint};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedScope {
    pub from_ms: i64,
    pub to_ms: i64,
    pub day_boundaries_ms: Vec<i64>,
    pub project_id: Option<String>,
    pub runtime_id: Option<String>,
    pub provider_id: Option<String>,
    pub model_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ObservedSource {
    Gateway,
    Harness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum UsageGrouping {
    Model,
    Project,
    Agent,
    Provider,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum EvidenceKind {
    Session,
    Turn,
    Request,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum EvidenceSort {
    Recent,
    InputTokens,
    TotalTokens,
    PeakContext,
    Latency,
    FirstOutput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RequestIssue {
    Failure,
    RateLimited,
    Timeout,
    Slow,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceFilter {
    pub source: Option<ObservedSource>,
    pub conversation_id: Option<String>,
    pub turn_id: Option<String>,
    pub request_id: Option<String>,
    pub provider_model_id: Option<String>,
    pub issue: Option<RequestIssue>,
    pub minimum_latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceQuery {
    pub scope: ObservedScope,
    pub kind: EvidenceKind,
    pub filter: EvidenceFilter,
    pub sort: EvidenceSort,
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct UsageTotals {
    pub observations: u64,
    pub metered: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub priced: u64,
    pub costs: Vec<ObservedCost>,
    pub current_project_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedCost {
    pub amount_micros: u64,
    pub currency: String,
    pub rate_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucket {
    pub from_ms: i64,
    pub to_ms: i64,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct UsageRank {
    pub key: String,
    pub label: String,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedUsage {
    pub totals: UsageTotals,
    pub days: Vec<UsageBucket>,
    pub ranking: Vec<UsageRank>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QualityRank {
    pub provider_id: String,
    pub provider_name: String,
    pub model_key: String,
    pub model_id: String,
    pub totals: crate::AnalyticsTotals,
    pub rate_limited: u64,
    pub timeouts: u64,
    pub slow: u64,
    pub generation_p50: Option<f64>,
    pub generation_p95: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedContext {
    pub turns: u64,
    pub occupancy_observed: u64,
    pub high_pressure: u64,
    pub compactions: u64,
    pub cold_reload_candidates: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HarnessComparison {
    pub profiles: Vec<HarnessProfile>,
    pub unassigned_requests: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HarnessProfile {
    pub harness_id: String,
    pub name: String,
    pub kind: String,
    pub models: Vec<String>,
    pub sessions: u64,
    pub gateway: crate::AnalyticsTotals,
    pub request_input: HarnessDistribution,
    pub latest_request_id: Option<String>,
    pub payload: PayloadBreakdown,
    pub payload_samples: u64,
    pub prompts: Option<HarnessPrompts>,
    pub turns: u64,
    pub completed_turns: u64,
    pub turn_context: HarnessDistribution,
    pub turn_cache_ratio: Option<f64>,
    pub turn_cache_samples: u64,
    pub window_min: Option<u64>,
    pub window_max: Option<u64>,
    pub tool_calls: u64,
    pub compactions: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HarnessDistribution {
    pub samples: u64,
    pub typical: Option<u64>,
    pub peak: Option<u64>,
    pub peak_id: Option<String>,
    pub start_samples: u64,
    pub start_p50: Option<u64>,
    pub change_samples: u64,
    pub change_p50: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedSessionRank {
    pub conversation_id: String,
    pub label: String,
    pub turns: u64,
    pub input_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub peak_ratio: Option<f64>,
    pub peak_turn_id: Option<String>,
    pub latest_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedSessionPoint {
    pub value: SessionTurnPoint,
    pub segment_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedSession {
    pub rank: ObservedSessionRank,
    pub points: Vec<ObservedSessionPoint>,
    pub first_observed_in_range: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedTurn {
    pub value: ExecutionTurnSummary,
    pub input_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedToolCall {
    pub event: ExecutionTurnActivity,
    pub output_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct PayloadBreakdown {
    pub system_tool_bytes: u64,
    pub current_input_bytes: u64,
    pub history_bytes: u64,
    pub tool_result_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedRequest {
    pub value: AnalyticsRequest,
    pub cost: Option<ObservedCost>,
    pub payload: Option<PayloadBreakdown>,
    pub timed_out: Option<bool>,
    pub cache_read_ratio: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedTurnDetail {
    pub value: ExecutionTurnSummary,
    pub activities: Vec<ObservedToolCall>,
    pub requests: Vec<ObservedRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedRequestDetail {
    pub prompt: Option<PromptBreakdown>,
    pub request: ObservedRequest,
    pub retry_chain: Vec<ObservedRequest>,
    pub linked_turn_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EvidencePage {
    pub sessions: Vec<ObservedSessionRank>,
    pub turns: Vec<ObservedTurn>,
    pub requests: Vec<ObservedRequest>,
    pub total: u64,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedDiagnostic {
    pub json: String,
    pub matched: u64,
    pub included: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ObservedAnalyticsQuery {
    Usage {
        scope: ObservedScope,
        source: ObservedSource,
        grouping: UsageGrouping,
    },
    Quality {
        scope: ObservedScope,
        provider_model_id: Option<String>,
    },
    Context {
        scope: ObservedScope,
    },
    Evidence {
        query: EvidenceQuery,
    },
    Session {
        scope: ObservedScope,
        filter: EvidenceFilter,
        conversation_id: String,
    },
    Turn {
        turn_id: String,
    },
    Request {
        request_id: String,
    },
    Export {
        query: EvidenceQuery,
    },
    Harnesses {
        scope: ObservedScope,
    },
}

#[derive(Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ObservedAnalyticsResult {
    Usage(ObservedUsage),
    Quality(Vec<QualityRank>),
    Context(ObservedContext),
    Evidence(EvidencePage),
    Session(Option<ObservedSession>),
    Turn(Option<ObservedTurnDetail>),
    Request(Option<ObservedRequestDetail>),
    Export(ObservedDiagnostic),
    Harnesses(HarnessComparison),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct PromptItem {
    pub kind: String,
    pub count: u64,
    pub tokens: u64,
    pub largest: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct PromptPart {
    pub kind: String,
    pub tokens: u64,
    pub items: Vec<PromptItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct PromptBreakdown {
    pub tokens: u64,
    pub counted: bool,
    pub window: u64,
    pub assumed_window: bool,
    pub parts: Vec<PromptPart>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct PromptPoint {
    pub request_id: String,
    pub time_ms: i64,
    pub model: String,
    pub tokens: u64,
    pub counted: bool,
    pub window: u64,
    pub assumed_window: bool,
    pub cache_read: Option<u64>,
    pub compact: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct PromptSession {
    pub conversation_id: String,
    pub requests: u64,
    pub peak: u64,
    pub window: u64,
    pub compacts: u64,
    pub points: Vec<PromptPoint>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HarnessScore {
    pub total: u32,
    pub cache: u32,
    pub lean: u32,
    pub pace: u32,
    pub reliable: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HarnessPrompts {
    pub calls: u64,
    pub errors: u64,
    pub requests: u64,
    pub sessions: u64,
    pub typical: u64,
    pub p90: u64,
    pub baseline: Option<u64>,
    pub mcp: Option<u64>,
    pub growth: Option<u64>,
    pub growth_samples: u64,
    pub cache_ratio: Option<f64>,
    pub cache_samples: u64,
    pub window: u64,
    pub assumed_windows: u64,
    pub compacts: u64,
    pub peak_fill: Option<f64>,
    pub models: Vec<String>,
    pub latest_id: String,
    pub latest_ms: i64,
    pub measured: u64,
    pub split_samples: u64,
    pub parts: Vec<PromptPart>,
    pub score: Option<HarnessScore>,
    pub tags: Vec<String>,
    pub history: Vec<PromptSession>,
}
