use crate::{RuntimeResourceKey, RuntimeResourceKind};

/// Stable across app moves and upgrades. Generated resource IDs never use this namespace.
pub const VELUNE_MCP_RESOURCE_ID: &str = "builtin:velune-mcp";
mod assembly;
pub use assembly::*;
mod incomplete;
pub use incomplete::incomplete_detail;
mod mcp_json;
pub use mcp_json::{McpJsonImport, mcp_from_json, mcp_to_json};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};

#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ResourceTemplateContent {
    Instructions {
        body: String,
    },
    Skill {
        files: Vec<TemplateSkillFile>,
    },
    Mcp {
        transport: TemplateMcpTransport,
        #[serde(default)]
        timeout_seconds: Option<u32>,
    },
    Command {
        #[serde(default)]
        description: String,
        #[serde(default)]
        argument_hint: Option<String>,
        body: String,
    },
    Subagent {
        description: String,
        instructions: String,
        model: Option<String>,
        #[serde(default)]
        velune_model: Option<String>,
        tools: Vec<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        skills: Vec<String>,
    },
    PathRule {
        pattern: String,
        body: String,
    },
    OutputStyle {
        body: String,
    },
    CommandPolicy {
        body: String,
    },
    Hook {
        config: crate::CommandHook,
    },
}

#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TemplateSkillFile {
    pub path: String,
    /// 标准 base64 编码的文件内容。
    #[cfg_attr(feature = "schemars", schemars(with = "String"))]
    #[serde(with = "crate::bytes")]
    pub bytes: Vec<u8>,
    pub executable: bool,
}

#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "transport", rename_all = "camelCase", deny_unknown_fields)]
pub enum TemplateMcpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        #[serde(default)]
        cwd: Option<String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubagentModel<'a> {
    Inherit,
    Native(&'a str),
    Velune(&'a str),
}

impl ResourceTemplateContent {
    pub fn subagent_model(&self) -> Option<SubagentModel<'_>> {
        match self {
            Self::Subagent {
                velune_model: Some(key),
                ..
            } => Some(SubagentModel::Velune(key)),
            Self::Subagent {
                model: Some(id), ..
            } => Some(SubagentModel::Native(id)),
            Self::Subagent { .. } => Some(SubagentModel::Inherit),
            _ => None,
        }
    }

    pub fn kind(&self) -> RuntimeResourceKind {
        match self {
            Self::Instructions { .. } => RuntimeResourceKind::UserInstructions,
            Self::Skill { .. } => RuntimeResourceKind::Skills,
            Self::Mcp { .. } => RuntimeResourceKind::McpServers,
            Self::Subagent { .. } => RuntimeResourceKind::NativeAgentDefinitions,
            Self::Command { .. } => RuntimeResourceKind::Commands,
            Self::PathRule { .. } => RuntimeResourceKind::PathRules,
            Self::OutputStyle { .. } => RuntimeResourceKind::OutputStyles,
            Self::CommandPolicy { .. } => RuntimeResourceKind::CommandPolicies,
            Self::Hook { .. } => RuntimeResourceKind::Hooks,
        }
    }
}

impl fmt::Debug for ResourceTemplateContent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "ResourceTemplateContent::{:?}([redacted])",
            self.kind()
        )
    }
}
impl fmt::Debug for TemplateMcpTransport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("TemplateMcpTransport([redacted])")
    }
}
impl fmt::Debug for TemplateSkillFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TemplateSkillFile")
            .field("path", &self.path)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// A distributed resource keeps its own local binding key and points at the
/// original on the publishing node. Names are never used to join catalogs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceOrigin {
    pub device_id: String,
    pub template_id: String,
}

