use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationActivityFact {
    pub context_runtime_id: String,
    pub conversation_id: String,
    /// The activity phase of this conversation's own turn or work observation.
    /// Aggregate list state is carried by the boolean facts below instead.
    pub run_state: crate::conversation::RunState,
    /// Identity of the parent that owns a child work item. Clients must not use
    /// this to derive grouping; the aggregate facts are already merged here.
    pub parent_conversation_id: Option<String>,
    pub needs_attention: bool,
    pub attention_count: u32,
    pub native_only_attention_count: u32,
    pub running: bool,
    pub own_running: bool,
    pub background_running: bool,
    pub blocks_idle_submission: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub stop_target: Option<String>,
    pub can_stop_background: bool,
    pub resumable: bool,
    #[uniffi(default = false)]
    pub background_tasks_running: bool,
    #[uniffi(default = false)]
    pub subagents_running: bool,
    #[uniffi(default = false)]
    pub background_kind_unknown: bool,
}

impl ConversationActivityFact {
    pub fn inactive(context_runtime_id: String, conversation_id: String) -> Self {
        Self {
            context_runtime_id,
            conversation_id,
            run_state: crate::conversation::RunState::Idle,
            parent_conversation_id: None,
            needs_attention: false,
            attention_count: 0,
            native_only_attention_count: 0,
            running: false,
            own_running: false,
            background_running: false,
            blocks_idle_submission: false,
            stop_target: None,
            can_stop_background: false,
            resumable: false,
            background_tasks_running: false,
            subagents_running: false,
            background_kind_unknown: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct FinishedTurn {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub failure_id: Option<String>,
    #[serde(default)]
    pub silent: bool,
    pub sequence: u64,
    pub context_runtime_id: String,
    pub conversation_id: String,
    pub outcome: TurnOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SideChatActivity {
    pub parent_conversation_id: String,
    pub side_chat_id: String,
    pub choice: crate::TurnChoice,
    pub runtime_id: String,
    pub unread: bool,
    #[serde(default)]
    #[uniffi(default = "")]
    pub first_question: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationActivity {
    #[serde(default)]
    #[uniffi(default = [])]
    pub side_chats: Vec<SideChatActivity>,
    pub sessions: Vec<ConversationActivityFact>,
    pub finished: Vec<FinishedTurn>,
    pub cursor: u64,
}
