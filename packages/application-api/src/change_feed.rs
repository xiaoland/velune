use serde::{Deserialize, Serialize};

use crate::{SnapshotUpdate, TranscriptCursor};

pub const MAX_CHANGE_WAIT_MS: u32 = 2_500;
pub const MAX_WATCHED_CONVERSATIONS: usize = 8;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, uniffi::Enum,
)]
#[serde(rename_all = "camelCase")]
pub enum DataTopic {
    QuotaAlerts,
    ProviderQuota,
    ProviderBilling,
    ProviderAccount,
    BackgroundTasks,
    BackgroundOutput,
    ScheduledTasks,
    /// A runtime's model list or observed model associations changed.
    RuntimeModels,
    /// Some conversation's state, usage, model or native record moved, so a shown
    /// session info is stale. Clients read `ReadSessionInfo` again for the one they show.
    SessionInfo,
    /// 资源库的模板、绑定或装配规则变了。
    ResourceLibrary,
    ProjectLibrary,
    /// A sub-agent's streamed step, tokens or blocking question moved. Clients
    /// read `ReadAgentRows` again for the conversation they show.
    AgentRows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DataCursor {
    pub topic: DataTopic,
    pub cursor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationWatch {
    pub runtime_id: String,
    pub conversation_id: String,
    pub since: TranscriptCursor,
    /// Last observation state accepted by this reader, independent of transcript delivery.
    #[serde(default)]
    #[uniffi(default = 0)]
    pub observation_cursor: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationChange {
    pub runtime_id: String,
    pub conversation_id: String,
    pub since: TranscriptCursor,
    pub update: SnapshotUpdate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub observation: Option<ConversationObservation>,
}

/// A changed observation status. A failure leaves the last successful transcript readable.
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationObservation {
    pub cursor: u64,
    pub failure: Option<crate::failure::ApplicationFailure>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChangeNotice {
    pub list: u64,
    pub composer: u64,
    pub conversations: Vec<ConversationChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<DataCursor>,
}
