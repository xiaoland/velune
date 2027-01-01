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
}
