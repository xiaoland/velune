use super::{classify_context_zone, gateway::cache_read_tokens, percentile_u64, sum, sum_optional};
use crate::Error;
use crate::analytics::{AnalyticsRow, TurnActivityRow, TurnRow, read_requests_for_turns_in_tx};
use rusqlite::Transaction;
use std::collections::BTreeMap;
use velune_application_api::records::*;

fn model_source(value: &str) -> AnalyticsModelSource {
    match value {
        "managed" | "gateway" => AnalyticsModelSource::Managed,
        "native" => AnalyticsModelSource::Native,
        _ => AnalyticsModelSource::Unknown,
    }
}

fn execution_outcome(value: &str) -> ExecutionAnalyticsOutcome {
    match value {
        "completed" => ExecutionAnalyticsOutcome::Completed,
        "failed" => ExecutionAnalyticsOutcome::Failed,
        "cancelled" => ExecutionAnalyticsOutcome::Cancelled,
        _ => ExecutionAnalyticsOutcome::Unknown,
    }
}

fn matches_optional_filter(filter: Option<&str>, actual: Option<&str>) -> bool {
    match filter {
        None => true,
        Some("") => actual.is_none(),
        Some(value) => actual == Some(value),
    }
}

pub(super) fn matches_execution_query(
    turn: &ExecutionTurnSummary,
    query: &ExecutionAnalyticsQuery,
) -> bool {
    query
        .runtime_id
        .as_ref()
        .is_none_or(|value| value == &turn.runtime_id)
        && query
            .model_source
            .is_none_or(|value| value == turn.model_source)
        && matches_optional_filter(query.model_label.as_deref(), turn.model_label.as_deref())
        && matches_optional_filter(query.effort.as_deref(), turn.effort.as_deref())
        && query
            .execution_location
            .as_ref()
            .is_none_or(|value| value == &turn.execution_location)
        && query.outcome.is_none_or(|value| value == turn.outcome)
}

pub(super) fn merge_intervals_ms(intervals: &[[i64; 2]], clamp_start: i64, clamp_end: i64) -> u64 {
    let mut clamped = intervals
        .iter()
        .map(|&[start, end]| [start.max(clamp_start), end.min(clamp_end)])
        .filter(|&[start, end]| start < end)
        .collect::<Vec<_>>();
    clamped.sort_unstable();

    let mut covered_until = clamp_start;
    let mut total = 0;
    for [start, end] in clamped {
        let uncovered_start = start.max(covered_until);
        if uncovered_start < end {
            total += end.abs_diff(uncovered_start);
            covered_until = end;
        }
    }
    total
}

