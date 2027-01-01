use super::runtime_source::RuntimeSourceKey;
use crate::transcript_delivery::*;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::io::Write;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use velune_application_api::AgentUriUnavailableReason;
use velune_conversation::{ConversationSnapshot, ImageSource, Message, MessageBlock, MessageRole};

const INLINE_PAYLOAD_LIMIT: usize = 2048;
const RETAINED_VIEWS: usize = 8;
const RETAINED_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

static NEXT_PAYLOAD_STAMP: LazyLock<AtomicU64> =
    LazyLock::new(|| AtomicU64::new(RandomState::new().hash_one(())));

#[derive(Default)]
struct ByteCounter(usize);

impl Write for ByteCounter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn message_size_estimate(message: &Message) -> usize {
    let mut counter = ByteCounter::default();
    if serde_json::to_writer(&mut counter, message).is_ok() {
        counter.0
    } else {
        0
    }
}

pub(super) struct TranscriptDelivery {
    next_generation: u64,
    views: Vec<View>,
    retained_message_bytes: usize,
    history_pages: VecDeque<HistoryPageView>,
    history_page_bytes: usize,
}

pub(super) struct HistoryPageView {
    view: View,
    pub(super) source: RuntimeSourceKey,
    pub(super) older: Option<(String, String)>,
    pub(super) seed: Option<(
        super::browsing::HistorySnapshot,
        super::ConversationHead,
        super::transcript_window::WindowUsage,
    )>,
}

