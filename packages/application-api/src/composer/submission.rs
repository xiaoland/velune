use crate::{ComposerContextKey, ComposerInputContent};
use serde::{Deserialize, Serialize};

/// The host owns this state. Registered and dispatching are provisional and
/// must never make the original input available for automatic retransmission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ComposerSubmissionStatus {
    Registered,
    Dispatching,
    Accepted,
    NotSent,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ComposerSubmissionRegistration {
    pub submission_id: String,
    pub context: ComposerContextKey,
    pub input_id: String,
    pub expected_revision: u64,
    pub content: ComposerInputContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposerSubmissionReceipt {
    pub submission_id: String,
    pub status: ComposerSubmissionStatus,
    pub conversation_id: Option<String>,
    pub retained_input_id: Option<String>,
}

/// Compose the ID before any network or disk operation. The timestamp bounds
/// terminal receipts while preventing expired requests from being dispatched.
#[uniffi::export]
pub fn composer_submission_id(nonce: String) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    format!("submission:{now}:{nonce}")
}
