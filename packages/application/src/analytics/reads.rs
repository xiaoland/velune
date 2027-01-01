use super::schema::{REQUEST_V1_COLUMNS, activity_columns, turn_columns};
use super::{AnalyticsRow, AnalyticsStore, TurnActivityRow, TurnDetail, TurnFilter, TurnRow, WAIT};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, params, params_from_iter,
    types::Value,
};
use std::collections::BTreeSet;

impl AnalyticsStore {
    pub(crate) fn read_transaction<T: Default>(
        &self,
        read: impl FnOnce(&Transaction<'_>) -> Result<T, crate::Error>,
    ) -> Result<T, crate::Error> {
        self.barrier()?;
        if self.sender.is_none() {
            return Ok(T::default());
        }
        let mut db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(database_error)?;
        db.busy_timeout(WAIT).map_err(database_error)?;
        let tx = db.transaction().map_err(database_error)?;
        read(&tx)
    }

    pub(crate) fn session_usage_before(
        &self,
        conversation_id: &str,
        runtime_id: &str,
        cutoff: i64,
    ) -> Result<crate::conversation::TurnUsage, crate::Error> {
        self.read_transaction(|tx| {
            tx.query_row(
                "WITH earlier AS (
                    SELECT harness_input_tokens, harness_cache_read_tokens, harness_output_tokens,
                           harness_reasoning_tokens, harness_session_cost_micro_usd, ended_at_ms, turn_id,
                           harness_cache_write_tokens, runtime_kind
                      FROM turn_execution
                     WHERE conversation_id = ?1 AND runtime_id = ?2 AND ended_at_ms < ?3
                       AND execution_kind IN ('userTurn', 'chat')
                 )
                 SELECT SUM(CASE WHEN runtime_kind = ?4 THEN
                            harness_input_tokens + COALESCE(harness_cache_read_tokens, 0) +
                            COALESCE(harness_cache_write_tokens, 0)
                        ELSE harness_input_tokens END),
                        CASE WHEN COUNT(*) = COUNT(harness_cache_read_tokens)
                             THEN SUM(harness_cache_read_tokens) END,
                        SUM(harness_output_tokens), SUM(harness_reasoning_tokens),
                        (SELECT harness_session_cost_micro_usd FROM earlier
                          WHERE harness_session_cost_micro_usd IS NOT NULL
                          ORDER BY ended_at_ms DESC, turn_id DESC LIMIT 1)
                   FROM earlier",
                params![conversation_id, runtime_id, cutoff, velune_conversation::RuntimeKind::Cohub.id()],
                |row| {
                    Ok(crate::conversation::TurnUsage {
                        input_tokens: row.get(0)?,
                        cache_read_tokens: row.get(1)?,
                        output_tokens: row.get(2)?,
                        reasoning_tokens: row.get(3)?,
                        session_cost_micro_usd: row.get(4)?,
                        ..Default::default()
                    })
                },
            )
            .map_err(database_error)
        })
    }

    pub(crate) fn visit(
        &self,
        from_ms: i64,
        to_ms: i64,
        provider_id: Option<&str>,
        model_key: Option<&str>,
        mut visitor: impl FnMut(AnalyticsRow) -> Result<(), crate::Error>,
    ) -> Result<(), crate::Error> {
        self.read_transaction(|tx| {
            let mut predicate = String::from("WHERE terminal_at_ms >= ? AND terminal_at_ms < ?");
            let mut values = vec![from_ms.into(), to_ms.into()];
            equality_filter(&mut predicate, &mut values, "provider_id", provider_id);
            equality_filter(&mut predicate, &mut values, "model_record_key", model_key);
            let query = request_query(&format!(
                "{predicate} ORDER BY terminal_at_ms DESC, request_id DESC"
            ));
            let mut statement = tx.prepare(&query).map_err(database_error)?;
            let rows = statement
                .query_map(params_from_iter(values), AnalyticsRow::from_sql)
                .map_err(database_error)?;
            for row in rows {
                visitor(row.map_err(database_error)?)?;
            }
            Ok(())
        })
    }

