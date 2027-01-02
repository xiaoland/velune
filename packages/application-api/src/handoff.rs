use crate::NextTurnInput;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum HandoffRequirements {
    Checking {
        request_id: String,
    },
    Ready,
    PortableSummaryRequired {
        summary_basis: Box<NextTurnInput>,
        model_observation: crate::RuntimeModelCatalog,
        default_model_issue: Option<String>,
    },
    Failed {
        code: String,
        detail: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HandoffSummaryStart {
    pub work_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QueuedHandoffSummaryStart {
    pub work_id: String,
    pub queued_message_id: String,
    pub result: crate::SnapshotResult,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum HandoffSummaryStatus {
    Running,
    Cancelling,
    Ready { prepared_token: String },
    Failed { code: String, detail: String },
    Cancelled,
}
