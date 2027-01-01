use super::{
    gateway::{AnalyticsAccumulator, CacheHit},
    observed::{Population, payload},
    sum,
};
use crate::{
    Error,
    analytics::{AnalyticsRow, AnalyticsStore, TurnRow, has_earlier_user_turn_in_tx},
};
use std::collections::{BTreeMap, BTreeSet};
use velune_application_api::{
    HarnessComparison, HarnessDistribution, HarnessProfile, ObservedScope,
};

#[derive(Default)]
struct Distribution {
    values: Vec<u64>,
    starts: Vec<u64>,
    changes: Vec<i64>,
    peak: Option<(u64, String)>,
}

impl Distribution {
    fn add(&mut self, id: &str, value: Option<u64>, start: bool, previous: Option<u64>) {
        let Some(value) = value else { return };
        self.values.push(value);
        if self.peak.as_ref().is_none_or(|(peak, _)| value >= *peak) {
            self.peak = Some((value, id.into()));
        }
        if start {
            self.starts.push(value);
        }
        if let Some(previous) = previous {
            // Both counts originate in non-negative SQLite INTEGERs.
            self.changes.push(value as i64 - previous as i64);
        }
    }

    fn finish(mut self) -> HarnessDistribution {
        // Use the same nearest rank as the gateway percentiles, including
        // signed changes. No full sort is needed for a single percentile.
        fn p50<T: Ord + Copy>(samples: &mut [T]) -> Option<T> {
            let index = samples.len().checked_sub(1)? / 2;
            Some(*samples.select_nth_unstable(index).1)
        }
        let (peak, peak_id) = self.peak.unzip();
        HarnessDistribution {
            samples: self.values.len() as u64,
            typical: p50(&mut self.values),
            peak,
            peak_id,
            start_samples: self.starts.len() as u64,
            start_p50: p50(&mut self.starts),
            change_samples: self.changes.len() as u64,
            change_p50: p50(&mut self.changes),
        }
    }
}

#[derive(Default)]
struct Group<'a> {
    profile: HarnessProfile,
    calls: super::prompts::Calls<'a>,
    gateway: AnalyticsAccumulator,
    turn_cache: CacheHit,
    input: Distribution,
    context: Distribution,
    sessions: BTreeSet<&'a str>,
    models: BTreeSet<&'a str>,
    last_seen: Option<i64>,
    latest_request: Option<&'a AnalyticsRow>,
}

impl<'a> Group<'a> {
    fn identify(&mut self, time: i64, name: Option<&str>, kind: Option<&str>) {
        if self.last_seen.is_some_and(|last| time < last) {
            return;
        }
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            name.clone_into(&mut self.profile.name);
            self.last_seen = Some(time);
        }
        if let Some(kind) = kind.filter(|k| !k.is_empty()) {
            kind.clone_into(&mut self.profile.kind);
        }
    }

    fn turn(
        &mut self,
        row: &'a TurnRow,
        start: bool,
        previous: Option<&TurnRow>,
    ) -> Result<(), Error> {
        self.identify(
            row.ended_at_ms,
            Some(&row.runtime_name),
            Some(&row.runtime_kind),
        );
        let profile = &mut self.profile;
        profile.compactions += u64::from(row.compaction_count);
        if !matches!(row.execution_kind.as_str(), "userTurn" | "chat") {
            return Ok(());
        }
        if !row.conversation_id.is_empty() {
            self.sessions.insert(&row.conversation_id);
        }
        if let Some(label) = row.model_label.as_deref().filter(|m| !m.is_empty()) {
            self.models.insert(label);
        }
        self.turn_cache
            .add(row.harness_input_tokens, row.harness_cache_read_tokens)?;
        profile.turns += 1;
        profile.completed_turns += u64::from(row.outcome == "completed");
        profile.tool_calls += u64::from(row.tool_call_count);
        if let Some(window) = row.harness_context_window.filter(|w| *w > 0) {
            profile.window_min = Some(profile.window_min.unwrap_or(window).min(window));
            profile.window_max = Some(profile.window_max.unwrap_or(window).max(window));
        }
        let previous = previous.filter(|p| {
            p.runtime_id == row.runtime_id
                && p.model_source == row.model_source
                && p.model_record_key == row.model_record_key
                && p.model_label == row.model_label
                && (row.model_record_key.is_some() || row.model_label.is_some())
                && p.ended_at_ms <= row.started_at_ms
                && matches!(p.execution_kind.as_str(), "userTurn" | "chat")
        });
        self.context.add(
            &row.turn_id,
            row.harness_context_tokens,
            start,
            previous.and_then(|p| p.harness_context_tokens),
        );
        Ok(())
    }

    fn request(
        &mut self,
        row: &'a AnalyticsRow,
        start: bool,
        previous: Option<&AnalyticsRow>,
    ) -> Result<(), Error> {
        self.identify(
            row.terminal_at_ms,
            row.runtime_name.as_deref(),
            row.runtime_kind.as_deref(),
        );
        self.gateway.add(row)?;
        if !row.provider_model_id.is_empty() {
            self.models.insert(&row.provider_model_id);
        }
        if self
            .latest_request
            .is_none_or(|r| row.terminal_at_ms >= r.terminal_at_ms)
        {
            self.latest_request = Some(row);
        }
        if let Some(p) = payload(row) {
            let totals = &mut self.profile.payload;
            totals.system_tool_bytes = sum(totals.system_tool_bytes, p.system_tool_bytes)?;
            totals.history_bytes = sum(totals.history_bytes, p.history_bytes)?;
            totals.current_input_bytes = sum(totals.current_input_bytes, p.current_input_bytes)?;
            totals.tool_result_bytes = sum(totals.tool_result_bytes, p.tool_result_bytes)?;
            self.profile.payload_samples += 1;
        }
        let previous = previous.filter(|p| {
            p.runtime_id == row.runtime_id
                && p.provider_id == row.provider_id
                && p.model_record_key == row.model_record_key
                && p.provider_model_id == row.provider_model_id
                && p.root_request_id != row.root_request_id
                && row.attempt_index == 1
                && p.terminal_at_ms <= row.started_at_ms
                && p.correlation_gap.is_none()
                && row.correlation_gap.is_none()
        });
        self.input.add(
            &row.request_id,
            row.input_tokens,
            start && row.attempt_index == 1,
            previous.and_then(|p| p.input_tokens),
        );
        Ok(())
    }

    fn finish(self, id: &str) -> Result<HarnessProfile, Error> {
        Ok(HarnessProfile {
            prompts: self.calls.finish()?,
            harness_id: id.into(),
            sessions: self.sessions.len() as u64,
            models: self.models.into_iter().map(str::to_owned).collect(),
            gateway: self.gateway.finish(),
            request_input: self.input.finish(),
            turn_context: self.context.finish(),
            turn_cache_ratio: self.turn_cache.ratio(),
            turn_cache_samples: self.turn_cache.samples,
            latest_request_id: self.latest_request.map(|r| r.request_id.clone()),
            ..self.profile
        })
    }
}

