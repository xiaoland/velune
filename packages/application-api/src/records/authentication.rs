use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationMetadata {
    pub configured: bool,
    pub account_label: Option<String>,
    pub capabilities: AuthenticationCapabilities,
    pub actions: Option<Vec<SettingAction>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationCapabilities {
    pub protocol: Protocol,
    pub endpoint: String,
    pub explicit_output_cap: bool,
    pub temperature: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationProgress {
    pub running: bool,
    pub events: Vec<AuthenticationEvent>,
    pub gateways: Option<Vec<GatewaySummary>>,
    pub execution_invalidated: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeAuthenticationStatus {
    pub runtime_id: String,
    pub authenticated: bool,
    #[serde(default)]
    pub can_logout: bool,
    pub account_label: Option<String>,
    pub user_id: Option<String>,
    pub api_base_url: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeAuthenticationProgress {
    pub runtime_id: String,
    pub completed: bool,
    pub authenticated: bool,
    pub account_label: Option<String>,
    pub user_id: Option<String>,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub verification_uri_complete: Option<String>,
    pub instructions: Option<String>,
    pub poll_interval_seconds: Option<u32>,
    pub expires_at_unix_ms: Option<i64>,
    pub message: Option<String>,
}
