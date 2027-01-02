use super::{CoreRuntime, browsing::HistorySnapshot, session::Session};
use crate::conversation::{
    ConversationSnapshot, Message, MessageIdentityConfirmation, MessageRole, confirmed_message_id,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct LegacyInputIdentities {
    source_id: String,
    confirmations: Vec<MessageIdentityConfirmation>,
}

fn inputs_by_turn(messages: &[Message]) -> BTreeMap<&str, Vec<&Message>> {
    let mut turns = BTreeMap::<_, Vec<_>>::new();
    for message in messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
    {
        if let Some(turn) = message
            .branch_point
            .as_deref()
            .filter(|turn| !turn.is_empty())
        {
            turns.entry(turn).or_default().push(message);
        }
    }
    turns
}

/// Legacy history has native turn boundaries even when there is no execution
/// record. Confirm only a complete, ordered set of inputs in the same turn.
pub(super) fn confirm_legacy_users(
    displayed: &[Message],
    native: &[Message],
) -> Vec<MessageIdentityConfirmation> {
    let old_ids: BTreeSet<_> = displayed
        .iter()
        .map(|message| message.id.as_str())
        .collect();
    let new_ids: BTreeSet<_> = native.iter().map(|message| message.id.as_str()).collect();
    let native_turns = inputs_by_turn(native);
    let mut confirmations = Vec::new();
    for (turn, before) in inputs_by_turn(displayed) {
        let Some(after) = native_turns.get(turn) else {
            continue;
        };
        if before.len() != after.len()
            || !before.iter().zip(after).all(|(old, new)| {
                old.input_content_evidence()
                    .matches(&new.input_content_evidence(), old.id == new.id)
                    && (old.id == new.id
                        || (!old_ids.contains(new.id.as_str())
                            && !new_ids.contains(old.id.as_str())))
            })
        {
            continue;
        }
        confirmations.extend(
            before
                .into_iter()
                .zip(after)
                .filter(|(old, new)| old.id != new.id)
                .map(|(old, new)| MessageIdentityConfirmation {
                    previous_id: old.id.clone(),
                    current_id: new.id.clone(),
                }),
        );
    }
    confirmations
}

pub(super) fn apply_confirmations(
    snapshot: &mut ConversationSnapshot,
    confirmations: &[MessageIdentityConfirmation],
) {
    if confirmations.is_empty() {
        return;
    }
    let mut aliases = BTreeMap::new();
    for prior in &snapshot.message_identity_confirmations {
        let current =
            confirmed_message_id(&prior.current_id, &snapshot.message_identity_confirmations);
        let current = confirmed_message_id(current, confirmations);
        if prior.previous_id != current {
            aliases.insert(prior.previous_id.clone(), current.to_owned());
        }
    }
    for confirmation in confirmations {
        aliases.insert(
            confirmation.previous_id.clone(),
            confirmation.current_id.clone(),
        );
    }
    let positions: BTreeMap<_, _> = snapshot
        .messages
        .iter()
        .enumerate()
        .map(|(index, message)| (message.id.clone(), index))
        .collect();
    for (previous, current) in &aliases {
        if let (Some(&before), Some(&after)) = (positions.get(previous), positions.get(current)) {
            let previous = snapshot.messages[before].clone();
            snapshot.messages[after].inherit_metadata(&previous);
        }
    }
    snapshot.messages.retain(|message| {
        !aliases
            .get(&message.id)
            .is_some_and(|current| positions.contains_key(current))
    });
    for message in &mut snapshot.messages {
        if let Some(current) = aliases.get(&message.id) {
            message.id.clone_from(current);
        }
    }
    for id in snapshot
        .work_notification_ids
        .iter_mut()
        .chain(&mut snapshot.retained_reply_ids)
    {
        if let Some(current) = aliases.get(id) {
            id.clone_from(current);
        }
    }
    let aliases: Vec<_> = aliases
        .into_iter()
        .map(|(previous_id, current_id)| MessageIdentityConfirmation {
            previous_id,
            current_id,
        })
        .collect();
    snapshot.executions.confirm(&aliases);
    if snapshot.message_identity_confirmations != aliases {
        snapshot.message_identity_confirmations = aliases;
        snapshot.revision = snapshot.revision.saturating_add(1);
    }
}

impl Session {
    pub(super) fn apply_legacy_inputs(&self, snapshot: &mut ConversationSnapshot) {
        if let Some(identities) = &self.legacy_input_identities
            && identities.source_id == snapshot.conversation.id
        {
            apply_confirmations(snapshot, &identities.confirmations);
        }
    }
}

impl CoreRuntime {
    pub(super) fn legacy_input_confirmation(
        &self,
        source: &HistorySnapshot,
    ) -> Option<LegacyInputIdentities> {
        if !source.legacy_codex || !self.execution_source_is_current() {
            return None;
        }
        let mut current = self.native_snapshot()?;
        if current.conversation.id != source.conversation.id {
            return None;
        }
        let confirmations = confirm_legacy_users(&current.messages, &source.messages);
        if confirmations.is_empty() {
            return None;
        }
        apply_confirmations(&mut current, &confirmations);
        Some(LegacyInputIdentities {
            source_id: current.conversation.id,
            confirmations: current.message_identity_confirmations,
        })
    }

    pub(super) fn confirm_legacy_input_source(&mut self, identities: LegacyInputIdentities) {
        self.session.legacy_input_identities = Some(identities);
    }

    pub(super) fn confirm_legacy_refresh(&self, fresh: &mut HistorySnapshot) {
        if !fresh.legacy_codex || !self.execution_source_is_current() {
            return;
        }
        let Some(mut current) = self.native_snapshot() else {
            return;
        };
        if current.conversation.id != fresh.conversation.id {
            return;
        }
        let confirmations = confirm_legacy_users(&current.messages, &fresh.messages);
        apply_confirmations(&mut current, &confirmations);
        // Carry older aliases only while the confirmed native input is still
        // present with the same turn and input content.
        let aliases: Vec<_> = current
            .message_identity_confirmations
            .into_iter()
            .filter(|alias| {
                if fresh
                    .messages
                    .iter()
                    .any(|message| message.id == alias.previous_id)
                {
                    return false;
                }
                current
                    .messages
                    .iter()
                    .find(|message| message.id == alias.current_id)
                    .is_some_and(|old| {
                        fresh.messages.iter().any(|new| {
                            new.id == old.id
                                && new.branch_point == old.branch_point
                                && old.same_input_content(new)
                        })
                    })
            })
            .collect();
        apply_confirmations(&mut fresh.snapshot, &aliases);
    }
}
