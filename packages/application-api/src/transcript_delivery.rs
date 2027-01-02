use crate::AgentUriUnavailableReason;
use serde::{Deserialize, Serialize};
use velune_conversation::{
    ConversationActions, ConversationSummary, MessageDelivery, MessageIdentityConfirmation,
    MessageRole, RateLimit, RunState, RuntimeInteraction, ToolState, TranscriptItem,
    TranscriptMessageIdentity, TranscriptOutlineEntry, TranscriptTurn,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptCursor {
    pub generation: u64,
    pub sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TranscriptDeliveryPosition {
    pub context_runtime_id: String,
    pub conversation_id: String,
    pub cursor: TranscriptCursor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TranscriptDeliveryDisposition {
    Replace,
    ApplyDelta,
    Ignore,
    ReadFull,
}

#[uniffi::export]
pub fn classify_transcript_delivery(
    installed: Option<TranscriptDeliveryPosition>,
    incoming: TranscriptDeliveryPosition,
    delta_base: Option<TranscriptCursor>,
    request_is_current: bool,
) -> TranscriptDeliveryDisposition {
    use TranscriptDeliveryDisposition::{ApplyDelta, Ignore, ReadFull, Replace};
    let current = installed
        .filter(|position| {
            position.context_runtime_id == incoming.context_runtime_id
                && position.conversation_id == incoming.conversation_id
                && position.cursor.generation == incoming.cursor.generation
        })
        .map(|position| position.cursor);
    let sequence = incoming.cursor.sequence;

    if let Some(base) = delta_base {
        return match current {
            Some(current) if sequence <= current.sequence => Ignore,
            Some(current) if current == base => ApplyDelta,
            _ => ReadFull,
        };
    }

    match current {
        Some(current) if sequence < current.sequence => Ignore,
        Some(current) if sequence > current.sequence => Replace,
        _ if request_is_current => Replace,
        _ => ReadFull,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MessagePayload {
    Inline { text: String },
    Deferred { bytes: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DeliveredBlock {
    Text {
        text: String,
    },
    Reasoning {
        summary: String,
        text: MessagePayload,
    },
    Tool {
        #[serde(rename = "toolID")]
        tool_id: Option<String>,
        title: String,
        state: ToolState,
        output: Option<MessagePayload>,
        #[serde(rename = "linkedConversationID")]
        linked_conversation_id: Option<String>,
    },
    Notice {
        text: String,
    },
    RuntimeFailure {
        failure: velune_conversation::RuntimeFailureKind,
        detail: String,
        retry: Option<velune_conversation::RuntimeRetry>,
    },
    ContextCompaction {
        text: String,
    },
    Image {
        media_type: Option<String>,
        source: DeliveredImageSource,
    },
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[uniffi(default = None)]
        bytes: Option<u64>,
    },
    AgentSender {
        #[serde(rename = "conversationID")]
        conversation_id: String,
        runtime_name: String,
        title: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DeliveredImageSource {
    Path { path: String },
    Data { data: MessagePayload },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct DeliveredMessage {
    pub stamp: u64,
    pub completed: bool,
    pub id: String,
    pub role: MessageRole,
    pub timestamp_unix_ms: Option<i64>,
    pub blocks: Vec<DeliveredBlock>,
    /// Absent once the runtime has acknowledged the input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub delivery: Option<MessageDelivery>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct DeliveredSnapshot {
    pub cursor: TranscriptCursor,
    pub base: Option<TranscriptCursor>,
    pub message_ids: Vec<String>,
    pub messages: Vec<DeliveredMessage>,
    pub conversation: ConversationSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub agents_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub agent_uri_unavailable: Option<AgentUriUnavailableReason>,
    pub context_runtime_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub can_read_working_changes: bool,
    pub resource_id: Option<String>,
    pub model_record_key: Option<String>,
    pub run_state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub stop_target: Option<String>,
    pub transcript_turns: Vec<TranscriptTurn>,
    pub usage: ConversationUsage,
    pub transcript_items: Vec<TranscriptItem>,
    pub transcript_outline: Vec<TranscriptOutlineEntry>,
    pub transcript_message_identities: Vec<TranscriptMessageIdentity>,
    pub message_identity_confirmations: Vec<MessageIdentityConfirmation>,
    pub pending_interactions: Vec<RuntimeInteraction>,
    pub actions: ConversationActions,
    pub follow_up: velune_conversation::FollowUp,
    pub sub_agents: Vec<velune_conversation::SubAgent>,
    pub collaborators: Vec<velune_conversation::Collaborator>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub older_cursor: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationHistoryPage {
    pub snapshot: DeliveredSnapshot,
    pub older_cursor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub composer_target_basis: Option<crate::ComposerTargetBasis>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPageMessageReference {
    pub id: String,
    pub stamp: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationUsage {
    #[uniffi(default = 0)]
    pub ended_turns: u32,
    #[uniffi(default = 0)]
    pub unrecorded_turns: u32,
    #[uniffi(default = None)]
    pub context_tokens: Option<u64>,
    #[uniffi(default = None)]
    pub context_window: Option<u64>,
    #[uniffi(default = None)]
    pub input_tokens: Option<u64>,
    #[uniffi(default = None)]
    pub cache_read_tokens: Option<u64>,
    #[uniffi(default = None)]
    pub output_tokens: Option<u64>,
    #[uniffi(default = None)]
    pub reasoning_tokens: Option<u64>,
    #[uniffi(default = None)]
    pub session_tokens: Option<u64>,
    #[serde(default)]
    #[uniffi(default = false)]
    pub cache_read_complete: bool,
    #[uniffi(default = None)]
    pub session_cost_micro_usd: Option<u64>,
    #[serde(default)]
    #[uniffi(default = false)]
    pub tokens_complete: bool,
    #[serde(default)]
    #[uniffi(default = false)]
    pub cost_complete: bool,
    #[uniffi(default = [])]
    pub rate_limits: Vec<RateLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub prompt_cache: Option<velune_conversation::PromptCache>,
}

impl ConversationUsage {
    pub fn of(turns: &[TranscriptTurn]) -> Self {
        let recorded = || turns.iter().filter_map(|turn| turn.usage.as_ref());
        let total = |count: fn(&velune_conversation::TurnUsage) -> Option<u64>| {
            recorded()
                .filter_map(count)
                .reduce(|a, b| a.saturating_add(b))
        };
        let latest = recorded().rev().find(|usage| {
            usage.context_model.is_some()
                || usage.context_tokens.is_some()
                || usage.context_window.is_some()
        });
        let input_tokens = total(velune_conversation::TurnUsage::inclusive_input);
        let cache_read_complete = recorded()
            .filter(|usage| usage.input_tokens.is_some() || usage.output_tokens.is_some())
            .all(|usage| usage.known_cache_read().is_some());
        let output_tokens = total(|usage| usage.output_tokens);
        let ended = || turns.iter().filter(|turn| !turn.is_running);
        let mut result = Self {
            ended_turns: ended().count() as u32,
            unrecorded_turns: ended().filter(|turn| turn.usage.is_none()).count() as u32,
            context_tokens: latest.and_then(|usage| usage.context_tokens),
            context_window: latest.and_then(|usage| usage.context_window),
            prompt_cache: latest.and_then(|usage| usage.prompt_cache),
            input_tokens,
            cache_read_tokens: total(velune_conversation::TurnUsage::known_cache_read),
            output_tokens,
            reasoning_tokens: total(|usage| usage.reasoning_tokens),
            session_tokens: None,
            cache_read_complete,
            session_cost_micro_usd: recorded()
                .rev()
                .find_map(|usage| usage.session_cost_micro_usd),
            tokens_complete: !turns.is_empty()
                && turns.iter().all(|turn| {
                    turn.usage.as_ref().is_some_and(|usage| {
                        usage.input_tokens.is_some() && usage.output_tokens.is_some()
                    })
                }),
            cost_complete: !turns.is_empty()
                && turns.iter().all(|turn| {
                    turn.usage
                        .as_ref()
                        .is_some_and(|usage| usage.session_cost_micro_usd.is_some())
                }),
            rate_limits: recorded()
                .rev()
                .map(|usage| &usage.rate_limits)
                .find(|limits| !limits.is_empty())
                .cloned()
                .unwrap_or_default(),
        };
        result.refresh_token_total();
        result
    }

    pub fn refresh_token_total(&mut self) {
        self.session_tokens = crate::token_display::token_total(
            self.input_tokens,
            self.output_tokens,
            self.complete_cache_read(),
        );
    }

    fn complete_cache_read(&self) -> Option<u64> {
        self.cache_read_tokens.filter(|_| self.cache_read_complete)
    }

    pub fn token_display(&self) -> Option<crate::TokenDisplay> {
        self.session_tokens.map(|total| crate::TokenDisplay {
            shown: crate::token_display::token_text(
                total,
                self.complete_cache_read(),
                self.tokens_complete,
            ),
            exact: total.to_string(),
        })
    }
}

#[uniffi::export]
pub fn conversation_token_display(usage: ConversationUsage) -> Option<crate::TokenDisplay> {
    usage.token_display()
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[allow(
    clippy::large_enum_variant,
    reason = "Snapshot changes carry the complete record in the generated bindings"
)]
pub enum SnapshotUpdate {
    Absent,
    Unchanged,
    Changed { snapshot: DeliveredSnapshot },
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_conversation::TurnUsage;

    #[test]
    fn a_message_with_a_sized_file_survives_a_tagged_envelope() {
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "kind")]
        enum Envelope {
            Changed { message: DeliveredMessage },
        }
        let sent = Envelope::Changed {
            message: DeliveredMessage {
                stamp: 1,
                delivery: None,
                completed: true,
                id: "message".into(),
                role: MessageRole::User,
                timestamp_unix_ms: None,
                blocks: vec![
                    DeliveredBlock::Text {
                        text: "range file".into(),
                    },
                    DeliveredBlock::File {
                        path: "/tmp/velune-range-check.bin".into(),
                        bytes: Some(3 * 1024 * 1024),
                    },
                ],
            },
        };
        let json = serde_json::to_string(&sent).unwrap();
        assert_eq!(serde_json::from_str::<Envelope>(&json).unwrap(), sent);
    }

    fn position(context: &str, generation: u64, sequence: u64) -> TranscriptDeliveryPosition {
        TranscriptDeliveryPosition {
            context_runtime_id: context.into(),
            conversation_id: "conversation".into(),
            cursor: TranscriptCursor {
                generation,
                sequence,
            },
        }
    }

    #[test]
    fn transcript_deltas_require_the_installed_base() {
        use TranscriptDeliveryDisposition::{ApplyDelta, Ignore, ReadFull};
        let first = position("context", 10, 1);
        let second = position("context", 10, 2);
        let third = position("context", 10, 3);
        let fourth = position("context", 10, 4);
        let classify = |installed, incoming, base| {
            classify_transcript_delivery(installed, incoming, Some(base), false)
        };
        assert_eq!(classify(Some(third.clone()), second, first.cursor), Ignore);
        assert_eq!(
            classify(Some(third.clone()), fourth.clone(), first.cursor),
            ReadFull
        );
        assert_eq!(
            classify(Some(third.clone()), fourth.clone(), third.cursor),
            ApplyDelta
        );
        assert_eq!(classify(None, fourth.clone(), third.cursor), ReadFull);
        let other = position("other", 10, 3);
        assert_eq!(classify(Some(other), fourth, third.cursor), ReadFull);
    }

    #[test]
    fn full_transcript_delivery_orders_one_context_and_generation() {
        use TranscriptDeliveryDisposition::{Ignore, ReadFull, Replace};
        let installed = position("context", 10, 3);
        let older = position("context", 10, 2);
        let newer = position("context", 10, 4);
        let restarted = position("context", 11, 1);
        let handoff = position("new-context", 12, 1);
        let classify = |incoming, current_request| {
            classify_transcript_delivery(Some(installed.clone()), incoming, None, current_request)
        };
        assert_eq!(classify(older, true), Ignore);
        assert_eq!(classify(newer, false), Replace);
        assert_eq!(classify(installed.clone(), false), ReadFull);
        assert_eq!(classify(installed.clone(), true), Replace);
        assert_eq!(classify(restarted.clone(), false), ReadFull);
        assert_eq!(classify(restarted, true), Replace);
        assert_eq!(classify(handoff.clone(), false), ReadFull);
        assert_eq!(classify(handoff, true), Replace);
    }

    fn turn(running: bool, usage: Option<TurnUsage>) -> TranscriptTurn {
        TranscriptTurn {
            id: String::new(),
            user_message_id: String::new(),
            segments: vec![velune_conversation::TranscriptSegment {
                is_running: false,
                shows_turn_details: true,
                id: "segment".into(),
                work_message_ids: Vec::new(),
                work_steps: Vec::new(),
                work_status: Vec::new(),
                live: None,
                reply: None,
            }],
            duration_ms: None,
            is_running: running,
            can_fork: false,
            outcome: None,
            settings: None,
            usage,
        }
    }

    #[test]
    fn mixed_cache_availability_keeps_the_inclusive_total() {
        let first = TurnUsage {
            input_tokens: Some(100),
            cache_read_tokens: Some(70),
            output_tokens: Some(10),
            ..Default::default()
        };
        let second = TurnUsage {
            input_tokens: Some(20),
            output_tokens: Some(5),
            ..Default::default()
        };
        let usage = ConversationUsage::of(&[turn(false, Some(first)), turn(false, Some(second))]);
        assert_eq!(usage.session_tokens, Some(135));
        assert!(!usage.cache_read_complete);
        assert_eq!(
            usage.token_display().unwrap().shown.template,
            "{0}（含缓存）"
        );
    }

    #[test]
    fn usage_sums_recorded_counts_and_keeps_latest_reports() {
        let limit = RateLimit {
            window_minutes: Some(300),
            used_percent: 40,
            resets_at_unix_ms: None,
        };
        let turns = [
            turn(
                false,
                Some(TurnUsage {
                    input_tokens: Some(100),
                    output_tokens: Some(10),
                    session_cost_micro_usd: Some(5),
                    rate_limits: vec![limit.clone()],
                    ..Default::default()
                }),
            ),
            turn(false, None),
            turn(
                false,
                Some(TurnUsage {
                    input_tokens: Some(200),
                    reasoning_tokens: Some(3),
                    context_tokens: Some(250),
                    context_window: Some(1000),
                    ..Default::default()
                }),
            ),
            turn(
                true,
                Some(TurnUsage {
                    session_cost_micro_usd: Some(8),
                    ..Default::default()
                }),
            ),
        ];
        let usage = ConversationUsage::of(&turns);
        assert_eq!(usage.ended_turns, 3);
        assert_eq!(usage.unrecorded_turns, 1);
        assert_eq!(
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens
            ),
            (Some(300), Some(10), None)
        );
        assert_eq!(usage.reasoning_tokens, Some(3));
        assert_eq!(usage.session_tokens, Some(310));
        assert_eq!(
            (usage.context_tokens, usage.context_window),
            (Some(250), Some(1000))
        );
        assert_eq!(usage.session_cost_micro_usd, Some(8));
        assert!(!usage.tokens_complete);
        assert!(!usage.cost_complete);
        assert_eq!(usage.rate_limits, vec![limit]);
        assert!(ConversationUsage::of(&[]).token_display().is_none());
    }
}
