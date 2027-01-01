use super::execution::{ExecutionSample, project_turns};
use super::sessions::{TurnDiagnostic, turn_diagnostic};
use crate::Error;
use crate::analytics::{
    AnalyticsStore, count_unlinked_turns_in_tx, session_ids_in_tx, session_turns_in_tx,
};
use serde::Serialize;
use velune_application_api::records::{
    AnalyticsContextSource, AnalyticsContextZone, ExecutionAnalyticsKind,
    ExecutionAnalyticsOutcome, ExecutionDiagnosticExport,
};

pub(super) const SCHEMA_VERSION: &str = "velune.execution_diagnostic.v1";
pub(super) const MAX_EXPORT_SESSIONS: u32 = 50;
pub(super) const MAX_EXPORT_TURNS: u32 = 1_000;
pub(super) const MAX_EXPORT_TURNS_PER_SESSION: u32 = 200;
pub(super) const MAX_EXPORT_BYTES: usize = 256 * 1024;

#[derive(Default, Serialize)]
struct Truncation {
    session_limit: bool,
    turn_limit: bool,
    byte_limit: bool,
}

#[derive(Serialize)]
struct DiagnosticPayload {
    schema_version: &'static str,
    from_ms: i64,
    to_ms: i64,
    truncated: bool,
    truncation: Truncation,
    unlinked_turn_count: u64,
    dropped_count: u64,
    storage_warning: bool,
    sessions: Vec<DiagnosticSession>,
}

#[derive(Serialize)]
struct DiagnosticSession {
    turns: Vec<DiagnosticTurn>,
}

#[derive(Serialize)]
struct DiagnosticTurn {
    started_at_ms: i64,
    wall_duration_ms: u64,
    execution_kind: ExecutionAnalyticsKind,
    outcome: ExecutionAnalyticsOutcome,
    gateway_model_active_ms: Option<u64>,
    human_wait_ms: u64,
    observed_tool_active_ms: Option<u64>,
    unattributed_ms: u64,
    tool_call_count: u32,
    tool_failed_count: u32,
    gateway_request_count: u32,
    gateway_failover_count: u32,
    runtime_retry_count: u32,
    compaction_count: u32,
    context_tokens: Option<u64>,
    context_window: Option<u64>,
    context_zone: AnalyticsContextZone,
    context_source: AnalyticsContextSource,
    context_drop_tokens: Option<u64>,
    idle_gap_ms: Option<u64>,
    cache_input_tokens: Option<u64>,
    cache_hit_ratio: Option<f64>,
    cache_cold_reload_uncached_tokens: Option<u64>,
}

impl DiagnosticTurn {
    fn new(sample: &ExecutionSample, diagnostic: TurnDiagnostic) -> Self {
        let turn = &sample.turn;
        Self {
            started_at_ms: turn.started_at_ms,
            wall_duration_ms: turn.wall_duration_ms,
            execution_kind: turn.execution_kind,
            outcome: turn.outcome,
            gateway_model_active_ms: turn.gateway_model_active_ms,
            human_wait_ms: turn.human_wait_ms,
            observed_tool_active_ms: turn.observed_tool_active_ms,
            unattributed_ms: turn.unattributed_ms,
            tool_call_count: turn.tool_call_count,
            tool_failed_count: turn.tool_failed_count,
            gateway_request_count: turn.gateway_request_count,
            gateway_failover_count: turn.gateway_failover_count,
            runtime_retry_count: turn.runtime_retry_count,
            compaction_count: turn.compaction_count,
            context_tokens: turn.context_tokens,
            context_window: turn.context_window,
            context_zone: turn.context_zone.unwrap_or_default(),
            context_source: turn.context_source.unwrap_or_default(),
            context_drop_tokens: diagnostic.context_drop_tokens,
            idle_gap_ms: diagnostic.idle_gap_ms,
            cache_input_tokens: sample.cache.map(|cache| cache.input_tokens),
            cache_hit_ratio: sample.cache.and_then(|cache| cache.hit_ratio()),
            cache_cold_reload_uncached_tokens: diagnostic.cache_cold_reload_uncached_tokens,
        }
    }
}

pub(super) fn export_execution_diagnostic(
    store: &AnalyticsStore,
    from_ms: i64,
    to_ms: i64,
    conversation_id: Option<&str>,
) -> Result<ExecutionDiagnosticExport, Error> {
    let (sessions, truncation, unlinked_turn_count) = store.read_transaction(|tx| {
        let ids = match conversation_id {
            Some(id) => vec![id.to_owned()],
            None => session_ids_in_tx(tx, from_ms, to_ms, MAX_EXPORT_SESSIONS + 1)?,
        };
        let mut truncation = Truncation {
            session_limit: ids.len() > MAX_EXPORT_SESSIONS as usize,
            ..Default::default()
        };
        let mut sessions = Vec::new();
        let mut remaining_turns = MAX_EXPORT_TURNS;
        for id in ids.iter().take(MAX_EXPORT_SESSIONS as usize) {
            if remaining_turns == 0 {
                truncation.turn_limit = true;
                break;
            }
            let len = remaining_turns.min(MAX_EXPORT_TURNS_PER_SESSION);
            let rows = session_turns_in_tx(tx, id, from_ms, to_ms, Some(len + 1))?;
            if rows.is_empty() {
                continue;
            }
            let samples = project_turns(tx, rows)?;
            truncation.turn_limit |= samples.len() > len as usize;
            let turns: Vec<_> = samples
                .iter()
                .take(len as usize)
                .enumerate()
                .map(|(index, sample)| {
                    let prev = index.checked_sub(1).map(|prev| &samples[prev]);
                    let diagnostic = turn_diagnostic(prev, sample, samples.get(index + 1));
                    DiagnosticTurn::new(sample, diagnostic)
                })
                .collect();
            remaining_turns -= turns.len() as u32;
            sessions.push(DiagnosticSession { turns });
        }
        let unlinked_turn_count = if conversation_id.is_none() {
            count_unlinked_turns_in_tx(tx, from_ms, to_ms)?
        } else {
            0
        };
        Ok((sessions, truncation, unlinked_turn_count))
    })?;
    let payload = DiagnosticPayload {
        schema_version: SCHEMA_VERSION,
        from_ms,
        to_ms,
        truncated: truncation.session_limit || truncation.turn_limit,
        truncation,
        unlinked_turn_count,
        dropped_count: store.dropped(),
        storage_warning: store.warning().is_some(),
        sessions,
    };
    encode_bounded(payload)
}

fn encode_bounded(mut payload: DiagnosticPayload) -> Result<ExecutionDiagnosticExport, Error> {
    let mut json = serde_json::to_string(&payload)?;
    if json.len() > MAX_EXPORT_BYTES {
        let mut excess = json.len() - MAX_EXPORT_BYTES;
        payload.truncated = true;
        payload.truncation.byte_limit = true;
        while excess > 0 {
            let Some(session) = payload.sessions.last_mut() else {
                break;
            };
            if let Some(turn) = session.turns.pop() {
                excess = excess.saturating_sub(serde_json::to_string(&turn)?.len());
            }
            if session.turns.is_empty() {
                payload.sessions.pop();
            }
        }
        json = serde_json::to_string(&payload)?;
    }
    Ok(ExecutionDiagnosticExport {
        schema_version: SCHEMA_VERSION.into(),
        json,
        truncated: payload.truncated,
    })
}