pub(super) fn execution_turn(
    turn: TurnRow,
    requests: &[AnalyticsRow],
) -> Result<ExecutionTurnSummary, Error> {
    let execution_kind = match turn.execution_kind.as_str() {
        "userTurn" | "chat" => ExecutionAnalyticsKind::UserTurn,
        "contextMaintenance" => ExecutionAnalyticsKind::ContextMaintenance,
        _ => return Err(Error::invalid("分析记录包含未知执行类型")),
    };
    let human_intervals = serde_json::from_str::<Vec<[i64; 2]>>(&turn.human_wait_intervals_json)
        .map_err(|_| Error::invalid("分析记录包含无效的人工等待区间"))?;
    let tool_intervals = serde_json::from_str::<Vec<[i64; 2]>>(&turn.tool_intervals_json)
        .map_err(|_| Error::invalid("分析记录包含无效的工具活动区间"))?;
    let mut gateway_intervals = Vec::with_capacity(requests.len());
    let mut gateway_input_tokens = None;
    let mut gateway_output_tokens = None;
    let mut gateway_cache_read_tokens = None;
    let mut gateway_failover_count = 0;
    for request in requests {
        gateway_intervals.push([request.started_at_ms, request.terminal_at_ms]);
        sum_optional(&mut gateway_input_tokens, request.input_tokens)?;
        sum_optional(&mut gateway_output_tokens, request.output_tokens)?;
        sum_optional(&mut gateway_cache_read_tokens, cache_read_tokens(request))?;
        gateway_failover_count += u32::from(request.attempt_index > 1);
    }
    let duration = |intervals: &[[i64; 2]]| {
        merge_intervals_ms(intervals, turn.started_at_ms, turn.ended_at_ms)
    };
    let gateway_model_active_ms =
        (!gateway_intervals.is_empty()).then(|| duration(&gateway_intervals));
    let human_wait_ms = duration(&human_intervals);
    let observed_tool_active_ms = (!tool_intervals.is_empty()).then(|| duration(&tool_intervals));
    gateway_intervals.extend(human_intervals);
    gateway_intervals.extend(tool_intervals);
    let unattributed_ms = turn
        .wall_duration_ms
        .saturating_sub(duration(&gateway_intervals));
    let (context_tokens, context_window, context_source) = context_sample(&turn, requests)?;
    let (context_utilization_ratio, context_zone) =
        classify_context_zone(context_tokens, context_window);

    Ok(ExecutionTurnSummary {
        turn_id: turn.turn_id,
        activity_id: turn.activity_id,
        execution_id: turn.execution_id,
        conversation_id: turn.conversation_id,
        runtime_id: turn.runtime_id,
        runtime_name: turn.runtime_name,
        runtime_kind: turn.runtime_kind,
        execution_location: turn.execution_location,
        execution_kind,
        model_source: model_source(&turn.model_source),
        model_record_key: turn.model_record_key,
        model_label: turn.model_label,
        effort: turn.effort,
        permission_mode: turn.permission_mode,
        started_at_ms: turn.started_at_ms,
        ended_at_ms: turn.ended_at_ms,
        wall_duration_ms: turn.wall_duration_ms,
        gateway_model_active_ms,
        human_wait_ms,
        observed_tool_active_ms,
        unattributed_ms,
        outcome: execution_outcome(&turn.outcome),
        tool_call_count: turn.tool_call_count,
        tool_failed_count: turn.tool_failed_count,
        compaction_count: turn.compaction_count,
        runtime_failure_count: turn.runtime_failure_count,
        runtime_retry_count: turn.runtime_retry_count,
        sub_agent_count: turn.sub_agent_count,
        background_task_count: turn.background_task_count,
        gateway_request_count: requests.len() as u32,
        gateway_failover_count,
        gateway_input_tokens,
        gateway_output_tokens,
        gateway_cache_read_tokens,
        harness_input_tokens: turn.harness_input_tokens,
        harness_output_tokens: turn.harness_output_tokens,
        harness_cache_read_tokens: turn.harness_cache_read_tokens,
        harness_cache_write_tokens: turn.harness_cache_write_tokens,
        harness_reasoning_tokens: turn.harness_reasoning_tokens,
        harness_context_tokens: turn.harness_context_tokens,
        harness_context_window: turn.harness_context_window,
        harness_session_cost_micro_usd: turn.harness_session_cost_micro_usd,
        gateway_correlation_gap: turn.gateway_correlation_gap,
        context_tokens,
        context_window,
        context_utilization_ratio,
        context_zone: Some(context_zone),
        context_source: Some(context_source),
    })
}

fn context_sample(
    turn: &TurnRow,
    requests: &[AnalyticsRow],
) -> Result<(Option<u64>, Option<u64>, AnalyticsContextSource), Error> {
    let window = turn.harness_context_window;
    if window.is_some_and(|window| window > 0) {
        if let Some(tokens) = turn.harness_context_tokens {
            return Ok((Some(tokens), window, AnalyticsContextSource::Harness));
        }
        if turn.gateway_correlation_gap.is_none()
            && let Some(request) = requests
                .iter()
                .filter(|request| request.outcome != "rejected")
                .max_by_key(|request| (request.started_at_ms, request.request_id.as_str()))
            && request.usage_complete
            && let Some((input, output)) = request.input_tokens.zip(request.output_tokens)
        {
            return Ok((
                Some(sum(input, output)?),
                window,
                AnalyticsContextSource::GatewayLastRequest,
            ));
        }
    }
    Ok((
        turn.harness_context_tokens,
        window,
        AnalyticsContextSource::Unknown,
    ))
}