    pub(crate) fn request_detail(
        &self,
        id: &str,
    ) -> Result<Option<super::RequestDetail>, crate::Error> {
        self.read_transaction(|tx| {
            let row = tx
                .query_row(
                    &request_projection("WHERE request_id = ?1", true),
                    [id],
                    AnalyticsRow::from_sql,
                )
                .optional()
                .map_err(database_error)?;
            let Some(row) = row else { return Ok(None) };
            let mut statement = tx
                .prepare(&request_query(
                    "WHERE root_request_id = ?1 OR (root_request_id IS NULL AND request_id = ?1)
                 ORDER BY attempt_index, started_at_ms, request_id",
                ))
                .map_err(database_error)?;
            let chain = statement
                .query_map([&row.root_request_id], AnalyticsRow::from_sql)
                .and_then(|rows| rows.collect())
                .map_err(database_error)?;
            let linked = match &row.turn_id {
                Some(id) => tx
                    .query_row(
                        "SELECT turn_id, harness_context_window FROM turn_execution WHERE turn_id = ?1",
                        [id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()
                    .map_err(database_error)?,
                None => None,
            };
            Ok(Some((row, chain, linked)))
        })
    }

    pub(crate) fn read_turn_detail(
        &self,
        turn_id: &str,
    ) -> Result<Option<TurnDetail>, crate::Error> {
        self.read_transaction(|tx| {
            let turn = tx
                .query_row(
                    &format!(
                        "SELECT {} FROM turn_execution WHERE turn_id = ?1",
                        turn_columns()
                    ),
                    [turn_id],
                    TurnRow::from_sql,
                )
                .optional()
                .map_err(database_error)?;
            let Some(turn) = turn else {
                return Ok(None);
            };
            let mut statement = tx
                .prepare(&format!(
                    "SELECT {} FROM turn_activity WHERE turn_id = ?1 ORDER BY seq",
                    activity_columns(),
                ))
                .map_err(database_error)?;
            let activities = statement
                .query_map([turn_id], TurnActivityRow::from_sql)
                .and_then(|rows| rows.collect())
                .map_err(database_error)?;
            let requests = requests_for_turns(tx, &[turn_id]).map_err(database_error)?;
            Ok(Some((turn, activities, requests)))
        })
    }
}

pub(crate) fn scoped_requests(
    tx: &Transaction<'_>,
    scope: &velune_application_api::ObservedScope,
    include_prompt: bool,
) -> Result<Vec<AnalyticsRow>, crate::Error> {
    let mut predicate = String::from("WHERE terminal_at_ms >= ? AND terminal_at_ms < ?");
    let mut values = vec![scope.from_ms.into(), scope.to_ms.into()];
    equality_filter(
        &mut predicate,
        &mut values,
        "provider_id",
        scope.provider_id.as_deref(),
    );
    equality_filter(
        &mut predicate,
        &mut values,
        "model_record_key",
        scope.model_key.as_deref(),
    );
    equality_filter(
        &mut predicate,
        &mut values,
        "COALESCE(runtime_id, '')",
        scope.runtime_id.as_deref(),
    );
    let mut statement = tx
        .prepare(&request_projection(&predicate, include_prompt))
        .map_err(database_error)?;
    statement
        .query_map(params_from_iter(values), AnalyticsRow::from_sql)
        .and_then(|rows| rows.collect())
        .map_err(database_error)
}

fn equality_filter(
    predicate: &mut String,
    values: &mut Vec<Value>,
    column: &str,
    value: Option<&str>,
) {
    if let Some(value) = value {
        predicate.push_str(" AND ");
        predicate.push_str(column);
        predicate.push_str(" = ?");
        values.push(value.to_owned().into());
    }
}

pub(crate) fn visit_turns_in_tx(
    tx: &Transaction<'_>,
    from_ms: i64,
    to_ms: i64,
    filter: &TurnFilter,
    mut visitor: impl FnMut(TurnRow) -> Result<(), crate::Error>,
) -> Result<(), crate::Error> {
    let mut query = format!(
        "SELECT {} FROM turn_execution WHERE ended_at_ms >= ? AND ended_at_ms < ?",
        turn_columns()
    );
    let mut values = vec![from_ms.into(), to_ms.into()];
    equality_filter(
        &mut query,
        &mut values,
        "conversation_id",
        filter.conversation_id.as_deref(),
    );
    equality_filter(
        &mut query,
        &mut values,
        "runtime_id",
        filter.runtime_id.as_deref(),
    );
    query.push_str(" ORDER BY ended_at_ms DESC, turn_id");
    let mut statement = tx.prepare(&query).map_err(database_error)?;
    let rows = statement
        .query_map(params_from_iter(values), TurnRow::from_sql)
        .map_err(database_error)?;
    for row in rows {
        visitor(row.map_err(database_error)?)?;
    }
    Ok(())
}

pub(crate) fn session_ids_in_tx(
    tx: &Transaction<'_>,
    from_ms: i64,
    to_ms: i64,
    limit: u32,
) -> Result<Vec<String>, crate::Error> {
    let mut statement = tx
        .prepare(
            "SELECT conversation_id FROM turn_execution
         WHERE conversation_id <> '' AND started_at_ms >= ?1 AND started_at_ms < ?2
         GROUP BY conversation_id ORDER BY MAX(started_at_ms) DESC, conversation_id LIMIT ?3",
        )
        .map_err(database_error)?;
    statement
        .query_map(params![from_ms, to_ms, limit], |row| row.get(0))
        .and_then(|rows| rows.collect())
        .map_err(database_error)
}

pub(crate) fn count_unlinked_turns_in_tx(
    tx: &Transaction<'_>,
    from_ms: i64,
    to_ms: i64,
) -> Result<u64, crate::Error> {
    tx.query_row(
        "SELECT COUNT(*) FROM turn_execution
         WHERE conversation_id = '' AND started_at_ms >= ?1 AND started_at_ms < ?2",
        params![from_ms, to_ms],
        |row| row.get(0),
    )
    .map_err(database_error)
}

pub(crate) fn session_turns_in_tx(
    tx: &Transaction<'_>,
    conversation_id: &str,
    from_ms: i64,
    to_ms: i64,
    limit: Option<u32>,
) -> Result<Vec<TurnRow>, crate::Error> {
    let mut statement = tx
        .prepare_cached(&format!(
            "SELECT {} FROM turn_execution
         WHERE conversation_id = ?1 AND started_at_ms >= ?2 AND started_at_ms < ?3
         ORDER BY started_at_ms, turn_id LIMIT ?4",
            turn_columns()
        ))
        .map_err(database_error)?;
    statement
        .query_map(
            params![conversation_id, from_ms, to_ms, limit.map_or(-1, i64::from)],
            TurnRow::from_sql,
        )
        .and_then(|rows| rows.collect())
        .map_err(database_error)
}

pub(crate) fn has_earlier_user_turn_in_tx(
    tx: &Transaction<'_>,
    conversation_id: &str,
    before_started_at_ms: i64,
) -> Result<bool, crate::Error> {
    tx.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM turn_execution
            WHERE conversation_id = ?1 AND started_at_ms < ?2
            AND execution_kind IN ('userTurn', 'chat')
        )",
        params![conversation_id, before_started_at_ms],
        |row| row.get(0),
    )
    .map_err(database_error)
}