impl HistoryPageView {
    fn message_bytes(&self) -> usize {
        self.view
            .message_bytes
            .saturating_mul(if self.seed.is_some() { 2 } else { 1 })
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct WindowDelivery {
    pub(super) agent_uri: Option<Result<String, AgentUriUnavailableReason>>,
    pub(super) generation: Option<u64>,
    pub(super) older_cursor: Option<String>,
    pub(super) usage: Option<ConversationUsage>,
}

struct View {
    window: WindowDelivery,
    context_runtime_id: String,
    conversation_id: String,
    generation: u64,
    sequence: u64,
    header: ConversationSnapshot,
    order: Vec<String>,
    messages: HashMap<String, RetainedMessage>,
    message_bytes: usize,
}

struct RetainedMessage {
    changed_at: u64,
    stamp: u64,
    message: Message,
    bytes: usize,
}

impl TranscriptDelivery {
    pub(super) fn new() -> Self {
        let next_generation = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |elapsed| elapsed.as_nanos() as u64);
        Self {
            next_generation,
            views: Vec::new(),
            retained_message_bytes: 0,
            history_pages: VecDeque::new(),
            history_page_bytes: 0,
        }
    }

    pub(super) fn history_page(
        &mut self,
        snapshot: ConversationSnapshot,
        source: RuntimeSourceKey,
        older: Option<String>,
        window: WindowDelivery,
        seed: Option<(
            super::browsing::HistorySnapshot,
            super::ConversationHead,
            super::transcript_window::WindowUsage,
        )>,
    ) -> ConversationHistoryPage {
        let mut delivery = Self::new();
        delivery.next_generation = self.next_generation;
        let mut snapshot = delivery.record(snapshot, window).deliver(None);
        snapshot.usage = ConversationUsage::default();
        self.next_generation = delivery.next_generation;
        let view = delivery.views.pop().expect("one history page");
        let older_cursor = older.as_ref().map(|_| format!("{:x}", view.generation));
        let page = HistoryPageView {
            view,
            source,
            older: older_cursor.clone().zip(older),
            seed,
        };
        self.history_page_bytes = self.history_page_bytes.saturating_add(page.message_bytes());
        self.history_pages.push_back(page);
        while self.history_pages.len() > RETAINED_VIEWS
            || (self.history_pages.len() > 1 && self.history_page_bytes > RETAINED_MESSAGE_BYTES)
        {
            let old = self
                .history_pages
                .pop_front()
                .expect("page retention bound");
            self.history_page_bytes = self.history_page_bytes.saturating_sub(old.message_bytes());
        }
        ConversationHistoryPage {
            snapshot,
            older_cursor,
            composer_target_basis: None,
        }
    }

    pub(super) fn latest_history_page(
        &self,
        runtime_id: &str,
        id: &str,
    ) -> Option<&HistoryPageView> {
        self.history_pages.iter().rev().find(|page| {
            page.seed.is_some()
                && page.source.runtime_id() == runtime_id
                && page.view.conversation_id == id
        })
    }

    pub(super) fn new_generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    pub(super) fn window_cursor(&mut self, native: Option<String>) -> Option<(String, String)> {
        native.map(|native| (format!("{:x}", self.new_generation()), native))
    }

    pub(super) fn history_page_cursor(
        &self,
        source: &RuntimeSourceKey,
        conversation_id: &str,
        cursor: &str,
    ) -> Option<String> {
        self.history_pages.iter().find_map(|page| {
            let (token, before) = page.older.as_ref()?;
            (&page.source == source
                && page.view.conversation_id == conversation_id
                && token == cursor)
                .then(|| before.clone())
        })
    }

    pub(super) fn discard_history_pages(&mut self, runtime_id: &str, conversation_id: &str) {
        self.history_pages.retain(|page| {
            if page.source.runtime_id() == runtime_id
                && page.view.conversation_id == conversation_id
            {
                self.history_page_bytes =
                    self.history_page_bytes.saturating_sub(page.message_bytes());
                false
            } else {
                true
            }
        });
    }

    pub(super) fn snapshot(
        &mut self,
        snapshot: ConversationSnapshot,
        observed: &BTreeSet<(String, String)>,
        window: WindowDelivery,
    ) -> DeliveredSnapshot {
        let result = self.record(snapshot, window).deliver(None);
        self.trim(observed, true);
        result
    }

    pub(super) fn update(
        &mut self,
        snapshot: Option<ConversationSnapshot>,
        since: TranscriptCursor,
        observed: &BTreeSet<(String, String)>,
        window: WindowDelivery,
    ) -> SnapshotUpdate {
        let Some(snapshot) = snapshot else {
            return SnapshotUpdate::Absent;
        };
        let result = self.record(snapshot, window).update(since);
        self.trim(observed, true);
        result
    }

    pub(super) fn publish(
        &mut self,
        snapshot: ConversationSnapshot,
        observed: &BTreeSet<(String, String)>,
        window: WindowDelivery,
    ) {
        self.record(snapshot, window);
        self.trim(observed, true);
    }

    pub(super) fn published_update(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        since: TranscriptCursor,
    ) -> Option<SnapshotUpdate> {
        self.views
            .iter()
            .find(|view| {
                view.context_runtime_id == runtime_id && view.conversation_id == conversation_id
            })
            .map(|view| view.update(since))
    }

    pub(super) fn quota_record(&self, conversation_id: &str) -> Option<&ConversationSnapshot> {
        self.views
            .iter()
            .find(|view| view.conversation_id == conversation_id)
            .map(|view| &view.header)
    }

    pub(super) fn message_header(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        id: &str,
        stamp: u64,
    ) -> Option<&ConversationSnapshot> {
        self.views
            .iter()
            .chain(self.history_pages.iter().rev().map(|page| &page.view))
            .find(|view| {
                view.context_runtime_id == runtime_id
                    && view.conversation_id == conversation_id
                    && view
                        .messages
                        .get(id)
                        .is_some_and(|message| message.stamp == stamp)
            })
            .map(|view| &view.header)
    }

    pub(super) fn payloads(
        &self,
        context_runtime_id: &str,
        conversation_id: &str,
        message_ids: &[String],
    ) -> Vec<DeliveredMessage> {
        let Some(view) = self.views.iter().find(|view| {
            view.context_runtime_id == context_runtime_id && view.conversation_id == conversation_id
        }) else {
            return Vec::new();
        };
        message_ids
            .iter()
            .filter_map(|id| view.messages.get(id))
            .map(|entry| delivered(entry.stamp, &entry.message, usize::MAX))
            .collect()
    }

    pub(super) fn history_page_payloads(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        messages: &[HistoryPageMessageReference],
    ) -> Vec<DeliveredMessage> {
        messages
            .iter()
            .filter_map(|message| {
                self.history_pages
                    .iter()
                    .rev()
                    .find_map(|page| {
                        if page.view.context_runtime_id != runtime_id
                            || page.view.conversation_id != conversation_id
                        {
                            return None;
                        }
                        page.view
                            .messages
                            .get(&message.id)
                            .filter(|entry| entry.stamp == message.stamp)
                    })
                    .map(|entry| delivered(entry.stamp, &entry.message, usize::MAX))
            })
            .collect()
    }

    fn record(&mut self, mut snapshot: ConversationSnapshot, window: WindowDelivery) -> &View {
        let messages = std::mem::take(&mut snapshot.messages);
        let work_notifications: BTreeSet<_> = snapshot
            .work_notification_ids
            .iter()
            .map(String::as_str)
            .collect();
        let position = self.views.iter().position(|view| {
            view.context_runtime_id == snapshot.context_runtime_id
                && view.conversation_id == snapshot.conversation.id
        });
        let previous = position.map(|index| {
            let view = self.views.remove(index);
            self.retained_message_bytes = self
                .retained_message_bytes
                .saturating_sub(view.message_bytes);
            view
        });
        let mut view = previous
            .filter(|view| view.window.generation == window.generation)
            .unwrap_or_else(|| View {
                window: WindowDelivery::default(),
                context_runtime_id: snapshot.context_runtime_id.clone(),
                conversation_id: snapshot.conversation.id.clone(),
                generation: self.new_generation(),
                sequence: 0,
                header: snapshot.clone(),
                order: Vec::new(),
                messages: HashMap::new(),
                message_bytes: 0,
            });
        let next = view.sequence + 1;
        let order = messages
            .iter()
            .map(|message| message.id.clone())
            .collect::<Vec<_>>();
        // The header revision belongs to the native projection, not the delivery.
        view.header.revision = snapshot.revision;
        let mut changed = view.sequence == 0
            || view.header != snapshot
            || view.order != order
            || view.window != window;
        let mut retained = HashMap::with_capacity(messages.len());
        let mut message_bytes = 0usize;
        let mut next_stamp = None;
        for mut message in messages {
            if message.role == MessageRole::Client {
                message.role = if work_notifications.contains(message.id.as_str()) {
                    MessageRole::Tool
                } else {
                    MessageRole::System
                };
            }
            let entry = match view.messages.remove(&message.id) {
                Some(entry) if entry.message == message => entry,
                _ => {
                    changed = true;
                    RetainedMessage {
                        changed_at: next,
                        stamp: *next_stamp.get_or_insert_with(|| {
                            NEXT_PAYLOAD_STAMP.fetch_add(1, Ordering::Relaxed)
                        }),
                        bytes: message_size_estimate(&message),
                        message,
                    }
                }
            };
            message_bytes = message_bytes.saturating_add(entry.bytes);
            retained.insert(entry.message.id.clone(), entry);
        }
        if changed {
            view.sequence = next;
        }
        view.header = snapshot;
        view.window = window;
        view.order = order;
        view.messages = retained;
        view.message_bytes = message_bytes;
        self.retained_message_bytes = self.retained_message_bytes.saturating_add(message_bytes);
        self.views.insert(0, view);
        &self.views[0]
    }

    pub(super) fn trim_for_observations(&mut self, observed: &BTreeSet<(String, String)>) {
        self.trim_to(RETAINED_MESSAGE_BYTES, observed, false);
    }

    fn trim(&mut self, observed: &BTreeSet<(String, String)>, preserve_current: bool) {
        self.trim_to(RETAINED_MESSAGE_BYTES, observed, preserve_current);
    }

    fn trim_to(
        &mut self,
        budget: usize,
        observed: &BTreeSet<(String, String)>,
        preserve_current: bool,
    ) {
        while self.views.len() > RETAINED_VIEWS || self.retained_message_bytes > budget {
            let candidate = self
                .views
                .iter()
                .enumerate()
                .rev()
                .find_map(|(index, view)| {
                    let current = preserve_current && index == 0;
                    let visible = observed.contains(&(
                        view.context_runtime_id.clone(),
                        view.conversation_id.clone(),
                    ));
                    (!current && !visible).then_some(index)
                });
            let Some(index) = candidate else {
                break;
            };
            let removed = self.views.remove(index);
            self.retained_message_bytes = self
                .retained_message_bytes
                .saturating_sub(removed.message_bytes);
        }
    }
}

impl View {
    fn update(&self, since: TranscriptCursor) -> SnapshotUpdate {
        if since.generation == self.generation && since.sequence == self.sequence {
            return SnapshotUpdate::Unchanged;
        }
        let base = (since.generation == self.generation && since.sequence < self.sequence)
            .then_some(since);
        SnapshotUpdate::Changed {
            snapshot: self.deliver(base),
        }
    }