#[derive(Clone)]
pub(super) struct ExecutionSample {
    pub(super) turn: ExecutionTurnSummary,
    pub(super) cache: Option<CacheSample>,
}

#[derive(Clone, Copy)]
pub(super) struct CacheSample {
    pub(super) input_tokens: u64,
    pub(super) read_tokens: Option<u64>,
    pub(super) uncached_tokens: Option<u64>,
}

impl CacheSample {
    pub(super) fn hit_ratio(self) -> Option<f64> {
        Some(self.read_tokens? as f64 / self.input_tokens as f64)
    }
}

fn cache_sample(turn: &TurnRow, requests: &[AnalyticsRow]) -> Result<Option<CacheSample>, Error> {
    if turn.gateway_correlation_gap.is_none() {
        let mut gateway = CacheSample {
            input_tokens: 0,
            read_tokens: Some(0),
            uncached_tokens: Some(0),
        };
        for request in requests
            .iter()
            .filter(|request| request.outcome != "rejected")
        {
            let Some(input) = request.input_tokens else {
                continue;
            };
            let read = cache_read_tokens(request).map(|tokens| tokens.min(input));
            let uncached = if let Some(read) = read {
                Some(input - read)
            } else {
                request
                    .uncached_input_tokens
                    .zip(request.cache_creation_input_tokens)
                    .map(|(base, creation)| sum(base, creation))
                    .transpose()?
            };
            gateway.input_tokens = sum(gateway.input_tokens, input)?;
            gateway.read_tokens = add_known(gateway.read_tokens, read)?;
            gateway.uncached_tokens = add_known(gateway.uncached_tokens, uncached)?;
        }
        if gateway.input_tokens > 0 {
            return Ok(Some(gateway));
        }
    }
    Ok(turn
        .harness_input_tokens
        .filter(|input| *input > 0)
        .map(|input| {
            let read = turn
                .harness_cache_read_tokens
                .map(|tokens| tokens.min(input));
            CacheSample {
                input_tokens: input,
                read_tokens: read,
                uncached_tokens: read.map(|tokens| input - tokens),
            }
        }))
}

fn add_known(a: Option<u64>, b: Option<u64>) -> Result<Option<u64>, Error> {
    a.zip(b).map(|(a, b)| sum(a, b)).transpose()
}

pub(super) fn project_turns(
    tx: &Transaction<'_>,
    turns: Vec<TurnRow>,
) -> Result<Vec<ExecutionSample>, Error> {
    let mut requests_by_turn = BTreeMap::<String, Vec<AnalyticsRow>>::new();
    for request in
        read_requests_for_turns_in_tx(tx, turns.iter().map(|turn| turn.turn_id.as_str()))?
    {
        if let Some(turn_id) = &request.turn_id {
            requests_by_turn
                .entry(turn_id.clone())
                .or_default()
                .push(request);
        }
    }
    turns
        .into_iter()
        .map(|turn| {
            let requests = requests_by_turn.remove(&turn.turn_id).unwrap_or_default();
            Ok(ExecutionSample {
                cache: cache_sample(&turn, &requests)?,
                turn: execution_turn(turn, &requests)?,
            })
        })
        .collect()
}

pub(super) fn by_context_zone<'a>(
    turns: impl IntoIterator<Item = &'a ExecutionTurnSummary>,
) -> Result<Vec<ExecutionContextZoneGroup>, Error> {
    let mut groups = BTreeMap::<_, ExecutionAccumulator>::new();
    for turn in turns {
        groups
            .entry(turn.context_zone.unwrap_or_default())
            .or_default()
            .add(turn)?;
    }
    Ok(groups
        .into_iter()
        .map(|(context_zone, totals)| ExecutionContextZoneGroup {
            context_zone,
            totals: totals.finish(),
        })
        .collect())
}

