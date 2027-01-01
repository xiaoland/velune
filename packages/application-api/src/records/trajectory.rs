use super::*;

fn default_trajectory_max_tool_chars() -> u32 {
    600
}
fn default_trajectory_max_total_chars() -> u32 {
    32000
}
fn default_trajectory_redact_paths() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TrajectoryExportOptions {
    #[serde(default)]
    #[uniffi(default = false)]
    pub include_reasoning: bool,
    #[serde(default = "default_trajectory_max_tool_chars")]
    #[uniffi(default = 600)]
    pub max_tool_output_chars: u32,
    #[serde(default = "default_trajectory_max_total_chars")]
    #[uniffi(default = 32000)]
    pub max_total_chars: u32,
    #[serde(default = "default_trajectory_redact_paths")]
    #[uniffi(default = true)]
    pub redact_paths: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TrajectoryExportResult {
    pub schema_version: String,
    pub source: String,
    pub json: String,
    pub record_count: u32,
    pub approx_tokens: u32,
    pub truncated: bool,
    pub diagnostics: Vec<String>,
}
