pub use crate::runtime_catalog::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub use velune_conversation::RuntimeKind;

pub(crate) fn enabled_by_default() -> bool {
    true
}

pub(crate) fn is_enabled(value: &bool) -> bool {
    *value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeExecutionAvailability {
    pub environment_enabled: bool,
    pub execution_enabled: bool,
}

/// The single availability rule shared by every native client: a disabled
/// environment disables execution of every agent bound to it without changing
/// the agent's own switch.
pub fn runtime_execution_availability(
    agent_enabled: bool,
    environment_enabled: bool,
) -> RuntimeExecutionAvailability {
    RuntimeExecutionAvailability {
        environment_enabled,
        execution_enabled: agent_enabled && environment_enabled,
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ProviderQuotaSource {
    None,
    CodexUsage,
    ClaudeCliUsage,
    KimiUsage,
    ArkCodingUsage,
    ApiAccount,
    AntigravityCliUsage,
    DevinCliUsage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderModel {
    pub record_key: String,
    pub provider_model_id: String,
    #[uniffi(default = "")]
    pub nickname: String,
    #[uniffi(default = None)]
    pub icon: Option<String>,
    #[uniffi(default = None)]
    pub context_window: Option<u32>,
    #[uniffi(default = None)]
    pub max_output_tokens: Option<u32>,
    #[uniffi(default = None)]
    pub reasoning_levels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub request_parameters: Option<crate::StringMap>,
}

impl ProviderModel {
    pub fn display_name(&self) -> &str {
        if self.nickname.is_empty() {
            &self.provider_model_id
        } else {
            &self.nickname
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelTemplate {
    pub id: String,
    pub name: String,
    pub suggested_provider_model_id: String,
    #[uniffi(default = "")]
    pub nickname: String,
    #[uniffi(default = None)]
    pub icon: Option<String>,
    #[uniffi(default = None)]
    pub context_window: Option<u32>,
    #[uniffi(default = None)]
    pub max_output_tokens: Option<u32>,
    #[uniffi(default = None)]
    pub reasoning_levels: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RouteDecision {
    pub model: String,
    pub path: Vec<String>,
    pub rank: Option<u32>,
    pub reason: String,
    pub active: u64,
    pub latency_ms: Option<u64>,
    pub margin: Option<f64>,
    pub reset_at_ms: Option<i64>,
    pub depleted_windows: Vec<String>,
    pub daily_used: Option<f64>,
    pub blocked_limit: Option<QuotaLimit>,
    pub retry_at_ms: Option<i64>,
    pub cents: Option<u64>,
    pub last_used_ms: Option<i64>,
    pub last_reason: Option<String>,
}
pub use velune_ai::{
    CreditBudget, ModelRate, ModelRoute, Protocol, ProviderBudget, QuotaLimit, RoutePreference,
    RoutingStrategy,
};
#[uniffi::remote(Enum)]
pub enum RoutePreference {
    Balanced,
    FreeFirst,
    Expiring,
    Speed,
    Cheapest,
    Load,
}
#[uniffi::remote(Record)]
pub struct ModelRate {
    pub model_id: String,
    pub input_cents_per_million: u64,
    pub output_cents_per_million: u64,
}
#[uniffi::remote(Record)]
pub struct CreditBudget {
    pub reserve_cents: u64,
    pub balance_cents: Option<u64>,
    pub as_of_ms: Option<i64>,
    #[uniffi(default = None)]
    pub expires_at_ms: Option<i64>,
}
#[uniffi::remote(Record)]
pub struct ProviderBudget {
    pub free_models: Vec<String>,
    pub rates: Vec<ModelRate>,
    pub credits: Option<CreditBudget>,
}

#[uniffi::remote(Enum)]
pub enum Protocol {
    ChatCompletions,
    Responses,
    Messages,
    Gemini,
}

#[uniffi::remote(Record)]
pub struct ModelRoute {
    pub record_key: String,
    pub name: String,
    pub members: Vec<String>,
    pub strategy: RoutingStrategy,
    pub weights: BTreeMap<String, u32>,
    pub sticky: Option<bool>,
    #[uniffi(default = None)]
    pub preference: Option<RoutePreference>,
    #[uniffi(default = [])]
    pub standby: Vec<String>,
    #[uniffi(default)]
    pub quota_limits: BTreeMap<String, Vec<QuotaLimit>>,
    #[uniffi(default = true)]
    pub enabled: bool,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInstance {
    #[serde(default = "runtime_enabled_by_default")]
    #[uniffi(default = true)]
    pub enabled: bool,
    pub id: String,
    pub name: String,
    pub type_id: RuntimeKind,
    pub gateway_id: String,
    pub settings: BTreeMap<String, String>,
}
impl std::fmt::Debug for RuntimeInstance {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RuntimeInstance")
            .field("id", &self.id)
            .field("type_id", &self.type_id)
            .field("enabled", &self.enabled)
            .field("setting_keys", &self.settings.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeTypeDescriptor {
    pub id: RuntimeKind,
    pub family_id: String,
    pub compatible_versions: String,
    pub can_rename_conversations: bool,
    pub can_delete_conversations: bool,
    pub can_side_chat: bool,
    pub launch_options: bool,
    pub agent_info: bool,
    pub session_options: bool,
    #[serde(default)]
    pub native_account_quota: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runtime_authentication: bool,
    pub remote_resources: bool,
    pub supported_protocols: Vec<Protocol>,
    pub supported_provider_protocols: Vec<Protocol>,
    pub name: String,
    pub fields: Vec<crate::conversation::SettingField>,
    pub permission_modes: Vec<PermissionMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PermissionMode {
    pub id: String,
    pub label: String,
    pub detail: String,
}

fn runtime_enabled_by_default() -> bool {
    true
}

impl RuntimeInstance {
    pub fn validate_execution_paths(&self) -> Result<(), &'static str> {
        let execution = self.execution().map_err(|_| "运行位置或 HOME 配置无效")?;
        self.validate_paths_for(
            matches!(execution.transport, crate::RuntimeTransport::Ssh { .. }),
            matches!(execution.home, crate::RuntimeHome::Managed { .. }),
        )
    }

    pub fn native_view_args(&self) -> Result<Option<Vec<String>>, &'static str> {
        let Some(raw) = self
            .settings
            .get("nativeViewArgs")
            .filter(|raw| !raw.trim().is_empty())
        else {
            return Ok(None);
        };
        let args: Vec<String> =
            serde_json::from_str(raw).map_err(|_| "原生查看参数须为 JSON 字符串数组")?;
        if args.iter().any(|arg| arg.contains('\0')) || !args.iter().any(|arg| arg == "{sessionId}")
        {
            return Err("原生查看参数须包含独立的 {sessionId} 参数");
        }
        Ok(Some(args))
    }

    pub fn validate_paths_for(&self, remote: bool, managed_home: bool) -> Result<(), &'static str> {
        for field in [
            crate::ExecutableField::Binary,
            crate::ExecutableField::NodeBinary,
        ] {
            if self
                .settings
                .get(field.key())
                .is_some_and(|value| value == crate::FOLLOW_SEARCH)
                && field.command(self.type_id).is_none()
            {
                return Err("此字段没有可搜索的程序");
            }
        }
        let absolute = |value: &str| {
            !value.contains('\0')
                && if remote {
                    value.starts_with('/')
                } else {
                    std::path::Path::new(value).is_absolute()
                }
        };
        if self.type_id == RuntimeKind::Acp {
            self.acp_launch().map_err(|_| "ACP 启动配置无效")?;
            self.native_view_args()?;
            if let Some(path) = self
                .settings
                .get("nativeViewBinary")
                .filter(|v| !v.is_empty())
                && !absolute(path)
            {
                return Err("原生查看程序须为绝对路径");
            }
        }
        for key in ["binary", "agentDir", "nodeBinary"] {
            if key == "binary" && self.type_id == RuntimeKind::Cohub {
                continue;
            }
            if self.type_id.uses_acp_client() && key != "binary" {
                continue;
            }
            if key == "agentDir" && managed_home {
                continue;
            }
            if key == "agentDir" && self.type_id == RuntimeKind::Cohub {
                if let Some(value) = self.settings.get(key).filter(|v| !v.is_empty())
                    && !absolute(value)
                {
                    return Err("运行时路径必须是绝对路径");
                }
                continue;
            }
            if key == "nodeBinary" && !self.type_id.runs_on_node() {
                if let Some(value) = self.settings.get(key).filter(|value| !value.is_empty())
                    && value != crate::FOLLOW_SEARCH
                    && !absolute(value)
                {
                    return Err("Node 可执行文件须为绝对路径");
                }
                continue;
            }
            let value = self
                .settings
                .get(key)
                .filter(|v| !v.is_empty())
                .ok_or("运行时入口、运行时目录与 Node 可执行文件必须配置")?;
            if !absolute(value) && !(key != "agentDir" && value == crate::FOLLOW_SEARCH) {
                return Err("运行时路径必须是绝对路径");
            }
        }
        if self.type_id == RuntimeKind::Cohub {
            for (key, prefixes, err) in [
                (
                    "apiBaseUrl",
                    &["http://", "https://"][..],
                    "Cohub API 地址必须使用 http:// 或 https://",
                ),
                (
                    "webBaseUrl",
                    &["http://", "https://"][..],
                    "Cohub 网页地址必须使用 http:// 或 https://",
                ),
                (
                    "wsUrl",
                    &["ws://", "wss://"][..],
                    "Cohub WebSocket 地址必须使用 ws:// 或 wss://",
                ),
                (
                    "authIssuer",
                    &["http://", "https://"][..],
                    "Cohub Auth Issuer 地址必须使用 http:// 或 https://",
                ),
            ] {
                if let Some(value) = self
                    .settings
                    .get(key)
                    .map(|v| v.trim())
                    .filter(|v| !v.is_empty())
                    && !prefixes.iter().any(|prefix| value.starts_with(prefix))
                {
                    return Err(err);
                }
            }
        }
        if let Some(value) = self.settings.get("sessionDir").filter(|v| !v.is_empty())
            && (self.type_id != RuntimeKind::Pi || !absolute(value))
        {
            return Err("会话存储覆盖只适用于 Pi，且必须是绝对路径");
        }

        Ok(())
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum OutlinePresentation {
    #[default]
    Popover,
    InPlace,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum UsageDisplay {
    #[default]
    Used,
    Remaining,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum LinkedConversationOpening {
    #[default]
    CurrentTab,
    NewTab,
    Sheet,
    NewWindow,
}

#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum,
)]
#[serde(rename_all = "camelCase")]
pub enum StatusLineItem {
    ContextUsage,
    SessionTokens,
    WorkingDirectory,
    RateLimits,
    SessionCost,
}

pub fn default_status_line() -> Vec<StatusLineItem> {
    vec![StatusLineItem::ContextUsage]
}

pub fn canonical_status_line(mut items: Vec<StatusLineItem>) -> Vec<StatusLineItem> {
    items.sort();
    items.dedup();
    items
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerDraft {
    #[serde(rename = "conversationID")]
    pub conversation_id: String,
    pub text: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnChoice {
    #[uniffi(default = None)]
    pub model: Option<crate::ModelSelection>,
    #[uniffi(default = None)]
    pub effort: Option<String>,
    #[uniffi(default = None)]
    pub permission_mode: Option<String>,
}
impl TurnChoice {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeTurnChoice {
    #[serde(rename = "runtimeID")]
    pub runtime_id: String,
    pub choice: TurnChoice,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NextTurnIntent {
    #[serde(rename = "conversationID")]
    pub conversation_id: String,
    #[serde(rename = "runtimeID")]
    pub runtime_id: Option<String>,
    pub choices: Vec<RuntimeTurnChoice>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum NewConversationChoice {
    #[default]
    LastChosen,
    Chosen {
        choice: TurnChoice,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeComposerChoices {
    #[serde(rename = "runtimeID")]
    pub runtime_id: String,
    pub runtime_type: RuntimeKind,
    pub last_chosen: TurnChoice,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposerChoices {
    pub conversations: Vec<NextTurnIntent>,
    pub runtimes: Vec<RuntimeComposerChoices>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationBrowserPreferences {
    pub grouping: ConversationBrowserGrouping,
    pub runtime_id: Option<String>,
    pub project: ConversationBrowserProject,
    #[serde(default)]
    #[uniffi(default = [])]
    pub collapsed: Vec<ConversationGroupKey>,
    #[serde(default)]
    pub group_sort: ConversationGroupSort,
    #[serde(default)]
    #[uniffi(default = [])]
    pub group_order: Vec<ConversationGroupKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub initiator: Option<ConversationInitiatorFilter>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub attention_first: bool,
}

/// Apply the edit made in a view to the defaults that another view may
/// already have changed. Keep wire field names so new scalar preferences
/// participate automatically. Collapsed groups are individual toggles.
#[uniffi::export]
pub fn merge_conversation_browser_edit(
    before: ConversationBrowserPreferences,
    after: ConversationBrowserPreferences,
    mut recent: ConversationBrowserPreferences,
) -> ConversationBrowserPreferences {
    use serde_json::Value;
    let (
        Ok(Value::Object(before_fields)),
        Ok(Value::Object(after_fields)),
        Ok(Value::Object(mut recent_fields)),
    ) = (
        serde_json::to_value(&before),
        serde_json::to_value(&after),
        serde_json::to_value(&recent),
    )
    else {
        return recent;
    };
    for (field, value) in &after_fields {
        if before_fields.get(field) != Some(value) {
            recent_fields.insert(field.clone(), value.clone());
        }
    }
    for field in before_fields.keys() {
        if !after_fields.contains_key(field) {
            recent_fields.remove(field);
        }
    }
    recent
        .collapsed
        .retain(|key| !before.collapsed.contains(key) || after.collapsed.contains(key));
    for key in after.collapsed {
        if !before.collapsed.contains(&key) && !recent.collapsed.contains(&key) {
            recent.collapsed.push(key);
        }
    }
    let Ok(collapsed) = serde_json::to_value(&recent.collapsed) else {
        return recent;
    };
    recent_fields.insert("collapsed".into(), collapsed);
    serde_json::from_value(Value::Object(recent_fields)).unwrap_or(recent)
}
#[derive(
    Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash, uniffi::Enum,
)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ConversationGroupKey {
    All,
    Pinned,
    Runtime {
        #[serde(rename = "runtimeID")]
        runtime_id: String,
    },
    Project {
        path: Option<String>,
    },
    Status {
        status: ConversationStatusGroup,
    },
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ConversationBrowserGrouping {
    #[default]
    None,
    Runtime,
    Project,
    Status,
}
#[derive(
    Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, uniffi::Enum,
)]
#[serde(rename_all = "camelCase")]
pub enum ConversationInitiatorFilter {
    #[default]
    Human,
    All,
    Agent,
    Automation,
}

impl ConversationInitiatorFilter {
    /// Only `All` admits conversations whose origin has no evidence.
    pub fn includes(self, origin: velune_conversation::ConversationOrigin) -> bool {
        use velune_conversation::ConversationOrigin;
        match self {
            Self::All => true,
            Self::Human => origin == ConversationOrigin::Human,
            Self::Agent => origin == ConversationOrigin::Agent,
            Self::Automation => origin == ConversationOrigin::Automation,
        }
    }
}
#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash, uniffi::Enum,
)]
#[serde(rename_all = "camelCase")]
pub enum ConversationStatusGroup {
    Attention,
    Running,
    Review,
    Idle,
}
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ConversationGroupSort {
    #[default]
    Activity,
    Manual,
}
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ConversationBrowserProject {
    #[default]
    All,
    Unspecified,
    Path {
        path: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ExecutionBackend {
    Http,
    ClaudeCli {
        binary: String,
    },
    AntigravityCli {
        binary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ssh_destination: Option<String>,
    },
    DevinCli {
        binary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ssh_destination: Option<String>,
    },
}
#[uniffi::remote(Record)]
pub struct QuotaLimit {
    pub window_id: String,
    pub max_used_percent: u8,
    #[uniffi(default = None)]
    pub daily_percent: Option<u8>,
    #[uniffi(default = false)]
    pub keep_pace: bool,
}
#[uniffi::remote(Enum)]
pub enum RoutingStrategy {
    Smart,
    Order,
    Rotate,
    Weight,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RequestProfile {
    Native,
    CodexResponses,
    KimiCoding,
    ArkCoding,
}
