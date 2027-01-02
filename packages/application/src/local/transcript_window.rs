use super::{browsing::HistorySnapshot, runtime_source};
use crate::conversation::HeadTurnSettings;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct HistoryWindow {
    pub(super) source: runtime_source::RuntimeSourceKey,
    pub(super) generation: u64,
    pub(super) native_id: String,
    pub(super) older_pages: Vec<HistorySnapshot>,
    pub(super) seed: Option<HistorySnapshot>,
    pub(super) usage: WindowUsage,
    pub(super) older: Option<(String, String)>,
    pub(super) head_cursor: Option<String>,
    pub(super) settings: HeadTurnSettings,
    pub(super) anchor: Option<String>,
    pub(super) latest_request: Option<crate::conversation::TurnSettings>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct WindowUsage {
    pub(super) codex_total: Option<crate::conversation::TurnUsage>,
    pub(super) codex_through: Option<String>,
    pub(super) cohub_cost_complete: bool,
    pub(super) analytics_prefix: crate::conversation::TurnUsage,
}

impl HistoryWindow {
    pub(super) fn older_cursor(&self) -> Option<String> {
        self.older.as_ref().map(|(token, _)| token.clone())
    }
}

impl HistoryWindow {
    pub(super) fn conversation_usage(
        &self,
        snapshot: &crate::conversation::ConversationSnapshot,
        live_total: Option<&crate::conversation::TurnUsage>,
    ) -> velune_application_api::ConversationUsage {
        let mut result = velune_application_api::ConversationUsage::of(&snapshot.transcript_turns);
        let latest = snapshot
            .transcript_turns
            .last()
            .map(|turn| turn.user_message_id.as_str());
        let at_seed = latest == self.anchor.as_deref();
        if self.older.is_some() {
            result.tokens_complete = false;
            result.cost_complete = self.usage.cohub_cost_complete
                && at_seed
                && result.session_cost_micro_usd.is_some();
            let prefix = &self.usage.analytics_prefix;
            result.input_tokens = sum_known(result.input_tokens, prefix.input_tokens);
            result.cache_read_tokens =
                sum_known(result.cache_read_tokens, prefix.cache_read_tokens);
            result.output_tokens = sum_known(result.output_tokens, prefix.output_tokens);
            result.reasoning_tokens = sum_known(result.reasoning_tokens, prefix.reasoning_tokens);
            result.session_cost_micro_usd = result
                .session_cost_micro_usd
                .or(prefix.session_cost_micro_usd);
            if prefix.input_tokens.is_some() || prefix.output_tokens.is_some() {
                result.cache_read_complete &= prefix.known_cache_read().is_some();
            }
            result.refresh_token_total();
        }
        let accounted = self
            .usage
            .codex_through
            .as_deref()
            .or(self.anchor.as_deref());
        if let Some(total) = live_total.or_else(|| {
            (latest == accounted)
                .then_some(self.usage.codex_total.as_ref())
                .flatten()
        }) {
            apply_thread_total(&mut result, total);
        }
        result
    }

    pub(super) fn merge_recent(&self, recent: &mut crate::conversation::ConversationSnapshot) {
        if recent.conversation.id != self.native_id {
            return;
        }
        merge_history(
            recent,
            self.older_pages.iter().rev().chain(self.seed.iter()),
        );
    }
}

pub(super) fn merge_history<'a>(
    recent: &mut crate::conversation::ConversationSnapshot,
    pages: impl Iterator<Item = &'a HistorySnapshot> + Clone,
) {
    use crate::conversation::ConversationTitle;
    for page in pages.clone().filter(|page| page.legacy_codex) {
        let confirmations =
            super::legacy_history_identity::confirm_legacy_users(&recent.messages, &page.messages);
        super::legacy_history_identity::apply_confirmations(recent, &confirmations);
    }
    if !matches!(
        recent.conversation.title,
        ConversationTitle::Native(_) | ConversationTitle::Generated(_)
    ) && let Some(title) = pages
        .clone()
        .map(|page| &page.conversation.title)
        .find(|title| !matches!(title, ConversationTitle::Untitled))
    {
        recent.conversation.title.clone_from(title);
    }
    let mut obsolete = recent
        .message_identity_confirmations
        .iter()
        .map(|confirmation| confirmation.previous_id.as_str())
        .collect::<BTreeSet<_>>();
    let executions: BTreeMap<_, _> = recent
        .executions
        .records
        .iter()
        .map(|record| (record.id.as_str(), &record.message_ids))
        .collect();
    for previous in pages
        .clone()
        .flat_map(|page| page.executions.records.iter())
    {
        if let Some(members) = executions.get(previous.id.as_str()) {
            obsolete.extend(
                previous
                    .message_ids
                    .iter()
                    .filter(|id| !members.contains(id))
                    .map(String::as_str),
            );
        }
    }
    overlay_older(
        pages
            .clone()
            .flat_map(|page| page.messages.iter())
            .filter(|message| !obsolete.contains(message.id.as_str())),
        &mut recent.messages,
        |message| &message.id,
        |recent, older| recent.inherit_metadata(older),
    );
    if let Some(version) = pages
        .clone()
        .filter_map(|page| page.conversation.content_version.as_ref())
        .filter(|version| {
            recent
                .messages
                .iter()
                .any(|message| message.id == version.message_id)
        })
        .max_by_key(|version| version.order())
        && recent
            .conversation
            .content_version
            .as_ref()
            .is_none_or(|current| current.order() < version.order())
    {
        recent.conversation.content_version = Some(version.clone());
    }
    overlay_older(
        pages
            .clone()
            .flat_map(|page| page.executions.records.iter()),
        &mut recent.executions.records,
        |record| &record.id,
        |_, _| {},
    );
    for page in pages.clone() {
        for id in &page.work_notification_ids {
            if !obsolete.contains(id.as_str()) && !recent.work_notification_ids.contains(id) {
                recent.work_notification_ids.push(id.clone());
            }
        }
        for id in &page.retained_reply_ids {
            if !obsolete.contains(id.as_str()) && !recent.retained_reply_ids.contains(id) {
                recent.retained_reply_ids.push(id.clone());
            }
        }
    }
}

