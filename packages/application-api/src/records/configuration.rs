use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct DetachedRecoveryProblem {
    pub recovery_id: String,
    pub conversation_id: String,
    pub runtime_id: String,
    pub detail: String,
    #[serde(default, rename = "class", skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub failure_class: Option<crate::FailureClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub user_facing: Option<crate::UserFacing>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeDiscoveryHint {
    pub family_id: String,
    pub command: String,
    pub agent_directory: String,
    pub directory_exists: bool,
    pub bundled_binaries: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeDiscoveryProbe {
    pub family_id: String,
    pub binary: String,
    pub node_binary: String,
    pub agent_directory: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeDiscoveryCandidate {
    pub runtime: RuntimeInstance,
    pub version: Option<String>,
    pub supported: bool,
    pub already_configured: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HarnessDiscoveryCandidate {
    pub harness: AgentHarnessInput,
    pub version: Option<String>,
    pub supported: bool,
    pub already_configured: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuthenticationGenerations {
    pub model: u64,
    pub quota: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSummary {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub endpoint: String,
    pub execution_backend: ExecutionBackend,
    pub request_profile: RequestProfile,
    pub authentication_source: crate::ProviderAuthenticationSource,
    pub quota_source: ProviderQuotaSource,
    pub authentication: crate::ProviderAuthenticationDescription,
    pub quota_authentication: crate::QuotaAuthenticationDescription,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub authentication_generations: Option<ProviderAuthenticationGenerations>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub budget: Option<velune_ai::ProviderBudget>,
    pub quota_limits: Vec<crate::config::QuotaLimit>,
    pub models: Vec<ProviderModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_client_version: Option<String>,
    #[serde(
        default = "crate::config::enabled_by_default",
        skip_serializing_if = "crate::config::is_enabled"
    )]
    #[uniffi(default = true)]
    pub enabled: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct GatewaySummary {
    pub id: String,
    pub name: String,
    pub providers: Vec<ProviderSummary>,
    pub routes: Vec<crate::config::ModelRoute>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderDraft {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub endpoint: String,
    pub execution_backend: ExecutionBackend,
    pub request_profile: RequestProfile,
    pub authentication_source: crate::ProviderAuthenticationSource,
    pub quota_source: ProviderQuotaSource,
    pub models: Vec<ProviderModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub budget: Option<velune_ai::ProviderBudget>,
    pub quota_limits: Vec<crate::config::QuotaLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_client_version: Option<String>,
    #[serde(
        default = "crate::config::enabled_by_default",
        skip_serializing_if = "crate::config::is_enabled"
    )]
    #[uniffi(default = true)]
    pub enabled: bool,
}

/// A failed read requested by this list view. A page failure belongs to its group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationListFailure {
    pub group: Option<ConversationGroupKey>,
    pub diagnostic: HistoryFailure,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConfigurationSnapshot {
    pub conversations: Vec<ListedConversation>,
    pub conversation_groups: Vec<ConversationGroup>,
    pub conversation_projects: Vec<ConversationProject>,
    pub working_directory_projects: HashMap<String, Vec<WorkingDirectoryProject>>,
    pub shows_archived: bool,
    /// A first page was returned while a source for this view was still being read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub history_pending: bool,
    pub history_failures: Vec<HistoryFailure>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[uniffi(default = [])]
    pub list_failures: Vec<ConversationListFailure>,
    pub gateways: Vec<GatewaySummary>,
    pub runtime_instances: Vec<RuntimeInstance>,
    pub runtime_types: Vec<RuntimeTypeDescriptor>,
    pub model_templates: Vec<ModelTemplate>,
    pub conversation_browser_limits: ConversationBrowserLimits,
    pub outline_presentation: OutlinePresentation,
    pub linked_conversation_opening: LinkedConversationOpening,
    pub usage_display: UsageDisplay,
    /// The execution device's saved quota display, even when this view has its own preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub device_usage_display: Option<UsageDisplay>,
    pub context_usage_display: UsageDisplay,
    pub conversation_browser_preferences: ConversationBrowserPreferences,
    pub status_line: Vec<StatusLineItem>,
    pub provider_import_types: Vec<RuntimeTypeDescriptor>,
    pub protocols: Vec<ProtocolDescriptor>,
    #[serde(rename = "selectedRuntimeInstanceID")]
    pub selected_runtime_instance_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub browser_runtime_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub harness_executable_health: Option<crate::HarnessExecutableHealthMap>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub runtime_availability: HashMap<String, RuntimeExecutionAvailability>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolDescriptor {
    pub id: crate::config::Protocol,
    pub name: String,
    pub supported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct GatewayUpdate {
    pub gateways: Vec<GatewaySummary>,
    pub execution_invalidated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub harness_executable_health: Option<crate::HarnessExecutableHealthMap>,
    pub runtime_instances: Vec<RuntimeInstance>,
    pub runtime_types: Vec<RuntimeTypeDescriptor>,
    pub execution_invalidated: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub runtime_availability: HashMap<String, RuntimeExecutionAvailability>,
}