#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schemars", schemars(inline))]
pub struct ResourceTemplate {
    pub id: String,
    pub name: String,
    pub content: ResourceTemplateContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    #[cfg_attr(feature = "schemars", schemars(skip))]
    pub origin: Option<ResourceOrigin>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceTemplateSummary {
    pub id: String,
    pub name: String,
    pub kind: RuntimeResourceKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub origin: Option<ResourceOrigin>,
    /// Identity of the saved name and content, independent of local keys.
    #[uniffi(default = "")]
    pub version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundEntry {
    pub key: RuntimeResourceKey,
    pub fingerprint: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceBinding {
    pub runtime_id: String,
    pub template_id: String,
    pub entries: Vec<BoundEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ResourceSyncState {
    NotEnabled,
    Unsupported { reason: String },
    Synced,
    Pending,
    Drifted { paths: Vec<String> },
    Missing { paths: Vec<String> },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSyncStatus {
    pub template_id: String,
    pub runtime_id: String,
    pub state: ResourceSyncState,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct UnmanagedRuntimeResource {
    pub runtime_id: String,
    pub kind: RuntimeResourceKind,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceRuntime {
    pub runtime_id: String,
    pub name: String,
    /// 代理种类（如 claude、codex）。装配规则的「代理」条件按它匹配，同种类的多个实例共用。
    pub kind: String,
}

/// 本次读取失败与上次成功事实独立。首次失败时没有 last_good。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceReadFailure {
    pub at_ms: i64,
    pub cause: crate::Failure,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ResourceSourceContents {
    Supported {
        items: Vec<UnmanagedRuntimeResource>,
    },
    Unsupported {
        reason: String,
    },
}

impl ResourceSourceContents {
    pub fn items(&self) -> &[UnmanagedRuntimeResource] {
        match self {
            Self::Supported { items } => items,
            Self::Unsupported { .. } => &[],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSourceKnown {
    pub contents: ResourceSourceContents,
    pub observed_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSourceObservation {
    pub runtime_id: String,
    pub kind: RuntimeResourceKind,
    pub generation: u64,
    pub version: u64,
    pub last_good: Option<ResourceSourceKnown>,
    pub failure: Option<ResourceReadFailure>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSyncKnown {
    pub state: ResourceSyncState,
    pub observed_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSyncObservation {
    pub template_id: String,
    pub runtime_id: String,
    pub generation: u64,
    pub version: u64,
    pub last_good: Option<ResourceSyncKnown>,
    pub failure: Option<ResourceReadFailure>,
}

impl ResourceSyncObservation {
    /// 临时供 R2 之前的客户端使用。
    pub fn legacy_status(&self) -> Option<ResourceSyncStatus> {
        let known = self.last_good.as_ref()?;
        Some(ResourceSyncStatus {
            template_id: self.template_id.clone(),
            runtime_id: self.runtime_id.clone(),
            state: known.state.clone(),
        })
    }
}

/// 资源库的一次完整读取。客户端据此呈现列表、同步状态和可导入项，不再自行拼装多次读取。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceCatalogSnapshot {
    pub templates: Vec<ResourceTemplateSummary>,
    /// R2 删除：仅由逐来源观察派生。
    pub statuses: Vec<ResourceSyncStatus>,
    /// R2 删除：仅由逐来源观察派生。
    pub unmanaged: Vec<UnmanagedRuntimeResource>,
    pub runtimes: Vec<ResourceRuntime>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[uniffi(default = [])]
    pub rules: Vec<AssemblyRule>,
    #[uniffi(default = "")]
    pub observation_epoch: String,
    #[uniffi(default = 0)]
    pub observation_version: u64,
    #[uniffi(default = [])]
    pub sources: Vec<ResourceSourceObservation>,
    #[uniffi(default = [])]
    pub sync_observations: Vec<ResourceSyncObservation>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSaveResult {
    pub summary: ResourceTemplateSummary,
    pub reports: Vec<TemplateApplyReport>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TemplateApplyOutcome {
    Create,
    Update,
    Unchanged,
    Conflict {
        unmanaged: Vec<String>,
        drifted: Vec<String>,
    },
    Skipped {
        reason: String,
    },
    Failed {
        reason: String,
    },
    Partial {
        failure: crate::Failure,
    },
    NotAttempted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ResourceFileEffect {
    Written,
    Removed,
    AlreadySatisfied,
    Rejected { failure: crate::Failure },
    Unknown { failure: crate::Failure },
    NotAttempted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceFileResult {
    pub key: RuntimeResourceKey,
    pub effect: ResourceFileEffect,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ResourceBindingCommit {
    Committed,
    Failed { failure: crate::Failure },
    NotAttempted,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TemplateApplyReport {
    pub runtime_id: String,
    pub outcome: TemplateApplyOutcome,
    pub notes: Vec<String>,
    pub files: Vec<ResourceFileResult>,
    pub binding: ResourceBindingCommit,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceBindingReceipt {
    pub saved_template: Option<ResourceTemplateSummary>,
    pub target: TemplateApplyReport,
    pub synchronization: Vec<TemplateApplyReport>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TemplateApplyTarget {
    pub runtime_id: String,
    pub overwrite: bool,
}

#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ResourceBindingResolution {
    Overwrite,
    Unmanage,
    Remove,
    TakeNative,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceTemplateImport {
    pub template: ResourceTemplate,
    pub notes: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ResourceDriftFile {
    pub path: String,
    pub native: Option<String>,
    pub library: Option<String>,
    pub binary: bool,
}
impl fmt::Debug for ResourceDriftFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ResourceDriftFile")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

/// Local receipts. These never travel with the template when it is distributed.
#[derive(Clone, Default, Serialize, Deserialize, uniffi::Record)]
pub struct GitLibraryIndex {
    pub links: std::collections::HashMap<String, GitResourceLink>,
    pub recent: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
pub struct GitResourceLink {
    pub directory: String,
    pub commit: String,
    pub version: String,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum GitResourceState {
    New,
    Conflict,
    Current,
    Update,
}

impl GitLibraryIndex {
    pub fn state(
        &self,
        current: Option<&ResourceTemplateSummary>,
        directory: &str,
        commit: &str,
    ) -> GitResourceState {
        let Some(current) = current else {
            return GitResourceState::New;
        };
        let tracked = self.links.get(&current.id).filter(|link| {
            current.origin.is_none()
                && current.id != VELUNE_MCP_RESOURCE_ID
                && link.directory == directory
                && link.version == current.version
        });
        match tracked {
            None => GitResourceState::Conflict,
            Some(link) if link.commit == commit => GitResourceState::Current,
            Some(_) => GitResourceState::Update,
        }
    }
}
