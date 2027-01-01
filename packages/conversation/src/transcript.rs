use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptTurn {
    pub id: String,
    pub user_message_id: String,
    pub segments: Vec<TranscriptSegment>,
    pub duration_ms: Option<u64>,
    pub is_running: bool,
    #[serde(default)]
    pub can_fork: bool,
    #[serde(default)]
    #[uniffi(default = None)]
    pub outcome: Option<TurnOutcome>,
    #[serde(default)]
    pub settings: Option<TurnSettings>,
    #[serde(default)]
    pub usage: Option<TurnUsage>,
}

impl TranscriptTurn {
    pub fn last_reply(&self) -> Option<&TranscriptBlockRange> {
        self.segments
            .iter()
            .rev()
            .find_map(|segment| segment.reply.as_ref())
    }
}

/// A stretch of work followed by its visible answer, if one exists.
/// The id is anchored to the preceding answer (or the user input).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSegment {
    pub id: String,
    pub work_message_ids: Vec<String>,
    pub work_steps: Vec<TranscriptWorkStep>,
    pub work_status: Vec<TranscriptSummaryPart>,
    pub live: Option<TranscriptLive>,
    pub reply: Option<TranscriptBlockRange>,
    pub is_running: bool,
    pub shows_turn_details: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TranscriptLive {
    /// The provider has not yet supplied evidence for a more specific phase.
    Awaiting,
    /// One or more tool calls are in flight or queued for execution.
    ToolCalls,
    /// Work is paused for the user to decide an approval request.
    Approval,
    /// The provider is streaming the reasoning step with this id.
    Step { id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TranscriptWorkStep {
    Blocks { range: TranscriptBlockRange },
    ToolGroup { group: TranscriptToolGroup },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptBlockRange {
    pub id: String,
    pub message_id: String,
    pub start: u32,
    pub end: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptSummaryPart {
    pub template: String,
    pub args: Vec<String>,
}

impl TranscriptSummaryPart {
    pub fn new(template: &str, args: impl IntoIterator<Item = String>) -> Self {
        Self {
            template: template.into(),
            args: args.into_iter().collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptToolGroup {
    pub id: String,
    pub calls: Vec<TranscriptBlockRange>,
    pub summary: Vec<TranscriptSummaryPart>,
    pub active_title: Option<String>,
    /// Ranges of calls actively executing, excluding queued calls and approvals.
    #[serde(default)]
    #[uniffi(default = [])]
    pub active_call_ids: Vec<String>,
    pub failed: u32,
    pub declined: u32,
    pub waiting_approval: u32,
    pub interrupted: u32,
    pub edits: Vec<TranscriptToolEdit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptToolEdit {
    pub call: TranscriptBlockRange,
    pub paths: Vec<String>,
    pub has_diff: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct MessageIdentityConfirmation {
    pub previous_id: String,
    pub current_id: String,
}

/// Follow confirmation chains without guessing when a message has no confirmation.
pub fn confirmed_message_id<'a>(
    id: &'a str,
    confirmations: &'a [MessageIdentityConfirmation],
) -> &'a str {
    let mut current = id;
    for _ in 0..confirmations.len() {
        let Some(next) = confirmations
            .iter()
            .find(|pair| pair.previous_id == current)
        else {
            return current;
        };
        if next.current_id == current {
            return current;
        }
        current = &next.current_id;
    }
    if confirmations
        .iter()
        .any(|pair| pair.previous_id == current && pair.current_id != current)
    {
        id
    } else {
        current
    }
}

#[uniffi::export]
pub fn resolve_message_identity(
    message_id: String,
    confirmations: Vec<MessageIdentityConfirmation>,
) -> String {
    confirmed_message_id(&message_id, &confirmations).to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TranscriptItem {
    Message { id: String, message_id: String },
    Work { turn_id: String, segment_id: String },
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptOutlineEntry {
    pub id: String,
    pub message_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptMessageIdentity {
    pub id: String,
    pub message_id: String,
}
