use crate::{AcpLaunch, Failure, RuntimeInstance, RuntimeTypeDescriptor};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const LOCAL_RUNTIME_ID: &str = "local";

pub use crate::RuntimeKind as AgentHarnessKind;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeEnvironmentSettings {
    pub proxy: Option<RuntimeProxySettings>,
    pub timezone: Option<String>,
    pub locale: Option<String>,
    pub compute_profile: Option<RuntimeComputeProfile>,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeProxySettings {
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub no_proxy: Option<String>,
}

impl std::fmt::Debug for RuntimeProxySettings {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeProxySettings")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeComputeProfile {
    pub instance_type: Option<String>,
    pub cpu_cores: Option<u32>,
    pub memory_mib: Option<u32>,
    pub disk_gib: Option<u32>,
}

impl RuntimeEnvironmentSettings {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentRuntime {
    /// Connection key scoped to the owning node. The environment marker is read on the target.
    pub id: String,
    pub name: String,
    pub spec: RuntimeEnvironmentSpec,
    #[serde(default, skip_serializing_if = "RuntimeEnvironmentSettings::is_empty")]
    pub environment_settings: RuntimeEnvironmentSettings,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub built_in: bool,
    #[serde(
        default = "crate::config::enabled_by_default",
        skip_serializing_if = "crate::config::is_enabled"
    )]
    #[uniffi(default = true)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RuntimeEnvironmentSpec {
    Local,
    Ssh {
        binary: String,
        destination: String,
        port: Option<u16>,
        managed_home_root: Option<String>,
        remote_resources_directory: Option<String>,
    },
    CloudflareSandbox {
        endpoint_url: String,
        sandbox_id: String,
        managed_home_root: Option<String>,
        remote_resources_directory: Option<String>,
    },
    ClaudeCageLocal {
        cage_binary: String,
        managed_home_root: Option<String>,
        remote_resources_directory: Option<String>,
    },
    ClaudeCage {
        binary: String,
        destination: String,
        port: Option<u16>,
        managed_home_root: Option<String>,
        remote_resources_directory: Option<String>,
        cage_binary: Option<String>,
        profile_or_instance: Option<String>,
        #[serde(default)]
        allow_host_loopback_tunnel: bool,
    },
    CohubRuntime {
        instance_id: String,
        runtime_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HarnessHomePolicy {
    Inherit,
    Existing { path: String },
    Managed,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum HarnessRuntimeBinding {
    Bound {
        runtime_id: String,
        home: HarnessHomePolicy,
    },
    LegacyUnresolved {
        raw_execution: String,
    },
}

impl std::fmt::Debug for HarnessRuntimeBinding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Bound { runtime_id, home } => formatter
                .debug_struct("Bound")
                .field("runtime_id", runtime_id)
                .field("home", home)
                .finish(),
            Self::LegacyUnresolved { .. } => formatter
                .debug_struct("LegacyUnresolved")
                .finish_non_exhaustive(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentHarness {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub type_id: AgentHarnessKind,
    pub gateway_id: String,
    pub runtime_binding: HarnessRuntimeBinding,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_execution_raw: Option<String>,
    pub settings: BTreeMap<String, String>,
}

impl std::fmt::Debug for AgentHarness {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentHarness")
            .field("id", &self.id)
            .field("type_id", &self.type_id)
            .field("enabled", &self.enabled)
            .field("setting_keys", &self.settings.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl AgentHarness {
    pub fn discard_obsolete_settings(&mut self) {
        if self.type_id == AgentHarnessKind::Cohub {
            self.settings.remove("binary");
        }
    }

    pub fn legacy_settings_view(&self) -> RuntimeInstance {
        RuntimeInstance {
            enabled: self.enabled,
            id: self.id.clone(),
            name: self.name.clone(),
            type_id: self.type_id,
            gateway_id: self.gateway_id.clone(),
            settings: self.settings.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum WorkspacePaths {
    Host,
    Posix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum EnvironmentToHostLoopback {
    Direct,
    ReverseTunnel,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum HostToEnvironmentPorts {
    Direct,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeLifecycleState {
    Running,
    Stopped,
    Hibernated,
    Starting,
    Stopping,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeHostingMode {
    OpenHost,
    CoupledCloud,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeLifecycleAction {
    Start,
    Stop,
    Restart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeCapabilitiesSummary {
    pub process_execution: bool,
    pub native_file_access: bool,
    pub workspace_paths: WorkspacePaths,
    pub probe_environment: bool,
    pub interactive_stdio: bool,
    pub supports_proxy: bool,
    pub supports_timezone: bool,
    pub supports_locale: bool,
    pub restart_environment: bool,
    pub resize_compute: bool,
    pub hosting_mode: RuntimeHostingMode,
    pub start_environment: bool,
    pub stop_environment: bool,
    pub environment_to_host_loopback: EnvironmentToHostLoopback,
    pub host_to_environment_ports: HostToEnvironmentPorts,
    pub external_activity_observation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum RuntimeHealthCheck {
    Available,
    Unavailable { reason: String },
    Unknown { reason: String },
    Unsupported { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CageEnvironmentStatus {
    pub ready: bool,
    pub vm_running: bool,
    pub network_open: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeHealth {
    pub lifecycle_state: RuntimeLifecycleState,
    pub compute_profile: Option<RuntimeComputeProfile>,
    pub capabilities: RuntimeCapabilitiesSummary,
    pub connection: RuntimeHealthCheck,
    pub bootstrap: RuntimeHealthCheck,
    pub resources: RuntimeHealthCheck,
    pub cage_agent: RuntimeHealthCheck,
    pub cage_status: Option<CageEnvironmentStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeProbeReport {
    #[serde(default)]
    pub has_auth_token: bool,
    pub runtime_id: String,
    pub health: RuntimeHealth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeEnvironmentKind {
    Local,
    Ssh,
    ClaudeCage,
    CloudflareSandbox,
    CohubRuntime,
}

impl RuntimeEnvironmentSpec {
    pub fn kind(&self) -> RuntimeEnvironmentKind {
        match self {
            Self::Local => RuntimeEnvironmentKind::Local,
            Self::Ssh { .. } => RuntimeEnvironmentKind::Ssh,
            Self::ClaudeCage { .. } | Self::ClaudeCageLocal { .. } => {
                RuntimeEnvironmentKind::ClaudeCage
            }
            Self::CloudflareSandbox { .. } => RuntimeEnvironmentKind::CloudflareSandbox,
            Self::CohubRuntime { .. } => RuntimeEnvironmentKind::CohubRuntime,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "status", rename_all = "camelCase", deny_unknown_fields)]
pub enum EnvironmentAuth {
    NotApplicable,
    Configured,
    Missing,
    Unavailable { cause: Failure },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentRuntimeSummary {
    /// Key of the node's AgentRuntime connection, independent of the environment marker.
    pub id: String,
    pub name: String,
    pub kind: RuntimeEnvironmentKind,
    /// Stable filesystem key used by project locations on this environment.
    pub filesystem: Option<String>,
    pub built_in: bool,
    pub capabilities: RuntimeCapabilitiesSummary,
    pub health: Option<RuntimeHealth>,
    pub auth: EnvironmentAuth,
    #[serde(default = "crate::config::enabled_by_default")]
    #[uniffi(default = true)]
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentRuntimeView {
    pub runtime: AgentRuntime,
    pub auth: EnvironmentAuth,
    pub configuration_reconciliation: Option<RuntimeConfigurationReconciliation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeConfigurationReconciliation {
    Pending,
    Superseded,
}

#[derive(PartialEq, Eq, Serialize, Deserialize, uniffi::Object)]
#[serde(transparent)]
pub struct AgentRuntimeCredential(String);

#[uniffi::export]
impl AgentRuntimeCredential {
    #[uniffi::constructor]
    pub fn new(token: String) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self(token))
    }
}

impl AgentRuntimeCredential {
    pub fn bearer(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for AgentRuntimeCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentRuntimeCredential")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AgentHarnessBindingSummary {
    Bound {
        runtime_id: String,
        home: HarnessHomePolicy,
    },
    LegacyUnresolved,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentHarnessInput {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub type_id: AgentHarnessKind,
    pub gateway_id: String,
    pub runtime_id: String,
    pub home: HarnessHomePolicy,
    pub settings: BTreeMap<String, String>,
    pub launch: Option<AcpLaunch>,
}

impl std::fmt::Debug for AgentHarnessInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentHarnessInput")
            .field("id", &self.id)
            .field("type_id", &self.type_id)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentHarnessSummary {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    #[serde(
        default = "crate::config::enabled_by_default",
        skip_serializing_if = "crate::config::is_enabled"
    )]
    #[uniffi(default = true)]
    pub execution_enabled: bool,
    pub type_id: AgentHarnessKind,
    pub gateway_id: String,
    pub runtime_binding: AgentHarnessBindingSummary,
    pub settings: BTreeMap<String, String>,
}

impl From<&AgentHarness> for AgentHarnessSummary {
    fn from(harness: &AgentHarness) -> Self {
        let runtime_binding = match &harness.runtime_binding {
            HarnessRuntimeBinding::Bound { runtime_id, home } => {
                AgentHarnessBindingSummary::Bound {
                    runtime_id: runtime_id.clone(),
                    home: home.clone(),
                }
            }
            HarnessRuntimeBinding::LegacyUnresolved { .. } => {
                AgentHarnessBindingSummary::LegacyUnresolved
            }
        };
        let settings = harness
            .settings
            .iter()
            .filter(|(key, _)| key.as_str() != crate::acp::LAUNCH_SETTING)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Self {
            id: harness.id.clone(),
            name: harness.name.clone(),
            enabled: harness.enabled,
            execution_enabled: harness.enabled,
            type_id: harness.type_id,
            gateway_id: harness.gateway_id.clone(),
            runtime_binding,
            settings,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentHarnessCatalog {
    pub harnesses: Vec<AgentHarnessSummary>,
    pub harness_types: Vec<RuntimeTypeDescriptor>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, Response};
    use serde_json::json;

    #[test]
    fn runtime_credential_is_a_write_only_wire_value() {
        let token = AgentRuntimeCredential::new("synthetic-bearer".into());
        assert!(!format!("{token:?}").contains(&token.0));

        let command = Command::SetAgentRuntimeCredential {
            runtime_id: "sandbox".into(),
            token: token.clone(),
        };
        let serialized = serde_json::to_value(command).unwrap();
        assert_eq!(
            serialized,
            json!({
                "command": "setAgentRuntimeCredential",
                "parameters": { "runtime_id": "sandbox", "token": "synthetic-bearer" }
            })
        );
        let decoded = serde_json::from_value::<Command>(serialized).unwrap();
        let Command::SetAgentRuntimeCredential { token: decoded, .. } = decoded else {
            panic!("expected a credential command");
        };
        assert_eq!(decoded, token);

        let response = Response::SetAgentRuntimeCredential;
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            json!({ "response": "setAgentRuntimeCredential" })
        );
    }

    #[test]
    fn harness_summary_excludes_migration_data_and_private_acp_launch_values() {
        let harness = AgentHarness {
            id: "acp-harness".into(),
            name: "ACP Harness".into(),
            enabled: true,
            type_id: AgentHarnessKind::Acp,
            gateway_id: "gateway".into(),
            runtime_binding: HarnessRuntimeBinding::LegacyUnresolved {
                raw_execution: "private-migration-content".into(),
            },
            legacy_execution_raw: Some("private-migration-content".into()),
            settings: BTreeMap::from([
                ("binary".into(), "/opt/bin/acp".into()),
                (
                    crate::acp::LAUNCH_SETTING.into(),
                    r#"{"args":[],"environment":{"PRIVATE_ENV":"private-acp-value"}}"#.into(),
                ),
            ]),
        };
        let summary = AgentHarnessSummary::from(&harness);
        let serialized = serde_json::to_value(summary).unwrap();
        assert_eq!(
            serialized,
            json!({
                "id": "acp-harness",
                "name": "ACP Harness",
                "enabled": true,
                "typeId": "acp-v1",
                "gatewayId": "gateway",
                "runtimeBinding": { "kind": "legacyUnresolved" },
                "settings": { "binary": "/opt/bin/acp" }
            })
        );
    }
}
