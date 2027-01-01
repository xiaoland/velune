use super::execution::{ExecutionAccumulator, ExecutionSample, by_context_zone, project_turns};
use super::sum;
use crate::Error;
use crate::analytics::{
    AnalyticsStore, count_unlinked_turns_in_tx, has_earlier_user_turn_in_tx, session_ids_in_tx,
    session_turns_in_tx,
};
use chrono::{DateTime, Utc};
use rusqlite::Transaction;
use std::collections::{BTreeMap, BTreeSet};
use velune_application_api::records::*;

const MAX_SESSIONS: u32 = 200;
const MAX_TURNS_PER_SESSION: usize = 200;
const COLD_RELOAD_IDLE_MS: u64 = 300_000;

pub(super) fn session_analytics_query(
    store: &AnalyticsStore,
    query: SessionAnalyticsQuery,
) -> Result<SessionAnalyticsReport, Error> {
    if query.from_ms >= query.to_ms || query.session_limit == 0 {
        return Err(Error::invalid("会话分析查询范围无效"));
    }
    let limit = query.session_limit.min(MAX_SESSIONS);
    let (sessions, sessions_truncated, unlinked_turn_count) = store.read_transaction(|tx| {
        let ids = session_ids_in_tx(tx, query.from_ms, query.to_ms, limit + 1)?;
        let sessions_truncated = ids.len() > limit as usize;
        let mut sessions = Vec::with_capacity(ids.len().min(limit as usize));
        for id in ids.iter().take(limit as usize) {
            if let Some(session) = load_session(tx, id, query.from_ms, query.to_ms)? {
                sessions.push(session);
            }
        }
        Ok((
            sessions,
            sessions_truncated,
            count_unlinked_turns_in_tx(tx, query.from_ms, query.to_ms)?,
        ))
    })?;
    Ok(SessionAnalyticsReport {
        from_ms: query.from_ms,
        to_ms: query.to_ms,
        sessions,
        sessions_truncated,
        unlinked_turn_count,
        storage_warning: store.warning(),
        dropped_count: store.dropped(),
    })
}

pub(super) fn compare_sessions(
    store: &AnalyticsStore,
    left_conversation_id: &str,
    right_conversation_id: &str,
    from_ms: i64,
    to_ms: i64,
) -> Result<Option<SessionComparisonReport>, Error> {
    if from_ms >= to_ms || left_conversation_id.is_empty() || right_conversation_id.is_empty() {
        return Err(Error::invalid("会话对比查询范围无效"));
    }
    let pair = store.read_transaction(|tx| {
        let left = load_session(tx, left_conversation_id, from_ms, to_ms)?;
        let right = load_session(tx, right_conversation_id, from_ms, to_ms)?;
        Ok(left.zip(right))
    })?;
    Ok(pair.map(|(left, right)| SessionComparisonReport {
        from_ms,
        to_ms,
        left,
        right,
        storage_warning: store.warning(),
        dropped_count: store.dropped(),
    }))
}

fn load_session(
    tx: &Transaction<'_>,
    conversation_id: &str,
    from_ms: i64,
    to_ms: i64,
) -> Result<Option<SessionAnalyticsSummary>, Error> {
    let rows = session_turns_in_tx(tx, conversation_id, from_ms, to_ms, None)?;
    let Some(first) = rows.first() else {
        return Ok(None);
    };
    let briefing_tax_confirmed = match rows
        .iter()
        .find(|row| matches!(row.execution_kind.as_str(), "userTurn" | "chat"))
    {
        Some(turn) => !has_earlier_user_turn_in_tx(tx, conversation_id, turn.started_at_ms)?,
        None => false,
    };
    let display_label = display_label(&first.runtime_name, first.started_at_ms);
    let samples = project_turns(tx, rows)?;
    Ok(Some(session_summary(
        conversation_id,
        display_label,
        briefing_tax_confirmed,
        &samples,
    )?))
}

pub(super) fn display_label(runtime_name: &str, started_at_ms: i64) -> String {
    let name = runtime_name.trim();
    let name = if name.is_empty() || name.contains(['/', '\\']) {
        "运行时"
    } else {
        name
    };
    let name: String = name.chars().take(80).collect();
    let tag = DateTime::<Utc>::from_timestamp_millis(started_at_ms).map_or_else(
        || started_at_ms.to_string(),
        |date| date.format("%m-%d %H:%M:%S UTC").to_string(),
    );
    format!("{name}  {tag}")
}

