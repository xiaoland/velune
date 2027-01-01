use crate::conversation::{
    ConversationSnapshot, ExecutionKind, Executions, Message, MessageBlock,
    MessageIdentityConfirmation, MessageRole, ReplyPhase, RunState, TranscriptBlockRange,
    TranscriptItem, TranscriptMessageIdentity, TranscriptOutlineEntry, TranscriptSegment,
    TranscriptTurn, TurnOutcome, TurnSettings, TurnUsage,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Instant,
};

mod work;

pub enum TranscriptEvent<'a> {
    ReplaceSnapshot(&'a ConversationSnapshot),
    ConfirmIdentities(&'a [MessageIdentityConfirmation]),
    Replace {
        messages: &'a [Message],
        executions: &'a Executions,
    },
    ExecutionState(RunState),
}

struct MessageAnchor {
    id: String,
    role: MessageRole,
    completed: bool,
    standalone: bool,
    work_notification: bool,
    compaction: bool,
    native_execution: Option<usize>,
    outcome: Option<TurnOutcome>,
    reply_start: Option<usize>,
    explicit_reply: bool,
    pending_reply: bool,
    settings: Option<TurnSettings>,
    usage: Option<TurnUsage>,
    work: Arc<[work::Block]>,
}

#[derive(Default)]
pub struct TranscriptProjection {
    messages: Vec<MessageAnchor>,
    work_notification_ids: BTreeSet<String>,
    retained_reply_ids: BTreeSet<String>,
    running: bool,
    elsewhere: bool,
    independent_tail: bool,
    active: Option<(String, Instant)>,
    durations: BTreeMap<String, u64>,
    presentation_ids: BTreeMap<String, String>,
    requested: BTreeMap<String, TurnSettings>,
    pending_request: Option<(TurnSettings, Option<String>)>,
    approvals: BTreeSet<String>,
    awaiting_approval: bool,
    work_cache: work::Cache,
}
impl TranscriptProjection {
    pub fn retain_reply_boundaries(&mut self, ids: &[String]) {
        self.retained_reply_ids = ids.iter().cloned().collect();
    }

    pub fn apply(&mut self, event: TranscriptEvent<'_>) {
        match event {
            TranscriptEvent::ReplaceSnapshot(snapshot) => {
                self.approvals = work::approval_ids(&snapshot.pending_interactions);
                self.awaiting_approval = snapshot.pending_interactions.iter().any(|interaction| {
                    matches!(
                        interaction.kind,
                        crate::conversation::InteractionKind::Approval { .. }
                    )
                });
                self.work_notification_ids =
                    snapshot.work_notification_ids.iter().cloned().collect();
                self.apply(TranscriptEvent::Replace {
                    messages: &snapshot.messages,
                    executions: &snapshot.executions,
                });
            }
            TranscriptEvent::ConfirmIdentities(confirmations) => {
                let identities: BTreeMap<_, _> = confirmations
                    .iter()
                    .map(|confirmation| {
                        (
                            confirmation.previous_id.as_str(),
                            confirmation.current_id.as_str(),
                        )
                    })
                    .collect();
                for message in &mut self.messages {
                    if let Some(current) = identities.get(message.id.as_str()) {
                        message.id = (*current).into();
                    }
                }
                if let Some((_, Some(anchor))) = &mut self.pending_request
                    && let Some(current) = identities.get(anchor.as_str())
                {
                    *anchor = (*current).into();
                }
                if let Some((id, _)) = &mut self.active
                    && let Some(current) = identities.get(id.as_str())
                {
                    *id = (*current).into();
                }
                for confirmation in confirmations {
                    if self.work_notification_ids.remove(&confirmation.previous_id) {
                        self.work_notification_ids
                            .insert(confirmation.current_id.clone());
                    }
                    if self.retained_reply_ids.remove(&confirmation.previous_id) {
                        self.retained_reply_ids
                            .insert(confirmation.current_id.clone());
                    }
                    if let Some(id) = self.presentation_ids.remove(&confirmation.previous_id) {
                        self.presentation_ids
                            .insert(confirmation.current_id.clone(), id);
                    }
                    if let Some(duration) = self.durations.remove(&confirmation.previous_id) {
                        self.durations
                            .insert(confirmation.current_id.clone(), duration);
                    }
                    if let Some(settings) = self.requested.remove(&confirmation.previous_id) {
                        self.requested
                            .insert(confirmation.current_id.clone(), settings);
                    }
                }
            }
            TranscriptEvent::Replace {
                messages,
                executions,
            } => {
                self.replace_tail(messages, executions, 0, 0);
            }
            TranscriptEvent::ExecutionState(state) => {
                let running = matches!(state, RunState::Running | RunState::Stopping);
                let user = self
                    .messages
                    .iter()
                    .rev()
                    .find(|m| m.role == MessageRole::User && !self.independent_tail)
                    .map(|m| m.id.clone());
                if running
                    && (!self.running || self.active.as_ref().map(|(id, _)| id) != user.as_ref())
                {
                    if let Some((id, started)) = self.active.take() {
                        self.durations.insert(id, elapsed_ms(started));
                    }
                    self.active = user.map(|id| (id, Instant::now()));
                } else if !running && let Some((id, started)) = self.active.take() {
                    self.durations.insert(id, elapsed_ms(started));
                }
                self.running = running;
                self.elsewhere = matches!(state, RunState::Elsewhere);
            }
        }
    }

    pub(crate) fn replace_tail(
        &mut self,
        messages: &[Message],
        executions: &Executions,
        prefix: usize,
        execution_prefix: usize,
    ) {
        let messages = &messages[prefix..];
        let active = executions
            .current
            .as_ref()
            .filter(|activity| !activity.ended);
        self.independent_tail = executions
            .records
            .iter()
            .rev()
            .find(|r| {
                r.kind != ExecutionKind::ContextMaintenance
                    || active.is_some_and(|activity| activity.execution_id == r.id)
            })
            .is_some_and(|r| r.kind != ExecutionKind::UserTurn);
        // Retained anchors and the rebuilt tail must use the same execution indices.
        let membership: BTreeMap<_, _> = executions
            .records
            .iter()
            .enumerate()
            .skip(execution_prefix)
            .flat_map(|(index, record)| {
                record
                    .message_ids
                    .iter()
                    .map(move |id| (id.as_str(), (index, record)))
            })
            .collect();
        let previous: BTreeMap<_, _> = self.messages[prefix..]
            .iter()
            .map(|m| (m.id.as_str(), &m.work))
            .collect();
        let anchors = messages
            .iter()
            .map(|message| MessageAnchor {
                id: message.id.clone(),
                role: message.role.clone(),
                completed: message.completed,
                compaction: message
                    .blocks
                    .iter()
                    .any(|block| matches!(block, MessageBlock::ContextCompaction { .. })),
                work_notification: self.work_notification_ids.contains(&message.id),
                standalone: (message.role == MessageRole::System
                    && message.id.starts_with("cohub-fork-origin:"))
                    || (message.role == MessageRole::Client
                        && !self.work_notification_ids.contains(&message.id))
                    || membership
                        .get(message.id.as_str())
                        .is_some_and(|(_, record)| record.kind != ExecutionKind::UserTurn)
                    || (message
                        .blocks
                        .iter()
                        .any(|block| matches!(block, MessageBlock::ContextCompaction { .. }))
                        && !membership.contains_key(message.id.as_str())),
                native_execution: membership
                    .get(message.id.as_str())
                    .and_then(|(index, record)| record.has_native_membership().then_some(*index)),
                outcome: membership
                    .get(message.id.as_str())
                    .and_then(|(_, record)| record.outcome),
                reply_start: (message.can_be_reply() || message.phase == Some(ReplyPhase::Pending))
                    .then(|| trailing_text_start(&message.blocks))
                    .flatten(),
                explicit_reply: message.phase == Some(ReplyPhase::FinalAnswer),
                pending_reply: message.phase == Some(ReplyPhase::Pending),
                settings: message.turn_settings.clone(),
                usage: message.turn_usage.clone(),
                work: work::shared_blocks(
                    &message.blocks,
                    previous.get(message.id.as_str()).copied(),
                ),
            })
            .collect::<Vec<_>>();
        let identities: BTreeSet<_> = messages.iter().map(|message| message.id.as_str()).collect();
        if prefix == 0 {
            self.messages.clear();
            self.presentation_ids
                .retain(|id, _| identities.contains(id.as_str()));
            self.durations
                .retain(|id, _| identities.contains(id.as_str()));
            self.requested
                .retain(|id, _| identities.contains(id.as_str()));
            if self
                .active
                .as_ref()
                .is_some_and(|(id, _)| !identities.contains(id.as_str()))
            {
                self.active = None;
            }
        } else {
            for previous in self.messages.drain(prefix..) {
                if !identities.contains(previous.id.as_str()) {
                    self.presentation_ids.remove(&previous.id);
                    self.durations.remove(&previous.id);
                    self.requested.remove(&previous.id);
                    if self
                        .active
                        .as_ref()
                        .is_some_and(|(id, _)| *id == previous.id)
                    {
                        self.active = None;
                    }
                }
            }
        }
        for message in messages {
            self.presentation_ids
                .entry(message.id.clone())
                .or_insert_with(|| format!("message:{}", message.id));
        }
        self.messages.extend(anchors);
        self.bind_request();
    }

    pub fn request(&mut self, settings: TurnSettings) {
        let latest = self.user_messages().last().map(|user| user.id.clone());
        self.pending_request = Some((settings, latest));
        self.bind_request();
    }

    pub fn withdraw_request(&mut self) {
        self.pending_request = None;
    }

    /// A submitted turn whose user message has not reached the transcript yet.
    pub fn pending_request(&self) -> Option<&TurnSettings> {
        self.pending_request.as_ref().map(|(settings, _)| settings)
    }

    pub fn requested(&self) -> &BTreeMap<String, TurnSettings> {
        &self.requested
    }

    pub fn recall_request(&mut self, user_message_id: &str, settings: TurnSettings) {
        self.requested
            .entry(user_message_id.to_owned())
            .or_insert(settings);
    }

    fn user_messages(&self) -> impl Iterator<Item = &MessageAnchor> {
        self.messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
    }

    fn bind_request(&mut self) {
        let Some((_, before)) = &self.pending_request else {
            return;
        };
        let id = {
            let mut users = self.user_messages();
            if let Some(before) = before
                && !users.any(|user| user.id == *before)
            {
                return;
            }
            let Some(user) = users.next() else {
                return;
            };
            user.id.clone()
        };
        if let Some((settings, _)) = self.pending_request.take() {
            self.requested.insert(id, settings);
        }
    }

    fn settings(&self, user: &MessageAnchor) -> Option<TurnSettings> {
        TurnSettings::effective(user.settings.as_ref(), self.requested.get(&user.id))
    }

    pub fn turns(&self) -> Vec<TranscriptTurn> {
        let starts: Vec<_> = self
            .messages
            .iter()
            .enumerate()
            .filter(|(_, message)| message.role == MessageRole::User)
            .map(|(i, _)| i)
            .collect();
        let mut work_cache = self.work_cache.lock().expect("transcript work cache");
        let mut present = BTreeSet::new();
        let turns = starts
            .iter()
            .enumerate()
            .map(|(ordinal, start)| {
                let next_user = starts
                    .get(ordinal + 1)
                    .copied()
                    .unwrap_or(self.messages.len());
                let end = self.messages[start + 1..next_user]
                    .iter()
                    .position(|message| {
                        self.retained_reply_ids.contains(&message.id)
                            && message.reply_start.is_some()
                    })
                    .map_or(next_user, |offset| start + 1 + offset + 1);
                let mut independent_compaction = false;
                let responses: Vec<_> = self.messages[start + 1..end]
                    .iter()
                    .filter(|message| {
                        independent_compaction |= message.compaction && message.standalone;
                        !message.standalone
                            && !(message.work_notification && independent_compaction)
                    })
                    .collect();
                let user = &self.messages[*start];
                let continued = user.native_execution.is_some()
                    && self
                        .messages
                        .get(next_user)
                        .is_some_and(|next| next.native_execution == user.native_execution);
                let closing_index = responses
                    .iter()
                    .rposition(|message| {
                        message.role != MessageRole::System && !message.work_notification
                    })
                    .filter(|index| !continued && responses[*index].reply_start.is_some());
                let is_running = ordinal + 1 == starts.len()
                    && !self.independent_tail
                    && (self.running || self.elsewhere);
                let id = format!("turn:{}", self.presentation_ids[&user.id]);
                let mut segments = Vec::new();
                let mut members = Vec::new();
                let mut segment_id = id.clone();
                let mut previous_at = *start;
                let mut inputs = Vec::new();
                let mut pending_reply = None;
                for (index, message) in responses.iter().copied().enumerate() {
                    let is_reply = message.reply_start.is_some()
                        && (message.explicit_reply
                            || (closing_index == Some(index)
                                && !(is_running && message.pending_reply)));
                    let at = self.messages[previous_at + 1..end]
                        .iter()
                        .position(|candidate| std::ptr::eq(candidate, message))
                        .map_or(previous_at + 1, |offset| previous_at + 1 + offset);
                    let boundary = at > previous_at + 1;
                    previous_at = at;
                    if !message.explicit_reply
                        && closing_index.is_some_and(|closing| {
                            index > closing && !responses[closing].explicit_reply
                        })
                        && (message.work_notification || message.compaction)
                    {
                        continue;
                    }
                    let limit = is_reply.then(|| message.reply_start.unwrap());
                    let pending_limit = (is_running && message.pending_reply)
                        .then_some(message.reply_start)
                        .flatten();
                    if limit != Some(0) {
                        members.push(message.id.clone());
                        inputs.push(work::Input {
                            message,
                            identity: self.presentation_ids[&message.id].as_str(),
                            limit: limit.or(pending_limit),
                            boundary,
                        });
                    }
                    if let Some(reply_start) = limit {
                        let identity = &self.presentation_ids[&message.id];
                        let reply = TranscriptBlockRange {
                            id: if reply_start == 0 {
                                identity.clone()
                            } else {
                                format!("reply:{identity}")
                            },
                            message_id: message.id.clone(),
                            start: u32::try_from(reply_start).unwrap_or(u32::MAX),
                            end: u32::try_from(message.work.len()).unwrap_or(u32::MAX),
                        };
                        if !message.explicit_reply {
                            pending_reply = Some(reply);
                            continue;
                        }
                        present.insert(segment_id.clone());
                        let projected = work_cache.entry(segment_id.clone()).or_default().update(
                            inputs.drain(..),
                            &self.approvals,
                            false,
                            is_running && index + 1 == responses.len(),
                            true,
                        );
                        segments.push(TranscriptSegment {
                            id: segment_id,
                            work_message_ids: std::mem::take(&mut members),
                            work_steps: projected.steps,
                            work_status: projected.status,
                            live: projected.live,
                            reply: Some(reply),
                            is_running: is_running && index + 1 == responses.len(),
                            shows_turn_details: false,
                        });
                        segment_id = format!("{id}/after:{identity}");
                    }
                }
                if !members.is_empty() || segments.is_empty() || pending_reply.is_some() {
                    present.insert(segment_id.clone());
                    let projected = work_cache.entry(segment_id.clone()).or_default().update(
                        inputs.into_iter(),
                        &self.approvals,
                        is_running && self.awaiting_approval,
                        is_running,
                        pending_reply.is_some(),
                    );
                    segments.push(TranscriptSegment {
                        id: segment_id,
                        work_message_ids: members,
                        work_steps: projected.steps,
                        work_status: projected.status,
                        live: projected.live,
                        reply: pending_reply,
                        is_running,
                        shows_turn_details: false,
                    });
                }
                let details = segments
                    .iter()
                    .rposition(|segment| !segment.work_steps.is_empty())
                    .unwrap_or(segments.len() - 1);
                segments[details].shows_turn_details = true;
                TranscriptTurn {
                    id,
                    user_message_id: user.id.clone(),
                    segments,
                    duration_ms: self.durations.get(&user.id).copied(),
                    is_running,
                    can_fork: false,
                    outcome: if continued { None } else { user.outcome },
                    settings: self.settings(user),
                    usage: user.usage.clone(),
                }
            })
            .collect();
        work_cache.retain(|id, _| present.contains(id));
        turns
    }

    pub fn items(&self) -> Vec<TranscriptItem> {
        self.items_with_turns(&self.turns())
    }

    pub fn items_with_turns(&self, turns: &[TranscriptTurn]) -> Vec<TranscriptItem> {
        let by_user: BTreeMap<_, _> = turns
            .iter()
            .map(|turn| (turn.user_message_id.as_str(), turn))
            .collect();
        let segments = turns
            .iter()
            .flat_map(|turn| turn.segments.iter().map(move |segment| (turn, segment)));
        let closing: BTreeMap<_, _> = segments
            .clone()
            .filter_map(|(_, segment)| {
                segment
                    .reply
                    .as_ref()
                    .map(|reply| (reply.message_id.as_str(), reply))
            })
            .collect();
        let grouped: BTreeSet<_> = segments
            .clone()
            .flat_map(|(_, segment)| {
                segment
                    .work_message_ids
                    .iter()
                    .chain(segment.reply.iter().map(|reply| &reply.message_id))
            })
            .collect();
        let work_starts: BTreeMap<_, _> = segments
            .filter(|(_, segment)| !segment.work_steps.is_empty())
            .map(|(turn, segment)| {
                let anchor = if segment.id == turn.id {
                    &turn.user_message_id
                } else {
                    &segment.work_message_ids[0]
                };
                (anchor.as_str(), (turn, segment))
            })
            .collect();
        let item = |id: &String, reply: bool| TranscriptItem::Message {
            id: format!(
                "{}{}",
                if reply { "reply:" } else { "" },
                self.presentation_ids[id]
            ),
            message_id: id.clone(),
        };
        let mut items = Vec::new();
        for message in &self.messages {
            if by_user.contains_key(message.id.as_str()) {
                items.push(item(&message.id, false));
            }
            if let Some((turn, segment)) = work_starts.get(message.id.as_str()) {
                items.push(TranscriptItem::Work {
                    turn_id: turn.id.clone(),
                    segment_id: segment.id.clone(),
                });
            }
            if let Some(reply) = closing.get(message.id.as_str()) {
                items.push(TranscriptItem::Message {
                    id: reply.id.clone(),
                    message_id: message.id.clone(),
                });
            } else if !by_user.contains_key(message.id.as_str()) && !grouped.contains(&message.id) {
                items.push(item(&message.id, false));
            }
        }
        items
    }

    pub fn message_identities(&self) -> Vec<TranscriptMessageIdentity> {
        self.messages
            .iter()
            .map(|message| TranscriptMessageIdentity {
                id: self.presentation_ids[&message.id].clone(),
                message_id: message.id.clone(),
            })
            .collect()
    }

    pub fn outline(&self) -> Vec<TranscriptOutlineEntry> {
        self.messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .map(|message| TranscriptOutlineEntry {
                id: self.presentation_ids[&message.id].clone(),
                message_id: message.id.clone(),
            })
            .collect()
    }
}
fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn trailing_text_start(blocks: &[MessageBlock]) -> Option<usize> {
    let start = blocks
        .iter()
        .rposition(|block| !matches!(block, MessageBlock::Text { .. }))
        .map_or(0, |index| index + 1);
    blocks[start..]
        .iter()
        .any(|block| matches!(block, MessageBlock::Text { text } if !text.trim().is_empty()))
        .then(|| {
            blocks[..start].iter().filter(|block| {
                !matches!(block, MessageBlock::Reasoning { text } if velune_conversation::reasoning::summary(text).is_none())
            }).count()
        })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tool_group_tests;

#[cfg(test)]
mod live_tests;

#[cfg(test)]
mod answer_tests;