pub(crate) fn read_linked_turns(
    tx: &Transaction<'_>,
    ids: &BTreeSet<&str>,
) -> Result<Vec<TurnRow>, crate::Error> {
    let ids = ids.iter().copied().collect::<Vec<_>>();
    let mut result = Vec::new();
    for chunk in ids.chunks(200) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut query = tx
            .prepare(&format!(
                "SELECT {} FROM turn_execution WHERE turn_id IN ({placeholders})",
                turn_columns()
            ))
            .map_err(database_error)?;
        let rows = query
            .query_map(params_from_iter(chunk), TurnRow::from_sql)
            .map_err(database_error)?;
        for row in rows {
            result.push(row.map_err(database_error)?);
        }
    }
    Ok(result)
}

pub(crate) fn read_requests_for_turns_in_tx<'a>(
    tx: &Transaction<'_>,
    turn_ids: impl Iterator<Item = &'a str>,
) -> Result<Vec<AnalyticsRow>, crate::Error> {
    let turn_ids = turn_ids
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut requests = Vec::new();
    for chunk in turn_ids.chunks(200) {
        requests.extend(requests_for_turns(tx, chunk).map_err(database_error)?);
    }
    Ok(requests)
}

pub(super) fn database_error(error: rusqlite::Error) -> crate::Error {
    crate::Error::invalid_message(format!("分析数据库读取失败：{error}"))
}

fn request_query(suffix: &str) -> String {
    request_projection(suffix, false)
}

// Do not pull every prompt's counters into memory for token/latency
// summaries, exports or a retry list. Only two consumers need them.
fn request_projection(suffix: &str, include_prompt: bool) -> String {
    let prompt = if include_prompt {
        "prompt_json"
    } else {
        "NULL"
    };
    format!(
        "SELECT {REQUEST_V1_COLUMNS}, COALESCE(root_request_id, request_id),
         COALESCE(attempt_index, 1), runtime_id, runtime_name, runtime_kind, conversation_id,
         turn_id, execution_location, correlation_gap,
         COALESCE(NULLIF(project_id, ''), (SELECT project_id FROM turn_execution AS t
            WHERE t.turn_id = request_usage.turn_id), project_id), estimated_cost_micros,
         cost_currency, cost_rate_version, system_tool_bytes, current_input_bytes, history_bytes,
         tool_result_bytes, timed_out, {prompt} FROM request_usage {suffix}"
    )
}

