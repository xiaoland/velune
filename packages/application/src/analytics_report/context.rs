use super::{
    execution::ExecutionSample,
    observed::{Population, matches_request},
    sessions::{display_label, execution_cold_reloads, turn_diagnostic},
    sum_optional,
};
use crate::{
    Error,
    analytics::{AnalyticsStore, has_earlier_user_turn_in_tx},
};
use std::collections::{BTreeMap, BTreeSet};
use velune_application_api::*;

pub(super) fn context(data: &Population) -> Result<ObservedContext, Error> {
    let samples = data
        .turns
        .iter()
        .map(|(_, sample)| sample.clone())
        .collect::<Vec<_>>();
    Ok(ObservedContext {
        turns: samples.len() as u64,
        occupancy_observed: samples
            .iter()
            .filter(|s| s.turn.context_utilization_ratio.is_some())
            .count() as u64,
        high_pressure: samples
            .iter()
            .filter(|s| s.turn.context_zone == Some(AnalyticsContextZone::High))
            .count() as u64,
        compactions: samples
            .iter()
            .map(|s| u64::from(s.turn.compaction_count))
            .sum(),
        cold_reload_candidates: execution_cold_reloads(&samples, |_| true)?.count,
    })
}

pub(super) fn scoped_turns(data: &Population, filter: &EvidenceFilter) -> Vec<ObservedTurn> {
    let mut gateway = BTreeMap::<&str, (Option<u64>, Option<u64>)>::new();
    for row in data.requests.iter().filter(|r| matches_request(r, filter)) {
        if let Some(id) = row.turn_id.as_deref() {
            let pair = gateway.entry(id).or_default();
            add(&mut pair.0, row.input_tokens);
            add(&mut pair.1, row.output_tokens);
        }
    }
    data.turns
        .iter()
        .filter_map(|(row, sample)| {
            if filter
                .conversation_id
                .as_ref()
                .is_some_and(|id| id != &row.conversation_id)
                || filter.turn_id.as_ref().is_some_and(|id| id != &row.turn_id)
            {
                return None;
            }
            let harness_input = velune_conversation::TurnUsage {
                input_tokens: row.harness_input_tokens,
                split_input: row.runtime_kind == velune_conversation::RuntimeKind::Cohub.id(),
                cache_read_tokens: row.harness_cache_read_tokens,
                cache_write_tokens: row.harness_cache_write_tokens,
                ..Default::default()
            }
            .inclusive_input();
            let (input, output) = match filter.source {
                Some(ObservedSource::Gateway) => *gateway.get(row.turn_id.as_str())?,
                Some(ObservedSource::Harness) => {
                    (row.harness_input_tokens, row.harness_output_tokens)
                }
                None => (
                    row.harness_input_tokens
                        .or(sample.turn.gateway_input_tokens),
                    row.harness_output_tokens
                        .or(sample.turn.gateway_output_tokens),
                ),
            };
            let total_input = match filter.source {
                Some(ObservedSource::Gateway) => input,
                _ => harness_input.or(input),
            };
            Some(ObservedTurn {
                value: sample.turn.clone(),
                input_tokens: input,
                total_tokens: match (total_input, output) {
                    (None, None) => None,
                    _ => Some(
                        total_input
                            .unwrap_or_default()
                            .saturating_add(output.unwrap_or_default()),
                    ),
                },
            })
        })
        .collect()
}

fn add(to: &mut Option<u64>, n: Option<u64>) {
    if let Some(n) = n {
        *to = Some(to.unwrap_or_default().saturating_add(n));
    }
}

