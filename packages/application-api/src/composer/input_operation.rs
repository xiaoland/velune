use super::*;

#[derive(Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "operation",
    content = "parameters",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ComposerInputOperation {
    Read {
        since_revision: Option<u64>,
    },
    Ensure {
        context: ComposerContextKey,
        input_id: String,
        seed: ComposerInputContent,
    },
    Save {
        input_id: String,
        expected_revision: Option<u64>,
        content: ComposerInputContent,
    },
    RetainDraft {
        context: ComposerContextKey,
        input_id: String,
        content: ComposerInputContent,
        outcome_unknown: bool,
    },
    EnsureTarget {
        context: ComposerContextKey,
        seed: ComposerTargetChoices,
    },
    SaveTarget {
        context: ComposerContextKey,
        expected_revision: Option<u64>,
        choices: ComposerTargetChoices,
    },
    Bind {
        context: ComposerContextKey,
        input_id: String,
        expected_revision: Option<u64>,
    },
    SelectDraft {
        context: ComposerContextKey,
        input_id: String,
    },
    Promote {
        input_id: String,
        owner_id: String,
        conversation_id: String,
        runtime_id: String,
    },
    PromoteWithTarget {
        promotion: ComposerPromotion,
    },
    DiscardDraft {
        context: ComposerContextKey,
        input_id: String,
        expected_binding_revision: Option<u64>,
        expected_input_revision: Option<u64>,
    },
    Forget {
        context: ComposerContextKey,
    },
    RegisterSubmission {
        registration: ComposerSubmissionRegistration,
    },
    RegisterEditSubmission {
        submission_id: String,
        context: ComposerContextKey,
        content: ComposerInputContent,
    },
    /// A side chat question has no shared draft: its client keeps the text, and only the
    /// delivery outcome is recorded.
    RegisterSideChatSubmission {
        submission_id: String,
        side_chat_id: String,
    },
    BeginSubmission {
        submission_id: String,
    },
    ResolveSubmission {
        submission_id: String,
        status: ComposerSubmissionStatus,
        conversation_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[uniffi(default = None)]
        queued: Option<bool>,
    },
    QuerySubmission {
        submission_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[uniffi(default = None)]
        original: Option<ComposerSubmissionRegistration>,
    },
    DiscardSubmission {
        submission_id: String,
    },
}