pub(super) fn execution_activity(activity: TurnActivityRow) -> ExecutionTurnActivity {
    ExecutionTurnActivity {
        seq: activity.seq,
        kind: activity.kind,
        label: activity.label,
        status: activity.status,
        started_at_ms: activity.started_at_ms,
        ended_at_ms: activity.ended_at_ms,
        duration_ms: activity.duration_ms,
        reference_id: activity.reference_id,
    }
}

#[derive(Default)]
pub(super) struct ExecutionAccumulator<'a> {
    totals: ExecutionAnalyticsTotals,
    wall_samples: Vec<u64>,
    cost_sessions: BTreeMap<(&'a str, &'a str), u64>,
}

impl<'a> ExecutionAccumulator<'a> {
    pub(super) fn add(&mut self, turn: &'a ExecutionTurnSummary) -> Result<(), Error> {
        let totals = &mut self.totals;
        totals.turn_count += 1;
        match turn.outcome {
            ExecutionAnalyticsOutcome::Completed => totals.completed_count += 1,
            ExecutionAnalyticsOutcome::Failed => totals.failed_count += 1,
            ExecutionAnalyticsOutcome::Cancelled => totals.cancelled_count += 1,
            ExecutionAnalyticsOutcome::Unknown => totals.unknown_count += 1,
        }
        self.wall_samples.push(turn.wall_duration_ms);
        totals.total_wall_ms = sum(totals.total_wall_ms, turn.wall_duration_ms)?;
        totals.total_human_wait_ms = sum(totals.total_human_wait_ms, turn.human_wait_ms)?;
        totals.total_unattributed_ms = sum(totals.total_unattributed_ms, turn.unattributed_ms)?;
        sum_optional(
            &mut totals.total_gateway_model_ms,
            turn.gateway_model_active_ms,
        )?;
        totals.gateway_model_covered_count += u64::from(turn.gateway_model_active_ms.is_some());
        sum_optional(
            &mut totals.total_observed_tool_ms,
            turn.observed_tool_active_ms,
        )?;
        totals.observed_tool_covered_count += u64::from(turn.observed_tool_active_ms.is_some());
        totals.tool_call_count += u64::from(turn.tool_call_count);
        totals.tool_failed_count += u64::from(turn.tool_failed_count);
        totals.compaction_count += u64::from(turn.compaction_count);
        totals.runtime_failure_count += u64::from(turn.runtime_failure_count);
        totals.runtime_retry_count += u64::from(turn.runtime_retry_count);
        totals.sub_agent_count += u64::from(turn.sub_agent_count);
        totals.background_task_count += u64::from(turn.background_task_count);
        totals.gateway_request_count += u64::from(turn.gateway_request_count);
        totals.gateway_failover_count += u64::from(turn.gateway_failover_count);
        sum_optional(&mut totals.gateway_input_tokens, turn.gateway_input_tokens)?;
        sum_optional(
            &mut totals.gateway_output_tokens,
            turn.gateway_output_tokens,
        )?;
        sum_optional(
            &mut totals.gateway_cache_read_tokens,
            turn.gateway_cache_read_tokens,
        )?;
        totals.gateway_usage_covered_count += u64::from(
            turn.gateway_input_tokens.is_some()
                || turn.gateway_output_tokens.is_some()
                || turn.gateway_cache_read_tokens.is_some(),
        );
        sum_optional(&mut totals.harness_input_tokens, turn.harness_input_tokens)?;
        sum_optional(
            &mut totals.harness_output_tokens,
            turn.harness_output_tokens,
        )?;
        sum_optional(
            &mut totals.harness_cache_read_tokens,
            turn.harness_cache_read_tokens,
        )?;
        totals.harness_usage_covered_count += u64::from(
            turn.harness_input_tokens.is_some()
                || turn.harness_output_tokens.is_some()
                || turn.harness_cache_read_tokens.is_some()
                || turn.harness_cache_write_tokens.is_some()
                || turn.harness_reasoning_tokens.is_some(),
        );
        if let Some(cost) = turn.harness_session_cost_micro_usd {
            totals.harness_cost_covered_count += 1;
            let key = (turn.runtime_id.as_str(), turn.conversation_id.as_str());
            match self.cost_sessions.get_mut(&key) {
                None => {
                    self.cost_sessions.insert(key, cost);
                    sum_optional(&mut totals.harness_cost_micro_usd, Some(cost))?;
                }
                Some(min_seen) if cost > *min_seen => {
                    *min_seen = cost;
                    sum_optional(&mut totals.harness_cost_micro_usd, Some(cost))?;
                }
                Some(min_seen) => {
                    *min_seen = (*min_seen).min(cost);
                }
            }
        }
        Ok(())
    }

