use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, uniffi::Enum,
)]
#[uniffi::export(Display)]
pub enum RuntimeKind {
    #[serde(rename = "pi-1.0")]
    Pi,
    #[serde(rename = "codex-0.166")]
    Codex166,
    #[serde(rename = "claude-code-2.1")]
    ClaudeCode,
    #[serde(rename = "dsh-acp-0.2")]
    DeepSeek,
    #[serde(rename = "acp-v1")]
    Acp,
    #[serde(rename = "cohub-10")]
    Cohub,
    #[serde(rename = "devin-acp")]
    Devin,
}

pub const PI_THINKING_LEVELS: [&str; 7] =
    ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
pub const CLAUDE_EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

impl RuntimeKind {
    pub const ALL: [Self; 7] = [
        Self::Acp,
        Self::ClaudeCode,
        Self::Pi,
        Self::Codex166,
        Self::DeepSeek,
        Self::Devin,
        Self::Cohub,
    ];

    pub fn accepts_effort(self, effort: &str) -> bool {
        match self {
            Self::Codex166 | Self::Cohub | Self::Devin => {
                !effort.trim().is_empty() && !effort.chars().any(char::is_control)
            }
            Self::ClaudeCode => CLAUDE_EFFORT_LEVELS.contains(&effort),
            Self::Pi => PI_THINKING_LEVELS.contains(&effort),
            Self::DeepSeek | Self::Acp => false,
        }
    }

    pub fn uses_acp_client(self) -> bool {
        matches!(self, Self::Acp | Self::Devin)
    }

    pub fn executable_command(self) -> Option<&'static str> {
        match self {
            Self::Codex166 => Some("codex"),
            Self::ClaudeCode => Some("claude"),
            Self::Devin => Some("devin"),
            Self::Pi => Some("pi"),
            Self::DeepSeek => Some("dsh"),
            Self::Cohub | Self::Acp => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Devin => "devin-acp",
            Self::Pi => "pi-1.0",
            Self::Codex166 => "codex-0.166",
            Self::ClaudeCode => "claude-code-2.1",
            Self::DeepSeek => "dsh-acp-0.2",
            Self::Acp => "acp-v1",
            Self::Cohub => "cohub-10",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeModelProvider {
    Required,
    Optional,
    Absent,
}

impl NativeModelProvider {
    pub fn accepts(self, provider_id: Option<&str>) -> bool {
        match self {
            Self::Required => provider_id.is_some(),
            Self::Optional => true,
            Self::Absent => provider_id.is_none(),
        }
    }
}

impl RuntimeKind {
    pub fn native_model_provider(self) -> NativeModelProvider {
        match self {
            Self::Pi | Self::DeepSeek => NativeModelProvider::Required,
            Self::Codex166 | Self::Cohub => NativeModelProvider::Optional,
            Self::ClaudeCode | Self::Acp | Self::Devin => NativeModelProvider::Absent,
        }
    }

    pub fn runs_on_node(self) -> bool {
        match self {
            Self::Pi | Self::Codex166 | Self::DeepSeek | Self::Cohub => true,
            Self::ClaudeCode | Self::Acp | Self::Devin => false,
        }
    }
}

impl std::fmt::Display for RuntimeKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.id())
    }
}

#[cfg(test)]
mod tests {
    use super::{NativeModelProvider, RuntimeKind};
    use serde::Deserialize;

    #[test]
    fn unsupported_adapter_identifier_is_rejected_by_wire_decode() {
        let retired =
            serde::de::value::StrDeserializer::<serde::de::value::Error>::new("codex-0.159");
        assert!(RuntimeKind::deserialize(retired).is_err());
    }

    #[test]
    fn contract_capabilities_cover_every_kind() {
        use NativeModelProvider::*;
        let table =
            RuntimeKind::ALL.map(|kind| (kind, kind.native_model_provider(), kind.runs_on_node()));
        assert_eq!(
            table,
            [
                (RuntimeKind::Acp, Absent, false),
                (RuntimeKind::ClaudeCode, Absent, false),
                (RuntimeKind::Pi, Required, true),
                (RuntimeKind::Codex166, Optional, true),
                (RuntimeKind::DeepSeek, Required, true),
                (RuntimeKind::Devin, Absent, false),
                (RuntimeKind::Cohub, Optional, true),
            ]
        );
    }
}