pub(super) fn ranks(
    data: &Population,
    turns: &[ObservedTurn],
    filter: &EvidenceFilter,
) -> Result<Vec<ObservedSessionRank>, Error> {
    let mut sessions = BTreeMap::<&str, ObservedSessionRank>::new();
    for turn in turns {
        let value = &turn.value;
        if value.conversation_id.is_empty() {
            continue;
        }
        let rank = sessions
            .entry(&value.conversation_id)
            .or_insert_with(|| ObservedSessionRank {
                conversation_id: value.conversation_id.clone(),
                label: display_label(&value.runtime_name, value.started_at_ms),
                turns: 0,
                input_tokens: None,
                total_tokens: None,
                peak_ratio: None,
                peak_turn_id: None,
                latest_ms: value.ended_at_ms,
            });
        rank.turns += 1;
        rank.latest_ms = rank.latest_ms.max(value.ended_at_ms);
        sum_optional(&mut rank.input_tokens, turn.input_tokens)?;
        sum_optional(&mut rank.total_tokens, turn.total_tokens)?;
        if let Some(ratio) = value.context_utilization_ratio
            && rank.peak_ratio.is_none_or(|old| ratio > old)
        {
            rank.peak_ratio = Some(ratio);
            rank.peak_turn_id = Some(value.turn_id.clone());
        }
    }
    if filter.source == Some(ObservedSource::Gateway) {
        let linked = turns
            .iter()
            .map(|row| row.value.turn_id.as_str())
            .collect::<BTreeSet<_>>();
        for row in data
            .requests
            .iter()
            .filter(|row| matches_request(row, filter))
        {
            let Some(id) = row.conversation_id.as_deref().filter(|id| !id.is_empty()) else {
                continue;
            };
            if row.turn_id.as_deref().is_some_and(|id| linked.contains(id)) {
                continue;
            }
            let rank = sessions.entry(id).or_insert_with(|| ObservedSessionRank {
                conversation_id: id.into(),
                label: display_label(
                    row.runtime_name.as_deref().unwrap_or("运行时"),
                    row.started_at_ms,
                ),
                turns: 0,
                input_tokens: None,
                total_tokens: None,
                peak_ratio: None,
                peak_turn_id: None,
                latest_ms: row.terminal_at_ms,
            });
            sum_optional(&mut rank.input_tokens, row.input_tokens)?;
            sum_optional(&mut rank.total_tokens, row.input_tokens)?;
            sum_optional(&mut rank.total_tokens, row.output_tokens)?;
            rank.latest_ms = rank.latest_ms.max(row.terminal_at_ms);
        }
    }
    Ok(sessions.into_values().collect())
}

pub(super) fn session(
    data: &Population,
    filter: &EvidenceFilter,
    id: &str,
    store: &AnalyticsStore,
) -> Result<Option<ObservedSession>, Error> {
    let turns = scoped_turns(data, filter);
    let Some(rank) = ranks(data, &turns, filter)?
        .into_iter()
        .find(|row| row.conversation_id == id)
    else {
        return Ok(None);
    };
    let ids = turns
        .iter()
        .map(|turn| turn.value.turn_id.as_str())
        .collect::<BTreeSet<_>>();
    let mut samples = data
        .turns
        .iter()
        .map(|(_, sample)| sample)
        .filter(|sample| ids.contains(sample.turn.turn_id.as_str()))
        .collect::<Vec<&ExecutionSample>>();
    samples.sort_by(|a, b| {
        a.turn
            .started_at_ms
            .cmp(&b.turn.started_at_ms)
            .then_with(|| a.turn.turn_id.cmp(&b.turn.turn_id))
    });
    let first_observed_in_range = match samples.first() {
        Some(first) => store.read_transaction(|tx| {
            has_earlier_user_turn_in_tx(tx, id, first.turn.started_at_ms).map(|earlier| !earlier)
        })?,
        None => false,
    };
    let points = samples
        .iter()
        .enumerate()
        .map(|(i, sample)| {
            let prev = i.checked_sub(1).map(|i| samples[i]);
            let diagnostic = turn_diagnostic(prev, sample, samples.get(i + 1).copied());
            ObservedSessionPoint {
                value: diagnostic.point(sample),
                segment_key: format!(
                    "{}/{:?}/{}",
                    sample.turn.runtime_id,
                    sample.turn.model_source,
                    sample
                        .turn
                        .model_record_key
                        .as_deref()
                        .or(sample.turn.model_label.as_deref())
                        .unwrap_or("")
                ),
            }
        })
        .collect();
    Ok(Some(ObservedSession {
        rank,
        points,
        first_observed_in_range,
    }))
}
