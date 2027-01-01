use crate::{AgentRuntime, RuntimeComputeProfile, RuntimeLifecycleState};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const CLOUDFLARE_DEPLOY_TIMEOUT: Duration = Duration::from_secs(900);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloudflareDeployEnvironment {
    pub wrangler_available: bool,
    pub wrangler_version: Option<String>,
    pub authenticated: bool,
    pub account_name: Option<String>,
    pub account_id: Option<String>,
    pub docker_available: bool,
    pub docker_version: Option<String>,
    pub template_available: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloudflareSandboxListItem {
    pub id: String,
    pub state: RuntimeLifecycleState,
    pub updated_at_unix_ms: Option<u64>,
    pub compute_profile: Option<RuntimeComputeProfile>,
    pub backend: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloudflareDeployRequest {
    pub worker_name: String,
    pub sandbox_id: String,
    pub instance_type: String,
    pub runtime_name: Option<String>,
    pub runtime_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloudflareDeployResult {
    pub runtime: AgentRuntime,
    pub endpoint_url: String,
    pub worker_name: String,
    pub sandbox_id: String,
    pub instance_type: String,
    pub token_saved: bool,
}
