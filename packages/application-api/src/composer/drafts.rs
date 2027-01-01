use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ComposerDraftSource {
    Retained,
    Codex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ComposerDraftAction {
    BindInput {
        input_id: String,
    },
    OpenConversation {
        runtime_id: String,
        conversation_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerDraftEntry {
    pub input_id: String,
    pub source: ComposerDraftSource,
    pub conversation_id: Option<String>,
    pub conversation_title: Option<String>,
    pub summary: String,
    pub updated_at_unix_ms: i64,
    pub action: ComposerDraftAction,
}
