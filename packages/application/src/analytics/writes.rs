use super::{TurnAnalyticsRecord, rates::Rates};
use rusqlite::{Connection, params};
use velune_gateway::{AnalyticsOutcome, AnalyticsRecord, Protocol};

fn integer(value: Option<u64>) -> Result<Option<i64>, rusqlite::Error> {
    value
        .map(i64::try_from)
        .transpose()
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}
pub(super) fn insert(
    db: &Connection,
    r: &AnalyticsRecord,
    rates: &Rates,
) -> Result<(), rusqlite::Error> {
    let protocol = match r.protocol {
        Protocol::ChatCompletions => "chatCompletions",
        Protocol::Responses => "responses",
        Protocol::Messages => "messages",
        Protocol::Gemini => Protocol::Gemini.id(),
    };
    let outcome = match r.outcome {
        AnalyticsOutcome::Completed => "completed",
        AnalyticsOutcome::Incomplete => "incomplete",
        AnalyticsOutcome::Failed => "failed",
        AnalyticsOutcome::Cancelled => "cancelled",
        AnalyticsOutcome::Rejected => "rejected",
    };
    let cost = rates.estimate(r);
    db.execute(
        "INSERT INTO request_usage VALUES (
            ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,
            CASE WHEN ?32 = '' THEN COALESCE(
                (SELECT project_id FROM turn_execution WHERE turn_id = ?29), ?32
            ) ELSE ?32 END, ?,?,?,?,?,?,?,?,?
        )",
        params![
            r.request_id,
            r.provider_id,
            r.provider_name,
            r.model_record_key,
            r.provider_model_id,
            protocol,
            r.started_at_ms,
            r.terminal_at_ms,
            integer(Some(r.elapsed_ms))?,
            integer(r.first_output_ms)?,
            integer(r.terminal_elapsed_ms)?,
            r.status,
            outcome,
            integer(r.usage.input)?,
            integer(r.usage.output)?,
            integer(r.usage.reasoning_output)?,
            integer(r.usage.cached_input)?,
            integer(r.usage.cache_read_input)?,
            integer(r.usage.cache_creation_input)?,
            r.usage_reported,
            r.usage_complete,
            integer(r.usage.uncached_input)?,
            r.root_request_id,
            r.attempt_index,
            r.runtime_id,
            r.runtime_name,
            r.runtime_kind,
            r.conversation_id,
            r.turn_id,
            r.execution_location,
            r.correlation_gap,
            r.project_id,
            integer(cost.as_ref().map(|(amount, _)| *amount))?,
            cost.as_ref().map(|(_, rate)| rate.currency.as_str()),
            cost.as_ref().map(|(_, rate)| rate.version.as_str()),
            integer(r.payload_bytes.map(|value| value.system_tools))?,
            integer(r.payload_bytes.map(|value| value.current_input))?,
            integer(r.payload_bytes.map(|value| value.history))?,
            integer(r.payload_bytes.map(|value| value.tool_results))?,
            r.timed_out,
            r.prompt
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
        ],
    )?;
    Ok(())
}

pub(super) fn insert_turn(
    db: &mut Connection,
    record: &TurnAnalyticsRecord,
) -> rusqlite::Result<()> {
    let tx = db.transaction()?;
    let turn = &record.turn;
    tx.execute(
        "INSERT INTO turn_execution VALUES (
            ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,
            ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?
        )",
        params![
            turn.turn_id,
            turn.activity_id,
            turn.execution_id,
            turn.conversation_id,
            turn.runtime_id,
            turn.runtime_name,
            turn.runtime_kind,
            turn.execution_location,
            turn.execution_kind,
            turn.model_source,
            turn.model_record_key,
            turn.model_label,
            turn.effort,
            turn.permission_mode,
            turn.started_at_ms,
            turn.ended_at_ms,
            turn.wall_duration_ms,
            turn.human_wait_ms,
            turn.observed_tool_active_ms,
            turn.human_wait_intervals_json,
            turn.tool_intervals_json,
            turn.outcome,
            turn.tool_call_count,
            turn.tool_failed_count,
            turn.compaction_count,
            turn.runtime_failure_count,
            turn.runtime_retry_count,
            turn.sub_agent_count,
            turn.background_task_count,
            turn.harness_input_tokens,
            turn.harness_output_tokens,
            turn.harness_cache_read_tokens,
            turn.harness_cache_write_tokens,
            turn.harness_reasoning_tokens,
            turn.harness_context_tokens,
            turn.harness_context_window,
            turn.harness_session_cost_micro_usd,
            turn.gateway_correlation_gap,
            turn.project_id,
        ],
    )?;
    {
        let mut statement = tx.prepare("INSERT INTO turn_activity VALUES (?,?,?,?,?,?,?,?,?,?)")?;
        for activity in &record.activities {
            let label = match activity.label.char_indices().nth(120) {
                Some((end, _)) => &activity.label[..end],
                None => activity.label.as_str(),
            };
            statement.execute(params![
                turn.turn_id,
                activity.seq,
                activity.kind,
                label,
                activity.status,
                activity.started_at_ms,
                activity.ended_at_ms,
                activity.duration_ms,
                activity.reference_id,
                integer(activity.output_bytes)?,
            ])?;
        }
    }
    if let Some(project) = turn.project_id.as_deref().filter(|id| !id.is_empty()) {
        tx.execute(
            "UPDATE request_usage SET project_id = ?1 WHERE turn_id = ?2 AND project_id = ''",
            params![project, turn.turn_id],
        )?;
    }
    tx.commit()
}