fn requests_for_turns(db: &Connection, turn_ids: &[&str]) -> rusqlite::Result<Vec<AnalyticsRow>> {
    let placeholders = std::iter::repeat_n("?", turn_ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let query = request_query(&format!(
        "WHERE turn_id IN ({placeholders}) ORDER BY turn_id, started_at_ms, request_id"
    ));
    let mut statement = db.prepare(&query)?;
    statement
        .query_map(params_from_iter(turn_ids), AnalyticsRow::from_sql)?
        .collect()
}

impl AnalyticsRow {
    fn from_sql(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            request_id: row.get(0)?,
            provider_id: row.get(1)?,
            provider_name: row.get(2)?,
            model_record_key: row.get(3)?,
            provider_model_id: row.get(4)?,
            protocol: row.get(5)?,
            started_at_ms: row.get(6)?,
            terminal_at_ms: row.get(7)?,
            elapsed_ms: row.get(8)?,
            first_output_ms: row.get(9)?,
            terminal_elapsed_ms: row.get(10)?,
            status: row.get(11)?,
            outcome: row.get(12)?,
            input_tokens: row.get(13)?,
            output_tokens: row.get(14)?,
            reasoning_output_tokens: row.get(15)?,
            cached_input_tokens: row.get(16)?,
            cache_read_input_tokens: row.get(17)?,
            cache_creation_input_tokens: row.get(18)?,
            usage_reported: row.get(19)?,
            usage_complete: row.get(20)?,
            uncached_input_tokens: row.get(21)?,
            root_request_id: row.get(22)?,
            attempt_index: row.get(23)?,
            runtime_id: row.get(24)?,
            runtime_name: row.get(25)?,
            runtime_kind: row.get(26)?,
            conversation_id: row.get(27)?,
            turn_id: row.get(28)?,
            execution_location: row.get(29)?,
            correlation_gap: row.get(30)?,
            project_id: row.get(31)?,
            estimated_cost_micros: row.get(32)?,
            cost_currency: row.get(33)?,
            cost_rate_version: row.get(34)?,
            system_tool_bytes: row.get(35)?,
            current_input_bytes: row.get(36)?,
            history_bytes: row.get(37)?,
            tool_result_bytes: row.get(38)?,
            timed_out: row.get(39)?,
            prompt_json: row.get(40)?,
        })
    }
}

impl TurnRow {
    fn from_sql(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            turn_id: row.get(0)?,
            activity_id: row.get(1)?,
            execution_id: row.get(2)?,
            conversation_id: row.get(3)?,
            runtime_id: row.get(4)?,
            runtime_name: row.get(5)?,
            runtime_kind: row.get(6)?,
            execution_location: row.get(7)?,
            execution_kind: row.get(8)?,
            model_source: row.get(9)?,
            model_record_key: row.get(10)?,
            model_label: row.get(11)?,
            effort: row.get(12)?,
            permission_mode: row.get(13)?,
            started_at_ms: row.get(14)?,
            ended_at_ms: row.get(15)?,
            wall_duration_ms: row.get(16)?,
            human_wait_ms: row.get(17)?,
            observed_tool_active_ms: row.get(18)?,
            human_wait_intervals_json: row.get(19)?,
            tool_intervals_json: row.get(20)?,
            outcome: row.get(21)?,
            tool_call_count: row.get(22)?,
            tool_failed_count: row.get(23)?,
            compaction_count: row.get(24)?,
            runtime_failure_count: row.get(25)?,
            runtime_retry_count: row.get(26)?,
            sub_agent_count: row.get(27)?,
            background_task_count: row.get(28)?,
            harness_input_tokens: row.get(29)?,
            harness_output_tokens: row.get(30)?,
            harness_cache_read_tokens: row.get(31)?,
            harness_cache_write_tokens: row.get(32)?,
            harness_reasoning_tokens: row.get(33)?,
            harness_context_tokens: row.get(34)?,
            harness_context_window: row.get(35)?,
            harness_session_cost_micro_usd: row.get(36)?,
            gateway_correlation_gap: row.get(37)?,
            project_id: row.get(38)?,
        })
    }
}

impl TurnActivityRow {
    fn from_sql(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            turn_id: row.get(0)?,
            seq: row.get(1)?,
            kind: row.get(2)?,
            label: row.get(3)?,
            status: row.get(4)?,
            started_at_ms: row.get(5)?,
            ended_at_ms: row.get(6)?,
            duration_ms: row.get(7)?,
            reference_id: row.get(8)?,
            output_bytes: row.get(9)?,
        })
    }
}
