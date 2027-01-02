use super::{ComposerContextKey, LocalConversation};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ComposerDraftSource {
    Retained,
    Codex,
    SubmissionUnknown,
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
    pub context: Option<ComposerContextKey>,
    pub source: ComposerDraftSource,
    pub conversation_id: Option<String>,
    pub conversation_title: Option<String>,
    pub summary: String,
    pub updated_at_unix_ms: i64,
    pub action: ComposerDraftAction,
}

impl ComposerContextKey {
    pub fn includes_draft_from(&self, origin: Option<&Self>) -> bool {
        // Every unsent conversation shares one list: a draft scoped to a single
        // tab would become unreachable once that tab closes.
        match origin {
            Some(origin) if !origin.is_new_conversation() => origin == self,
            _ => self.is_new_conversation(),
        }
    }

    fn is_new_conversation(&self) -> bool {
        matches!(self, Self::NewConversation)
            || LocalConversation::of(self.conversation_id()) == Some(LocalConversation::Draft)
    }
}

#[uniffi::export]
pub fn composer_drafts_for_context(
    drafts: Vec<ComposerDraftEntry>,
    context: ComposerContextKey,
    active_input_id: Option<String>,
) -> Vec<ComposerDraftEntry> {
    drafts
        .into_iter()
        .filter(|entry| {
            context.includes_draft_from(entry.context.as_ref())
                && !(entry.source == ComposerDraftSource::Codex
                    && active_input_id.as_deref() == Some(entry.input_id.as_str()))
        })
        .collect()
}
