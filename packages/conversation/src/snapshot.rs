use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSnapshot {
    pub revision: u64,
    pub conversation: ConversationSummary,
    pub context_runtime_id: String,
    pub resource_id: Option<String>,
    pub model_record_key: Option<String>,
    pub run_state: RunState,
    pub messages: Vec<Message>,
    #[serde(default)]
    pub work_notification_ids: Vec<String>,
    #[serde(default)]
    pub retained_reply_ids: Vec<String>,
    #[serde(default)]
    pub executions: Executions,
    #[serde(default)]
    pub transcript_turns: Vec<TranscriptTurn>,
    pub transcript_items: Vec<TranscriptItem>,
    pub transcript_outline: Vec<TranscriptOutlineEntry>,
    pub transcript_message_identities: Vec<TranscriptMessageIdentity>,
    #[serde(default)]
    pub message_identity_confirmations: Vec<MessageIdentityConfirmation>,
    #[serde(default)]
    pub pending_interactions: Vec<RuntimeInteraction>,
    pub actions: ConversationActions,
    #[serde(default)]
    pub follow_up: FollowUp,
    #[serde(default)]
    pub sub_agents: Vec<SubAgent>,
    #[serde(default)]
    pub collaborators: Vec<Collaborator>,
}

/// A native execution fully accounted for by this snapshot. A run without
/// a visible message can still be the predecessor of an edit.
pub struct NativeExecution<'a> {
    pub record: &'a ExecutionRecord,
    pub active: bool,
    pub first_user: Option<&'a Message>,
    pub last_user: Option<&'a Message>,
    pub last_visible: Option<usize>,
}

/// An execution ending at a particular user's reading segment. Earlier
/// inputs consumed by the same execution do not own a separate result.
pub struct ExecutionEnd<'a> {
    pub record: &'a ExecutionRecord,
    pub last_visible: usize,
}

impl ConversationSnapshot {
    /// Keep one position per execution. A gap cannot be a replay boundary,
    /// and the next input must not silently rewind over it.
    pub fn native_executions(&self) -> impl Iterator<Item = Option<NativeExecution<'_>>> {
        let positions: std::collections::HashMap<_, _> = self
            .messages
            .iter()
            .enumerate()
            .map(|(i, m)| (m.id.as_str(), i))
            .collect();
        let active = self.executions.current.as_ref().filter(|a| !a.ended);
        self.executions.records.iter().map(move |record| {
            if record.membership != ExecutionMembership::Native {
                return None;
            }
            let mut first = None;
            let mut last = None;
            let mut last_visible = None;
            for id in &record.message_ids {
                let &index = positions.get(id.as_str())?;
                last_visible = last_visible.max(Some(index));
                if self.messages[index].role == MessageRole::User {
                    if first.is_none_or(|previous| index < previous) {
                        first = Some(index);
                    }
                    last = last.max(Some(index));
                }
            }
            Some(NativeExecution {
                record,
                active: active.is_some_and(|a| a.execution_id == record.id),
                first_user: first.map(|index| &self.messages[index]),
                last_user: last.map(|index| &self.messages[index]),
                last_visible,
            })
        })
    }

    /// Map the last input of each inactive, fully visible user execution to
    /// its record. A runtime may need additional evidence to copy it, such as
    /// a journal entry in [`ExecutionRecord::replay_through`].
    pub fn execution_ends(&self) -> std::collections::HashMap<&str, ExecutionEnd<'_>> {
        self.native_executions()
            .flatten()
            .filter(|work| !work.active && work.record.kind == ExecutionKind::UserTurn)
            .filter_map(|work| {
                Some((
                    work.last_user?.id.as_str(),
                    ExecutionEnd {
                        record: work.record,
                        last_visible: work.last_visible?,
                    },
                ))
            })
            .collect()
    }

    /// The displayed operation and its phase. A resumed execution has a new
    /// activity even when it retains the previous transcript turn.
    pub fn stop_target(&self) -> Option<String> {
        if !self.actions.can_cancel {
            return None;
        }
        let phase = if self.run_state == RunState::Stopping {
            "force"
        } else {
            "stop"
        };
        if let Some(work) = &self.follow_up.context_preparation
            && (work.is_preparing || work.is_dispatching)
        {
            return Some(format!("observed:{phase}:work:{}", work.work_id));
        }
        if let Some(activity) = &self.executions.current
            && !activity.ended
        {
            return Some(format!("observed:{phase}:activity:{}", activity.id));
        }
        self.transcript_turns
            .iter()
            .rfind(|turn| turn.is_running)
            .map(|turn| format!("observed:{phase}:turn:{}", turn.id))
            .or_else(|| {
                let operation = self.follow_up.queue.first()?.operation_id.as_deref()?;
                Some(format!("observed:{phase}:queue:{operation}"))
            })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct Collaborator {
    pub conversation_id: String,
    pub title: String,
    pub runtime_name: Option<String>,
    pub contacted: bool,
    pub contacted_by: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SubAgent {
    pub conversation_id: String,
    pub title: String,
    pub failed: bool,
}