    fn deliver(&self, base: Option<TranscriptCursor>) -> DeliveredSnapshot {
        let after = base.map_or(0, |cursor| cursor.sequence);
        let header = &self.header;
        let agent_uri = self.window.agent_uri.as_ref();
        DeliveredSnapshot {
            cursor: TranscriptCursor {
                generation: self.generation,
                sequence: self.sequence,
            },
            base,
            message_ids: self.order.clone(),
            messages: self
                .order
                .iter()
                .map(|id| &self.messages[id])
                .filter(|entry| base.is_none() || entry.changed_at > after)
                .map(|entry| delivered(entry.stamp, &entry.message, INLINE_PAYLOAD_LIMIT))
                .collect(),
            conversation: header.conversation.clone(),
            agents_uri: agent_uri.and_then(|uri| uri.as_ref().ok()).cloned(),
            agent_uri_unavailable: agent_uri.and_then(|uri| uri.as_ref().err()).copied(),
            context_runtime_id: header.context_runtime_id.clone(),
            can_read_working_changes: false,
            resource_id: header.resource_id.clone(),
            model_record_key: header.model_record_key.clone(),
            run_state: header.run_state.clone(),
            stop_target: header.stop_target(),
            transcript_turns: header.transcript_turns.clone(),
            usage: self
                .window
                .usage
                .clone()
                .unwrap_or_else(|| ConversationUsage::of(&header.transcript_turns)),
            transcript_items: header.transcript_items.clone(),
            transcript_outline: header.transcript_outline.clone(),
            transcript_message_identities: header.transcript_message_identities.clone(),
            message_identity_confirmations: header.message_identity_confirmations.clone(),
            pending_interactions: header.pending_interactions.clone(),
            actions: header.actions.clone(),
            follow_up: header.follow_up.clone(),
            sub_agents: header.sub_agents.clone(),
            collaborators: header.collaborators.clone(),
            older_cursor: self.window.older_cursor.clone(),
        }
    }
}

fn delivered(stamp: u64, message: &Message, inline_limit: usize) -> DeliveredMessage {
    let payload = |text: &str| {
        if text.len() <= inline_limit {
            MessagePayload::Inline { text: text.into() }
        } else {
            MessagePayload::Deferred {
                bytes: text.len() as u64,
            }
        }
    };
    DeliveredMessage {
        stamp,
        completed: message.completed,
        delivery: Some(message.delivery).filter(|delivery| !delivery.is_confirmed()),
        id: message.id.clone(),
        role: message.role.clone(),
        timestamp_unix_ms: message.timestamp_unix_ms,
        blocks: message
            .agent_source
            .iter()
            .map(|agent| DeliveredBlock::Notice {
                text: format!("{} → {}", agent.author, agent.recipient),
            })
            .chain(message.blocks.iter().flat_map(|block| match block {
                MessageBlock::Text { text } if message.role == MessageRole::User => {
                    let (text, sender) = match velune_conversation::agent_message::split(text)
                        .filter(|_| {
                            velune_conversation::attachment_list::split_framed(text).is_none()
                        }) {
                        Some((text, sender)) => (
                            text,
                            Some(DeliveredBlock::AgentSender {
                                conversation_id: sender.conversation_id,
                                runtime_name: sender.runtime_name,
                                title: sender.title,
                            }),
                        ),
                        None => (text.as_str(), None),
                    };
                    let (text, files) = velune_conversation::attachment_list::split(text);
                    sender
                        .into_iter()
                        .chain(
                            (!text.is_empty()).then(|| DeliveredBlock::Text { text: text.into() }),
                        )
                        .chain(files.into_iter().map(|path| DeliveredBlock::File {
                            path: path.into(),
                            bytes: None,
                        }))
                        .collect::<Vec<_>>()
                }
                block => delivered_block(block, &payload).into_iter().collect(),
            }))
            .collect(),
    }
}

fn delivered_block(
    block: &MessageBlock,
    payload: &impl Fn(&str) -> MessagePayload,
) -> Option<DeliveredBlock> {
    Some(match block {
        MessageBlock::Text { text } => DeliveredBlock::Text { text: text.clone() },
        MessageBlock::Notice { text } => DeliveredBlock::Notice { text: text.clone() },
        MessageBlock::RuntimeFailure {
            failure,
            detail,
            retry,
        } => DeliveredBlock::RuntimeFailure {
            failure: *failure,
            detail: detail.clone(),
            retry: retry.clone(),
        },
        MessageBlock::ContextCompaction { text } => {
            DeliveredBlock::ContextCompaction { text: text.clone() }
        }
        MessageBlock::File { path, bytes } => DeliveredBlock::File {
            path: path.clone(),
            bytes: Some(*bytes),
        },
        MessageBlock::Reasoning { text } => {
            let (summary, text) = velune_conversation::reasoning::summary(text)?;
            DeliveredBlock::Reasoning {
                summary: summary.into(),
                text: payload(text),
            }
        }
        MessageBlock::Tool {
            tool_id,
            title,
            state,
            output,
            conversation_id,
            ..
        } => DeliveredBlock::Tool {
            tool_id: tool_id.clone(),
            title: title.clone(),
            state: state.clone(),
            output: output.as_deref().map(payload),
            linked_conversation_id: conversation_id
                .clone()
                .or_else(|| output.as_deref().and_then(collaboration_conversation)),
        },
        MessageBlock::Image { media_type, source } => DeliveredBlock::Image {
            media_type: media_type.clone(),
            source: match source {
                ImageSource::Path { path, .. } => DeliveredImageSource::Path { path: path.clone() },
                ImageSource::Data { data } => DeliveredImageSource::Data {
                    data: payload(data),
                },
            },
        },
    })
}

pub(super) fn collaboration_conversation(output: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(output.trim()).ok()?;
    value["state"].as_str()?;
    value["runtime_id"].as_str()?;
    value["conversation_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod quota_tests;
