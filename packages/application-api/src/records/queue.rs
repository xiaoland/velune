#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum SendQueueOperation {
    #[serde(rename_all = "camelCase")]
    Add {
        source_runtime_id: String,
        target_runtime_id: String,
        selection: Option<crate::ModelSelection>,
        turn: crate::ComposedTurn,
    },
    Edit {
        id: String,
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Replace {
        id: String,
        expected_revision: u64,
        target_runtime_id: String,
        selection: Option<crate::ModelSelection>,
        retained_attachments: Vec<u32>,
        turn: crate::ComposedTurn,
    },
    #[serde(rename_all = "camelCase")]
    Remove {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    Withdraw {
        id: String,
        expected_revision: u64,
    },
    #[serde(rename_all = "camelCase")]
    Move {
        id: String,
        index: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
    },
    Resume,
    #[serde(rename_all = "camelCase")]
    Steer {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_revision: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    RetryUnknown {
        id: String,
        operation_id: String,
    },
    #[serde(rename_all = "camelCase")]
    DiscardUnknown {
        id: String,
        operation_id: String,
    },
}