fn session_summary(
    conversation_id: &str,
    display_label: String,
    briefing_tax_confirmed: bool,
    samples: &[ExecutionSample],
) -> Result<SessionAnalyticsSummary, Error> {
    let runtime_ids = samples
        .iter()
        .map(|sample| &sample.turn.runtime_id)
        .collect::<BTreeSet<_>>();
    let mut seen_names = BTreeSet::new();
    let runtime_names = samples
        .iter()
        .map(|sample| &sample.turn.runtime_name)
        .filter(|&name| seen_names.insert(name))
        .cloned()
        .collect();
    let briefing_tax_ratio = samples
        .iter()
        .find(|sample| sample.turn.execution_kind == ExecutionAnalyticsKind::UserTurn)
        .filter(|_| briefing_tax_confirmed)
        .and_then(|sample| sample.turn.context_utilization_ratio);

    let mut newest_first = samples
        .iter()
        .map(|sample| &sample.turn)
        .collect::<Vec<_>>();
    newest_first.sort_unstable_by(|a, b| {
        b.ended_at_ms
            .cmp(&a.ended_at_ms)
            .then_with(|| a.turn_id.cmp(&b.turn_id))
    });
    let mut totals = ExecutionAccumulator::default();
    for turn in &newest_first {
        totals.add(turn)?;
    }

    let mut turns = Vec::with_capacity(samples.len().min(MAX_TURNS_PER_SESSION));
    let mut cold_reloads = ColdReloadTotals::default();
    for (index, sample) in samples.iter().enumerate() {
        let prev = index.checked_sub(1).map(|previous| &samples[previous]);
        let next = samples.get(index + 1);
        let diagnostic = turn_diagnostic(prev, sample, next);
        cold_reloads.add(diagnostic.cache_cold_reload_uncached_tokens)?;
        if turns.len() < MAX_TURNS_PER_SESSION {
            turns.push(diagnostic.point(sample));
        }
    }
    Ok(SessionAnalyticsSummary {
        conversation_id: conversation_id.to_owned(),
        display_label,
        runtime_names,
        is_multi_runtime: runtime_ids.len() > 1,
        started_at_ms: samples[0].turn.started_at_ms,
        ended_at_ms: newest_first[0].ended_at_ms,
        totals: totals.finish(),
        by_context_zone: by_context_zone(newest_first)?,
        briefing_tax_confirmed,
        briefing_tax_ratio,
        cache_cold_reload_count: cold_reloads.count,
        cache_cold_reload_uncached_tokens: cold_reloads.uncached_tokens,
        turns,
        turns_truncated: samples.len() > MAX_TURNS_PER_SESSION,
    })
}

#[derive(Default)]
pub(super) struct ColdReloadTotals {
    pub(super) count: u64,
    pub(super) uncached_tokens: u64,
}

impl ColdReloadTotals {
    fn add(&mut self, candidate: Option<u64>) -> Result<(), Error> {
        if let Some(tokens) = candidate {
            self.count += 1;
            self.uncached_tokens = sum(self.uncached_tokens, tokens)?;
        }
        Ok(())
    }
}

pub(super) fn execution_cold_reloads(
    samples: &[ExecutionSample],
    includes: impl Fn(&ExecutionTurnSummary) -> bool,
) -> Result<ColdReloadTotals, Error> {
    let mut sessions = BTreeMap::<&str, Vec<&ExecutionSample>>::new();
    for sample in samples {
        let id = &sample.turn.conversation_id;
        if !id.is_empty() {
            sessions.entry(id).or_default().push(sample);
        }
    }
    let mut totals = ColdReloadTotals::default();
    for turns in sessions.values_mut() {
        turns.sort_unstable_by(|a, b| {
            a.turn
                .started_at_ms
                .cmp(&b.turn.started_at_ms)
                .then_with(|| a.turn.turn_id.cmp(&b.turn.turn_id))
        });
        for pair in turns.windows(2) {
            if includes(&pair[1].turn) {
                totals.add(cache_cold_reload(pair[0], pair[1]))?;
            }
        }
    }
    Ok(totals)
}

pub(super) struct TurnDiagnostic {
    pub(super) context_drop_tokens: Option<u64>,
    pub(super) idle_gap_ms: Option<u64>,
    pub(super) cache_cold_reload_uncached_tokens: Option<u64>,
}

