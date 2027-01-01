use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QuotaFreshness {
    Fresh,
    Stale,
    Unknown,
    Unsupported,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindowObservation {
    pub id: String,
    pub model_ids: Option<Vec<String>>,
    pub used_percent: f64,
    pub reset_at_ms: Option<i64>,
    pub window_ms: Option<i64>,
    pub observed_at_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub pace: Option<QuotaPaceObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub policy: Option<QuotaPolicyObservation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaPolicyObservation {
    pub route_name: Option<String>,
    pub daily_used_percent: Option<f64>,
    pub daily_reset_at_ms: Option<i64>,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QuotaPaceStatus {
    OnPace,
    RunsOutBeforeReset,
    Exhausted,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaPaceObservation {
    pub expected_used_percent: f64,
    pub runs_out_at_ms: Option<i64>,
    pub status: QuotaPaceStatus,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaBalanceObservation {
    pub id: String,
    pub amount: f64,
    pub unit: String,
    pub observed_at_ms: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuotaStatus {
    pub gateway_id: String,
    pub provider_id: String,
    pub observation: QuotaObservation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeQuotaStatus {
    pub runtime_id: String,
    pub observation: QuotaObservation,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaHistoryWindow {
    pub id: String,
    pub model_ids: Option<Vec<String>>,
    pub used_percent: f64,
    pub reset_at_ms: Option<i64>,
    pub window_ms: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaHistoryBalance {
    pub id: String,
    pub amount: f64,
    pub unit: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaHistoryPoint {
    pub observed_at_ms: i64,
    pub available: Option<bool>,
    pub windows: Vec<QuotaHistoryWindow>,
    pub balances: Vec<QuotaHistoryBalance>,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuotaHistory {
    pub gateway_id: String,
    pub provider_id: String,
    pub points: Vec<QuotaHistoryPoint>,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QuotaAlertKind {
    CapReached,
    Exhausted,
    Unavailable,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaAlert {
    pub sequence: u64,
    pub gateway_id: String,
    pub provider_id: String,
    pub kind: QuotaAlertKind,
    pub window_id: Option<String>,
    pub max_used_percent: Option<u8>,
    pub observed_at_ms: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaAlerts {
    pub alerts: Vec<QuotaAlert>,
    pub cursor: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerQuotaContext {
    pub runtime_id: String,
    pub selection: Option<crate::ModelSelection>,
    pub conversation_id: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QuotaOrigin {
    Provider,
    RuntimeLogin,
    ConversationRecord,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QuotaObservation {
    pub freshness: QuotaFreshness,
    pub windows: Vec<QuotaWindowObservation>,
    pub balances: Vec<QuotaBalanceObservation>,
    pub available: Option<bool>,
    pub refreshing: bool,
    pub problem: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerQuotaEntry {
    pub id: String,
    pub name: String,
    pub origin: QuotaOrigin,
    pub observation: QuotaObservation,
    pub limits: Vec<crate::config::QuotaLimit>,
    #[serde(default)]
    pub credits: Option<ComposerQuotaCredits>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerQuotaCredits {
    pub observation: Option<crate::ProviderAccountCredits>,
    pub stale: bool,
    pub refreshing: bool,
    pub failed: bool,
}
