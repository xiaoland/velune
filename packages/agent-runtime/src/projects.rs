use crate::conversation::ConversationSummary;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CohubSpaceRuntime {
    Cloud,
    Local {
        connected: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        harnesses: Option<Vec<String>>,
        runtime_id: String,
        #[serde(default)]
        approval_modes: BTreeMap<String, Vec<String>>,
    },
    Unavailable {
        reason: CohubSpaceRuntimeReadFailure,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CohubSpaceRuntimeReadFailure {
    AccessDenied,
    ReadFailed,
    InvalidResponse,
    Unsupported,
}

impl CohubSpaceRuntimeReadFailure {
    pub const PHASE: &str = "cohub_space_runtime_read";
    pub const CODE_PREFIX: &str = "cohub_capabilities_space_";

    pub fn code(self) -> &'static str {
        match self {
            Self::AccessDenied => "cohub_capabilities_space_access_denied",
            Self::ReadFailed => "cohub_capabilities_space_read_failed",
            Self::InvalidResponse => "cohub_capabilities_space_invalid_response",
            Self::Unsupported => "cohub_capabilities_space_read_unsupported",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::AccessDenied => "Cohub 拒绝读取此 Space 的运行时，请检查 Space 的访问权限",
            Self::ReadFailed => "读取 Cohub Space 的运行时失败，请刷新后重试",
            Self::InvalidResponse => "Cohub 返回了无效的 Space 运行时信息，请刷新后重试",
            Self::Unsupported => "Cohub SDK 无法读取 Space 运行时信息",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum NativeProjectKind {
    #[default]
    Codex,
    CohubSpace {
        #[serde(default)]
        slug: Option<String>,
        #[serde(default)]
        is_default: bool,
        #[serde(default)]
        runtime: Option<CohubSpaceRuntime>,
    },
}

impl NativeProjectKind {
    pub fn requires_local_roots(&self) -> bool {
        matches!(self, Self::Codex)
    }

    pub fn editable_folders(&self) -> bool {
        matches!(self, Self::Codex)
    }

    pub fn is_default_space(&self) -> bool {
        matches!(
            self,
            Self::CohubSpace {
                is_default: true,
                ..
            }
        )
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct NativeProject {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub roots: Vec<ProjectRoot>,
    #[serde(default)]
    pub kind: NativeProjectKind,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct ProjectRoot {
    pub path: String,
}

pub struct ProjectListing {
    pub cohub_account: Option<CohubProjectAccount>,
    pub projects: Vec<NativeProject>,
    pub assignments: BTreeMap<String, String>,
    pub conversations: Vec<ConversationSummary>,
    pub default_project_id: Option<String>,
    pub active_conversation_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CohubProjectAccount {
    pub id: String,
    pub space_ids: std::collections::BTreeSet<String>,
}