impl TurnDiagnostic {
    pub(super) fn point(self, sample: &ExecutionSample) -> SessionTurnPoint {
        let turn = &sample.turn;
        SessionTurnPoint {
            turn_id: turn.turn_id.clone(),
            runtime_id: turn.runtime_id.clone(),
            runtime_name: turn.runtime_name.clone(),
            model_label: turn.model_label.clone(),
            execution_kind: turn.execution_kind,
            outcome: turn.outcome,
            started_at_ms: turn.started_at_ms,
            ended_at_ms: turn.ended_at_ms,
            wall_duration_ms: turn.wall_duration_ms,
            context_tokens: turn.context_tokens,
            context_window: turn.context_window,
            context_utilization_ratio: turn.context_utilization_ratio,
            context_zone: turn.context_zone.unwrap_or_default(),
            context_source: turn.context_source.unwrap_or_default(),
            compaction_count: turn.compaction_count,
            context_drop_tokens: self.context_drop_tokens,
            idle_gap_ms: self.idle_gap_ms,
            cache_input_tokens: sample.cache.map(|cache| cache.input_tokens),
            cache_hit_ratio: sample.cache.and_then(|cache| cache.hit_ratio()),
            cache_cold_reload: self.cache_cold_reload_uncached_tokens.is_some(),
            cache_cold_reload_uncached_tokens: self.cache_cold_reload_uncached_tokens,
        }
    }
}

pub(super) fn turn_diagnostic(
    prev: Option<&ExecutionSample>,
    current: &ExecutionSample,
    next: Option<&ExecutionSample>,
) -> TurnDiagnostic {
    let prev_in_segment = prev.filter(|prev| same_segment(prev, current));
    let next_in_segment = next.filter(|next| same_segment(current, next));
    TurnDiagnostic {
        context_drop_tokens: compaction_drop(prev_in_segment, current, next_in_segment),
        idle_gap_ms: prev.map(|prev| idle_gap_ms(prev, current)),
        cache_cold_reload_uncached_tokens: prev_in_segment
            .and_then(|prev| cache_cold_reload(prev, current)),
    }
}

fn same_segment(a: &ExecutionSample, b: &ExecutionSample) -> bool {
    a.turn.runtime_id == b.turn.runtime_id
        && a.turn.model_record_key == b.turn.model_record_key
        && a.turn.model_label == b.turn.model_label
}

fn compacted(sample: &ExecutionSample) -> bool {
    let turn = &sample.turn;
    if turn.execution_kind == ExecutionAnalyticsKind::ContextMaintenance {
        match turn.outcome {
            ExecutionAnalyticsOutcome::Completed => return true,
            ExecutionAnalyticsOutcome::Failed | ExecutionAnalyticsOutcome::Cancelled => {
                return false;
            }
            ExecutionAnalyticsOutcome::Unknown => {}
        }
    }
    turn.compaction_count > 0
}

fn compaction_drop(
    prev: Option<&ExecutionSample>,
    current: &ExecutionSample,
    next: Option<&ExecutionSample>,
) -> Option<u64> {
    if !compacted(current) {
        return None;
    }
    let before = prev.and_then(|sample| sample.turn.context_tokens);
    let at = current.turn.context_tokens;
    let drop = |before: Option<u64>, after: Option<u64>| {
        Some(before?.saturating_sub(after?)).filter(|tokens| *tokens > 0)
    };
    drop(before, at).or_else(|| {
        let next = next?;
        let after = next.turn.context_tokens;
        if compacted(next) && drop(at, after).is_some() {
            return None;
        }
        drop(at.or(before), after)
    })
}

fn idle_gap_ms(prev: &ExecutionSample, current: &ExecutionSample) -> u64 {
    current
        .turn
        .started_at_ms
        .max(prev.turn.ended_at_ms)
        .abs_diff(prev.turn.ended_at_ms)
}

fn cache_cold_reload(prev: &ExecutionSample, current: &ExecutionSample) -> Option<u64> {
    if !same_segment(prev, current) || idle_gap_ms(prev, current) < COLD_RELOAD_IDLE_MS {
        return None;
    }
    let previous = prev.cache?;
    let now = current.cache?;
    let warm = previous
        .read_tokens
        .is_some_and(|tokens| u128::from(tokens) * 5 >= u128::from(previous.input_tokens) * 2);
    if previous.input_tokens < 10_000 && !warm {
        return None;
    }
    let uncached = now.uncached_tokens?;
    let hit_drop = previous
        .read_tokens
        .zip(now.read_tokens)
        .is_some_and(|(before, after)| {
            let before = u128::from(before) * u128::from(now.input_tokens);
            let after = u128::from(after) * u128::from(previous.input_tokens);
            let denominator = u128::from(previous.input_tokens) * u128::from(now.input_tokens);
            let threshold = (denominator / 10) * 3 + (denominator % 10 * 3).div_ceil(10);
            before.saturating_sub(after) >= threshold
        });
    (hit_drop || uncached >= now.input_tokens.div_ceil(2)).then_some(uncached)
}
