mod mcp;
pub use mcp::McpTransport;
use serde::{Deserialize, Serialize};
use std::fmt;

#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(
    Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum,
)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeResourceKind {
    UserInstructions,
    McpServers,
    Skills,
    NativeAgentDefinitions,
    /// 用户自定义的斜杠命令（Claude Code 的 commands、Codex 和 Pi 的 prompts）。
    Commands,
    Hooks,
    PathRules,
    OutputStyles,
    CommandPolicies,
}

impl RuntimeResourceKind {
    pub const ALL: [Self; 9] = [
        Self::UserInstructions,
        Self::Skills,
        Self::McpServers,
        Self::NativeAgentDefinitions,
        Self::Commands,
        Self::Hooks,
        Self::PathRules,
        Self::OutputStyles,
        Self::CommandPolicies,
    ];
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeResourceScope {
    User,
    Project,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeResourceKey {
    pub kind: RuntimeResourceKind,
    pub scope: RuntimeResourceScope,
    pub path: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeResourceNode {
    File,
    Directory,
    Symlink,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RuntimeResourceState {
    Present,
    Missing,
    Invalid { reason: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RuntimeResourceAccess {
    Writable,
    ReadOnly { reason: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeResourceEntry {
    pub key: RuntimeResourceKey,
    pub absolute_path: String,
    pub node: RuntimeResourceNode,
    pub revision: Option<String>,
    pub state: RuntimeResourceState,
    pub access: RuntimeResourceAccess,
    pub size: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RuntimeResourceSupport {
    Supported,
    Unsupported { reason: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeResourceCatalog {
    pub support: RuntimeResourceSupport,
    pub entries: Vec<RuntimeResourceEntry>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeResourceDocument {
    pub entry: RuntimeResourceEntry,
    #[serde(with = "crate::bytes")]
    pub bytes: Vec<u8>,
    pub executable: bool,
}
impl fmt::Debug for RuntimeResourceDocument {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RuntimeResourceDocument")
            .field("entry", &self.entry)
            .field("bytes", &"[redacted]")
            .field("executable", &self.executable)
            .finish()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "revision", rename_all = "camelCase")]
pub enum RuntimeResourceRevision {
    Missing,
    Match(String),
}

/// Portable command hooks. The agent interprets the matcher and the command.
/// Importing a definition never invokes a shell.
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandHook {
    pub event: String,
    pub matcher: Option<String>,
    pub command: String,
    #[serde(alias = "timeout_seconds")]
    #[cfg_attr(feature = "schemars", schemars(rename = "timeout_seconds"))]
    pub timeout_seconds: Option<u32>,
}

impl CommandHook {
    pub const EVENTS: [&'static str; 8] = [
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "UserPromptSubmit",
        "Stop",
        "SessionStart",
        "SessionEnd",
        "PreCompact",
    ];
    pub fn uses_matcher(event: &str) -> bool {
        matches!(event, "PreToolUse" | "PostToolUse" | "PermissionRequest")
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if !Self::EVENTS.contains(&self.event.as_str()) {
            return Err("不支持此 Hook 事件");
        }
        if self.command.trim().is_empty() || self.command.contains(char::from(0)) {
            return Err("请填写有效的 Hook 命令");
        }
        if self.matcher.is_some() && !Self::uses_matcher(&self.event) {
            return Err("仅工具调用和权限请求支持匹配工具名");
        }
        if self
            .matcher
            .as_ref()
            .is_some_and(|m| m.trim().is_empty() || m.contains(char::from(0)))
        {
            return Err("不匹配特定工具时请省略 matcher");
        }
        if self.timeout_seconds == Some(0) {
            return Err("Hook 超时必须大于零");
        }
        Ok(())
    }
}
