use crate::{InteractionKind, MessageBlock};

/// What a running sub-agent is doing, as its parent's connected runtime
/// streams it. Anything the runtime did not report stays `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubAgentLive {
    pub conversation_id: String,
    /// Confirmed direct parent, independent of the connection hosting this agent.
    pub parent_conversation_id: Option<String>,
    /// The launch description and time, known before any history is written.
    pub title: Option<String>,
    pub started_at_unix_ms: Option<i64>,
    /// The latest tool call, thought or runtime description.
    pub step: Option<MessageBlock>,
    pub total_tokens: Option<u64>,
    /// The approval or question it is blocked on.
    pub waiting: Option<InteractionKind>,
}