    pub(super) fn finish(mut self) -> ExecutionAnalyticsTotals {
        self.wall_samples.sort_unstable();
        let totals = &mut self.totals;
        totals.wall_p50_ms = percentile_u64(&self.wall_samples, 0.50);
        totals.wall_p95_ms = percentile_u64(&self.wall_samples, 0.95);
        totals.completion_rate = (totals.turn_count > 0)
            .then(|| totals.completed_count as f64 / totals.turn_count as f64);
        self.totals
    }
}

#[derive(Clone, Copy)]
pub(super) enum ExecutionDimension {
    Runtime,
    Model,
    Effort,
    Location,
}

impl ExecutionDimension {
    pub(super) fn compare<'a>(
        self,
        turns: impl IntoIterator<Item = &'a ExecutionTurnSummary>,
    ) -> Result<Vec<ExecutionComparisonGroup>, Error> {
        let mut groups = BTreeMap::new();
        for turn in turns {
            let key = match self {
                Self::Runtime => turn.runtime_id.clone(),
                Self::Model => serde_json::json!([turn.model_source, turn.model_label]).to_string(),
                Self::Effort => serde_json::json!(turn.effort).to_string(),
                Self::Location => turn.execution_location.clone(),
            };
            let (_, totals) = groups
                .entry(key)
                .or_insert_with(|| (turn, ExecutionAccumulator::default()));
            totals.add(turn)?;
        }
        Ok(groups
            .into_iter()
            .map(|(key, (turn, totals))| self.group(key, turn, totals.finish()))
            .collect())
    }

    fn group(
        self,
        key: String,
        turn: &ExecutionTurnSummary,
        totals: ExecutionAnalyticsTotals,
    ) -> ExecutionComparisonGroup {
        let mut group = ExecutionComparisonGroup {
            key,
            name: String::new(),
            subtitle: None,
            runtime_id: None,
            model_source: None,
            model_label: None,
            effort: None,
            execution_location: None,
            totals,
        };
        match self {
            Self::Runtime => {
                group.name = turn.runtime_name.clone();
                group.subtitle = Some(format!(
                    "{}（{}）",
                    turn.runtime_kind, turn.execution_location
                ));
                group.runtime_id = Some(turn.runtime_id.clone());
            }
            Self::Model => {
                group.name = turn.model_label.as_deref().unwrap_or("未指定").into();
                group.subtitle = Some(
                    match turn.model_source {
                        AnalyticsModelSource::Managed => "托管模型",
                        AnalyticsModelSource::Native => "原生模型",
                        AnalyticsModelSource::Unknown => "未指定",
                    }
                    .into(),
                );
                group.model_source = Some(turn.model_source);
                group.model_label = turn.model_label.clone();
            }
            Self::Effort => {
                group.name = turn.effort.as_deref().unwrap_or("未指定").into();
                group.effort = turn.effort.clone();
            }
            Self::Location => {
                group.name = match turn.execution_location.as_str() {
                    "local" => "本机",
                    "ssh" => "SSH 远端",
                    location => location,
                }
                .into();
                group.execution_location = Some(turn.execution_location.clone());
            }
        }
        group
    }
}
