use super::{
    context,
    observed::{Population, matches_request, request},
};
use crate::Error;
use serde_json::{Value, json};
use velune_application_api::*;

const PAGE: usize = 100;
const EXPORT_LIMIT: usize = 500;
const EXPORT_BYTES: usize = 256 * 1024;

fn ranked(data: &Population, query: &EvidenceQuery) -> Result<EvidencePage, Error> {
    let mut result = EvidencePage::default();
    match query.kind {
        EvidenceKind::Session => {
            result.sessions = context::ranks(
                data,
                &context::scoped_turns(data, &query.filter),
                &query.filter,
            )?;
            result.sessions.sort_by(|a, b| {
                match query.sort {
                    EvidenceSort::InputTokens => b.input_tokens.cmp(&a.input_tokens),
                    EvidenceSort::TotalTokens => b.total_tokens.cmp(&a.total_tokens),
                    EvidenceSort::PeakContext => b
                        .peak_ratio
                        .partial_cmp(&a.peak_ratio)
                        .unwrap_or(std::cmp::Ordering::Equal),
                    _ => b.latest_ms.cmp(&a.latest_ms),
                }
                .then_with(|| a.conversation_id.cmp(&b.conversation_id))
            });
        }
        EvidenceKind::Turn => {
            result.turns = context::scoped_turns(data, &query.filter);
            result.turns.sort_by(|a, b| {
                match query.sort {
                    EvidenceSort::InputTokens => b.input_tokens.cmp(&a.input_tokens),
                    EvidenceSort::TotalTokens => b.total_tokens.cmp(&a.total_tokens),
                    EvidenceSort::PeakContext => b
                        .value
                        .context_utilization_ratio
                        .partial_cmp(&a.value.context_utilization_ratio)
                        .unwrap_or(std::cmp::Ordering::Equal),
                    EvidenceSort::Latency => {
                        b.value.wall_duration_ms.cmp(&a.value.wall_duration_ms)
                    }
                    _ => b.value.ended_at_ms.cmp(&a.value.ended_at_ms),
                }
                .then_with(|| a.value.turn_id.cmp(&b.value.turn_id))
            });
        }
        EvidenceKind::Request => {
            let mut rows = data
                .requests
                .iter()
                .filter(|row| matches_request(row, &query.filter))
                .collect::<Vec<_>>();
            rows.sort_by(|a, b| {
                match query.sort {
                    EvidenceSort::Latency => b.elapsed_ms.cmp(&a.elapsed_ms),
                    EvidenceSort::FirstOutput => b.first_output_ms.cmp(&a.first_output_ms),
                    EvidenceSort::InputTokens => b.input_tokens.cmp(&a.input_tokens),
                    _ => b.terminal_at_ms.cmp(&a.terminal_at_ms),
                }
                .then_with(|| a.request_id.cmp(&b.request_id))
            });
            result.requests = rows
                .into_iter()
                .cloned()
                .map(request)
                .collect::<Result<_, _>>()?;
        }
    }
    result.total = (result.sessions.len() + result.turns.len() + result.requests.len()) as u64;
    Ok(result)
}

fn select<T>(
    rows: &mut Vec<T>,
    id: impl Fn(&T) -> &str,
    cursor: Option<&str>,
) -> Result<Option<String>, Error> {
    if let Some(cursor) = cursor {
        let start = rows
            .iter()
            .position(|row| id(row) == cursor)
            .ok_or_else(|| Error::invalid("分析分页已失效，请刷新"))?
            + 1;
        rows.drain(..start);
    }
    let next = (rows.len() > PAGE).then(|| id(&rows[PAGE - 1]).to_owned());
    rows.truncate(PAGE);
    Ok(next)
}

pub(super) fn page(data: &Population, query: &EvidenceQuery) -> Result<EvidencePage, Error> {
    let mut result = ranked(data, query)?;
    let cursor = query.cursor.as_deref();
    result.next_cursor = match query.kind {
        EvidenceKind::Session => select(&mut result.sessions, |row| &row.conversation_id, cursor)?,
        EvidenceKind::Turn => select(&mut result.turns, |row| &row.value.turn_id, cursor)?,
        EvidenceKind::Request => select(&mut result.requests, |row| &row.value.request_id, cursor)?,
    };
    Ok(result)
}

pub(super) fn export(
    data: &Population,
    query: &EvidenceQuery,
) -> Result<ObservedDiagnostic, Error> {
    let page = ranked(data, query)?;
    let mut rows = Vec::new();
    match query.kind {
        EvidenceKind::Session => rows.extend(page.sessions.iter().take(EXPORT_LIMIT).map(|r| json!({
            "turns": r.turns, "inputTokens": r.input_tokens, "totalTokens": r.total_tokens, "peakOccupancy": r.peak_ratio,
        }))),
        EvidenceKind::Turn => rows.extend(page.turns.iter().take(EXPORT_LIMIT).map(|r| json!({
            "endMs": r.value.ended_at_ms, "outcome": r.value.outcome, "durationMs": r.value.wall_duration_ms,
            "inputTokens": r.input_tokens, "totalTokens": r.total_tokens, "occupancy": r.value.context_utilization_ratio,
            "compactions": r.value.compaction_count, "toolCalls": r.value.tool_call_count, "modelRequests": r.value.gateway_request_count,
        }))),
        EvidenceKind::Request => rows.extend(page.requests.iter().take(EXPORT_LIMIT).map(|r| json!({
            "endMs": r.value.terminal_at_ms, "outcome": r.value.outcome, "status": r.value.status,
            "attempt": r.value.attempt_index, "durationMs": r.value.elapsed_ms, "ttftMs": r.value.first_output_ms,
            "cacheReadRatio": r.cache_read_ratio, "inputTokens": r.value.input_tokens, "outputTokens": r.value.output_tokens,
            "payloadBytes": r.payload, "timedOut": r.timed_out,
        }))),
    }
    let kind = query.kind;
    let encode = |rows: &[Value]| {
        serde_json::to_string_pretty(&json!({
            "schema": "velune.execution_diagnostic.v3",
            "period": {"fromMs": query.scope.from_ms, "toMs": query.scope.to_ms},
            "kind": kind, "sort": query.sort, "source": query.filter.source, "issue": query.filter.issue,
            "minimumLatencyMs": query.filter.minimum_latency_ms,
            "scopedToProject": query.scope.project_id.is_some(),
            "scopedToAgent": query.scope.runtime_id.is_some(),
            "scopedToProvider": query.scope.provider_id.is_some(),
            "scopedToModel": query.scope.model_key.is_some() || query.filter.provider_model_id.is_some(),
            "scopedToSelection": query.filter.conversation_id.is_some() || query.filter.turn_id.is_some() || query.filter.request_id.is_some(),
            "matched": page.total, "included": rows.len(), "truncated": (rows.len() as u64) < page.total,
            "rows": rows,
        })).map_err(|error| Error::invalid_message(error.to_string()))
    };
    let mut json = encode(&rows)?;
    while json.len() > EXPORT_BYTES {
        rows.truncate(rows.len() / 2);
        json = encode(&rows)?;
    }
    let included = rows.len() as u64;
    Ok(ObservedDiagnostic {
        json,
        matched: page.total,
        included,
        truncated: included < page.total,
    })
}
