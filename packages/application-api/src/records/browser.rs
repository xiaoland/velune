use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum IndexedDirectory {
    Complete {
        snapshot: ConfigurationSnapshot,
    },
    Partial {
        snapshot: ConfigurationSnapshot,
        gaps: Vec<HistoryGap>,
    },
    Unknown {
        gaps: Vec<HistoryGap>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HistoryGap {
    ScanPending { runtime_id: String },
    SummariesPending { runtime_id: String },
    HistoryUnavailable { diagnostic: Box<HistoryFailure> },
    ArchivedView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum AgentUriUnavailableReason {
    LinkedConversation,
    SideChat,
    UnsupportedRuntime,
    MissingNativeId,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ListedConversation {
    pub conversation: ConversationSummary,
    #[serde(rename = "nativeID")]
    pub native_id: String,
    pub agents_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub agent_uri_unavailable: Option<AgentUriUnavailableReason>,
    pub pinned: bool,
    pub unread: bool,
    pub archived: bool,
    pub project: Option<String>,
    /// Active means the conversation's own turn is running. Background work
    /// does not hide its read state or disable the read-state menu.
    #[serde(default)]
    pub status: ConversationActivityStatus,
    #[serde(default)]
    #[uniffi(default = None)]
    pub worktree_label: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub worktree_branch: Option<String>,
    pub moved: bool,
    pub failed: bool,
    pub group: Option<ConversationGroupKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub positions: Option<crate::ConversationPositions>,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ConversationActivityStatus {
    Active,
    Unread,
    #[default]
    Read,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationGroup {
    pub key: ConversationGroupKey,
    pub name: Option<String>,
    pub total: u32,
    pub loaded: u32,
    pub latest_activity_unix_ms: Option<i64>,
    pub collapsed: bool,
    #[serde(default)]
    #[uniffi(default = None)]
    pub signals: Option<ConversationGroupSignals>,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", default)]
pub struct ConversationGroupSignals {
    pub waiting: u32,
    pub running: u32,
    pub failed: u32,
    pub unread: u32,
    /// Rows running only background work.
    #[uniffi(default = 0)]
    pub background_running: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationProject {
    pub path: String,
    pub primary_folder: Option<String>,
    pub native_runtime_id: Option<String>,
    pub name: Option<String>,
    pub folders: Vec<String>,
    pub worktrees: Vec<String>,
    pub latest_activity_unix_ms: Option<i64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct WorkingDirectoryProject {
    pub project: String,
    pub name: String,
    #[serde(default)]
    pub can_select_project: bool,
    pub directories: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSearch {
    pub conversations: Vec<ListedConversation>,
    pub groups: Vec<ConversationGroup>,
    pub coverage: SearchCoverage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum SearchScope {
    Active,
    Archived,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SearchPending {
    pub runtime_id: String,
    pub stage: HistoryReadStage,
    /// The candidate IDs, when enumeration has established them.
    pub conversation_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SearchCoverage {
    Complete {
        scope: SearchScope,
    },
    Partial {
        scope: SearchScope,
        failures: Vec<HistoryFailure>,
        pending: Vec<SearchPending>,
    },
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationBrowserLimits {
    pub page: u32,
    pub total: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
pub struct ConversationReference {
    #[serde(rename = "runtimeInstanceID")]
    pub runtime_id: String,
    #[serde(rename = "conversationID")]
    pub conversation_id: String,
    #[serde(default)]
    pub native_read_state: Option<velune_conversation::NativeReadState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub displayed_activity_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub displayed_content_version: Option<velune_conversation::ContentVersion>,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", tag = "operation")]
pub enum ConversationOrganizationChange {
    Pin,
    Unpin,
    Archive,
    Unarchive,
    /// The user asserts the conversation is read; also settles a pending failure.
    MarkRead,
    /// The result tail reached the screen; read without settling the failure.
    /// `viewing_ms` is how long this visit to the conversation has lasted, so the
    /// host can tell a visit that began before the user marked it unread.
    NoteDisplayed {
        viewing_ms: u64,
    },
    MarkUnread,
    MoveToProject {
        path: Option<String>,
    },
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, uniffi::Enum,
)]
#[serde(rename_all = "camelCase")]
pub enum HistoryReadStage {
    Index,
    Summary,
    Archive,
    LinkedSegment,
    Lookup,
}

impl HistoryReadStage {
    pub fn phase(self) -> &'static str {
        match self {
            Self::Index => "history_index",
            Self::Summary => "history_summary",
            Self::Archive => "history_archive",
            Self::LinkedSegment => "history_linked_segment",
            Self::Lookup => "history_lookup",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HistoryFailure {
    pub runtime_id: String,
    pub stage: HistoryReadStage,
    pub conversation_id: Option<String>,
    pub failure: crate::Failure,
    pub health: Option<crate::HarnessExecutableHealth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub user_facing: Option<crate::UserFacing>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AgentUriResolution {
    pub conversations: Vec<ListedConversation>,
    pub failures: Vec<HistoryFailure>,
}