pub(super) fn compare(
    store: &AnalyticsStore,
    scope: &ObservedScope,
    data: &Population,
) -> Result<HarnessComparison, Error> {
    // Legacy analytics runtime_id is AgentHarness.id, not the bound machine or its name.
    let mut groups = BTreeMap::<&str, Group<'_>>::new();
    let mut turns = data.turns.iter().map(|(row, _)| row).collect::<Vec<_>>();
    turns.sort_unstable_by_key(|t| (t.started_at_ms, &t.turn_id));
    let mut linked = BTreeMap::new();
    let mut previous_turn = BTreeMap::new();
    let mut first_turns = store.read_transaction(|tx| {
        let mut first = BTreeSet::new();
        let mut seen = BTreeSet::new();
        for row in turns {
            let id = row.conversation_id.as_str();
            let previous = (!id.is_empty())
                .then(|| previous_turn.insert(id, row))
                .flatten();
            let start = !id.is_empty()
                && matches!(row.execution_kind.as_str(), "userTurn" | "chat")
                && seen.insert(id)
                && row.started_at_ms >= scope.from_ms
                && !has_earlier_user_turn_in_tx(tx, id, row.started_at_ms)?;
            if start {
                first.insert(row.turn_id.as_str());
            }
            linked.insert(row.turn_id.as_str(), row);
            groups
                .entry(&row.runtime_id)
                .or_default()
                .turn(row, start, previous)?;
        }
        Ok(first)
    })?;

    let mut requests = data.requests.iter().collect::<Vec<_>>();
    requests.sort_unstable_by_key(|r| (r.started_at_ms, r.attempt_index, &r.request_id));
    let mut previous_request = BTreeMap::new();
    let mut unassigned_requests = 0;
    for row in requests {
        let turn = row
            .turn_id
            .as_deref()
            .and_then(|id| linked.get(id).copied());
        // Consume the first slot even if this attempt lacks usage. A later tool
        // round trip must never stand in for an unmeasured initial prompt.
        let start = turn.is_some_and(|t| first_turns.remove(t.turn_id.as_str()));
        let Some(id) = row.runtime_id.as_deref().filter(|id| !id.is_empty()) else {
            unassigned_requests += 1;
            continue;
        };
        let group = groups.entry(id).or_default();
        let session = row
            .conversation_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                turn.map(|t| t.conversation_id.as_str())
                    .filter(|s| !s.is_empty())
            });
        let previous = session.and_then(|s| previous_request.insert(s, row));
        if let Some(session) = session
            && row.correlation_gap.is_none()
        {
            group.sessions.insert(session);
        }
        group.calls.add(row, session, turn);
        group.request(row, start && row.correlation_gap.is_none(), previous)?;
    }
    let mut profiles = groups
        .into_iter()
        .map(|(id, group)| group.finish(id))
        .collect::<Result<Vec<_>, _>>()?;
    profiles.retain(|p| p.gateway.request_count > 0 || p.turns > 0);
    profiles.sort_by_key(|p| {
        std::cmp::Reverse((
            p.prompts.as_ref().map(|r| (r.requests, r.latest_ms)),
            p.gateway.request_count,
            p.turns,
        ))
    });
    Ok(HarnessComparison {
        profiles,
        unassigned_requests,
    })
}
