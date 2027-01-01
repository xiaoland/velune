use super::*;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnSettings {
    #[uniffi(default = None)]
    pub runtime_id: Option<String>,
    #[uniffi(default = None)]
    pub model: Option<String>,
    #[uniffi(default = None)]
    pub effort: Option<String>,
    #[uniffi(default = None)]
    pub permission_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub model_selection: Option<ModelSelection>,
    /// Provider observed in the native record, independent of its display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub model_provider: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ModelSelection {
    Managed {
        model_record_key: String,
    },
    Native {
        provider_id: Option<String>,
        model_id: String,
    },
}

impl ModelSelection {
    /// Stable catalog identifier, independent of the display label.
    pub fn catalog_id(&self) -> &str {
        match self {
            Self::Managed { model_record_key } => model_record_key,
            Self::Native { model_id, .. } => model_id,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AutoCompactionSetting {
    Codex {
        token_limit: u32,
    },
    Claude {
        window_tokens: u32,
    },
    Pi {
        reserve_tokens: u32,
    },
    DeepSeek {
        threshold_percent: u8,
    },
    Acp {
        option_id: String,
        value: acp_config::AcpConfigValue,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelAutoCompaction {
    pub model: ModelSelection,
    pub setting: AutoCompactionSetting,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SettingOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExecutableDiscovery {
    pub command: String,
    pub minimum_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SettingField {
    pub key: String,
    pub label: String,
    pub kind: SettingKind,
    pub required: bool,
    pub value: String,
    pub options: Vec<SettingOption>,
    pub help: Option<String>,
    #[uniffi(default = None)]
    pub executable_discovery: Option<ExecutableDiscovery>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum SettingKind {
    Text,
    FilePath,
    DirectoryPath,
    Choice,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SettingAction {
    pub id: String,
    pub label: String,
}