fn sum_known(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.saturating_add(right)),
        _ => left.or(right),
    }
}

pub(super) fn apply_thread_total(
    usage: &mut velune_application_api::ConversationUsage,
    total: &crate::conversation::TurnUsage,
) {
    usage.input_tokens = total.inclusive_input();
    usage.cache_read_tokens = total.cache_read_tokens;
    usage.output_tokens = total.output_tokens;
    usage.reasoning_tokens = total.reasoning_tokens;
    usage.cache_read_complete = total.known_cache_read().is_some();
    usage.refresh_token_total();
    usage.tokens_complete = total.input_tokens.is_some() && total.output_tokens.is_some();
    usage.context_tokens = total.context_tokens.or(usage.context_tokens);
    usage.context_window = total.context_window.or(usage.context_window);
}

fn overlay_older<'a, T: Clone + 'a>(
    older: impl Iterator<Item = &'a T>,
    recent: &mut Vec<T>,
    id: impl Fn(&T) -> &str,
    merge: impl Fn(&mut T, &T),
) {
    let mut older = older.peekable();
    if older.peek().is_none() {
        return;
    }
    let ordinals: std::collections::HashMap<_, _> = recent
        .iter()
        .enumerate()
        .map(|(index, row)| (id(row).to_owned(), index))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut insertions = BTreeMap::<usize, Vec<&str>>::new();
    let mut missing = std::collections::HashMap::<&str, T>::new();
    let mut pending = Vec::new();
    let mut boundary = 0;
    for row in older {
        let key = id(row);
        if let Some(&index) = ordinals.get(key) {
            merge(&mut recent[index], row);
        }
        if !seen.insert(key) {
            if let Some(previous) = missing.get_mut(key) {
                merge(previous, row);
            }
            continue;
        }
        if let Some(&index) = ordinals.get(key) {
            if index >= boundary {
                if !pending.is_empty() {
                    insertions.entry(index).or_default().append(&mut pending);
                }
                boundary = index + 1;
            }
        } else {
            missing.insert(key, row.clone());
            pending.push(key);
        }
    }
    if !pending.is_empty() {
        insertions.entry(boundary).or_default().append(&mut pending);
    }
    if insertions.is_empty() {
        return;
    }
    let mut result = Vec::with_capacity(recent.len() + seen.len());
    for (index, row) in std::mem::take(recent).into_iter().enumerate() {
        if let Some(insert) = insertions.remove(&index) {
            result.extend(
                insert
                    .into_iter()
                    .map(|key| missing.remove(key).expect("history row")),
            );
        }
        result.push(row);
    }
    for insert in insertions.into_values() {
        result.extend(
            insert
                .into_iter()
                .map(|key| missing.remove(key).expect("history row")),
        );
    }
    *recent = result;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{Message, MessageRole};
    use crate::local::execution::gateway_execution_tests::snapshot;

    #[test]
    fn message_time_history_fills_live_metadata_without_reordering() {
        let mut recent = snapshot("pi:time-test");
        let row = |id: &str, timestamp_unix_ms| Message {
            id: id.into(),
            role: MessageRole::User,
            timestamp_unix_ms,
            timestamp_is_observed: false,
            completed: true,
            blocks: vec![],
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        };
        recent.messages = vec![row("same", None), row("next", Some(2))];
        recent.messages[1].timestamp_is_observed = true;
        let mut history = snapshot("pi:time-test");
        let mut known = row("same", Some(10));
        known.branch_point = Some("native-branch".into());
        known.turn_settings = Some(Default::default());
        known.turn_usage = Some(crate::conversation::TurnUsage {
            input_tokens: Some(42),
            ..Default::default()
        });
        history.messages = vec![row("earlier", None), known, row("next", Some(20))];
        let version = crate::conversation::ContentVersion {
            message_id: "next".into(),
            segment: 0,
            sequence: 3,
            legacy_unix_ms: None,
        };
        history.conversation.content_version = Some(version.clone());
        let page = HistorySnapshot::from(history);
        let mut overlap = snapshot("pi:time-test");
        overlap.messages = vec![row("earlier", None), row("earlier-known", Some(5))];
        let overlap = HistorySnapshot::from(overlap);
        let mut oldest = snapshot("pi:time-test");
        oldest.messages = vec![row("earlier-known", None)];
        let oldest = HistorySnapshot::from(oldest);
        merge_history(&mut recent, [&oldest, &overlap, &page].into_iter());
        assert_eq!(recent.conversation.content_version, Some(version));
        assert_eq!(
            recent
                .messages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["earlier-known", "earlier", "same", "next"]
        );
        assert_eq!(recent.messages[0].timestamp_unix_ms, Some(5));
        assert_eq!(recent.messages[1].timestamp_unix_ms, None);
        assert_eq!(recent.messages[2].timestamp_unix_ms, Some(10));
        assert_eq!(
            recent.messages[2].branch_point.as_deref(),
            Some("native-branch")
        );
        assert_eq!(recent.messages[3].timestamp_unix_ms, Some(20));
        assert!(recent.messages[2].turn_settings.is_some());
        assert_eq!(
            recent.messages[2].turn_usage.as_ref().unwrap().input_tokens,
            Some(42)
        );
    }
}
