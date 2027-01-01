mod context;
mod evidence;
mod execution;
mod export;
mod gateway;
mod harnesses;
mod observed;
mod prompts;
mod quality;
mod sessions;
#[cfg(test)]
mod tests;
mod usage;

use self::execution::{
    ExecutionAccumulator, ExecutionDimension, by_context_zone, execution_activity, execution_turn,
    matches_execution_query, project_turns,
};
use self::gateway::analytics_request;
use crate::analytics::{TurnFilter, visit_turns_in_tx};
use crate::{Application, Error};
use velune_application_api::records::*;

impl Application {
    pub fn analytics_query(&self, query: AnalyticsQuery) -> Result<AnalyticsReport, Error> {
        gateway::analytics_query(&self.analytics, query)
    }

    pub fn execution_analytics_query(
        &self,
        query: ExecutionAnalyticsQuery,
    ) -> Result<ExecutionAnalyticsReport, Error> {
        if query.from_ms >= query.to_ms || query.turn_limit == 0 {
            return Err(Error::invalid("执行分析查询范围无效"));
        }
        let mut samples = self.analytics.read_transaction(|tx| {
            let mut rows = Vec::new();
            let filter = TurnFilter::default();
            visit_turns_in_tx(tx, query.from_ms, query.to_ms, &filter, |turn| {
                rows.push(turn);
                Ok(())
            })?;
            project_turns(tx, rows)
        })?;
        let includes = |turn: &ExecutionTurnSummary| matches_execution_query(turn, &query);
        let cold_reloads = sessions::execution_cold_reloads(&samples, includes)?;
        samples.retain(|sample| includes(&sample.turn));
        let turns = || samples.iter().map(|sample| &sample.turn);
        let mut overview = ExecutionAccumulator::default();
        for turn in turns() {
            overview.add(turn)?;
        }
        Ok(ExecutionAnalyticsReport {
            overview: overview.finish(),
            by_runtime: ExecutionDimension::Runtime.compare(turns())?,
            by_model: ExecutionDimension::Model.compare(turns())?,
            by_effort: ExecutionDimension::Effort.compare(turns())?,
            by_location: ExecutionDimension::Location.compare(turns())?,
            by_context_zone: by_context_zone(turns())?,
            cache_cold_reload_count: cold_reloads.count,
            cache_cold_reload_uncached_tokens: cold_reloads.uncached_tokens,
            turns: samples
                .into_iter()
                .take(query.turn_limit.min(500) as usize)
                .map(|sample| sample.turn)
                .collect(),
            storage_warning: self.analytics.warning(),
            dropped_count: self.analytics.dropped(),
        })
    }

    pub fn session_analytics_query(
        &self,
        query: SessionAnalyticsQuery,
    ) -> Result<SessionAnalyticsReport, Error> {
        sessions::session_analytics_query(&self.analytics, query)
    }

    pub fn compare_sessions(
        &self,
        left_conversation_id: &str,
        right_conversation_id: &str,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Option<SessionComparisonReport>, Error> {
        sessions::compare_sessions(
            &self.analytics,
            left_conversation_id,
            right_conversation_id,
            from_ms,
            to_ms,
        )
    }

    pub fn export_execution_diagnostic(
        &self,
        from_ms: i64,
        to_ms: i64,
        conversation_id: Option<&str>,
    ) -> Result<ExecutionDiagnosticExport, Error> {
        if from_ms >= to_ms || conversation_id == Some("") {
            return Err(Error::invalid("执行诊断导出范围无效"));
        }
        export::export_execution_diagnostic(&self.analytics, from_ms, to_ms, conversation_id)
    }

    pub fn read_execution_turn_detail(
        &self,
        turn_id: &str,
    ) -> Result<Option<ExecutionTurnDetail>, Error> {
        let Some((turn, activities, requests)) = self.analytics.read_turn_detail(turn_id)? else {
            return Ok(None);
        };
        Ok(Some(ExecutionTurnDetail {
            turn: execution_turn(turn, &requests)?,
            activities: activities.into_iter().map(execution_activity).collect(),
            requests: requests
                .into_iter()
                .map(analytics_request)
                .collect::<Result<_, _>>()?,
        }))
    }
}

fn percentile_u64(sorted: &[u64], pct: f64) -> Option<u64> {
    let n = sorted.len();
    let index = ((pct * n as f64).ceil() as usize)
        .saturating_sub(1)
        .min(n.saturating_sub(1));
    sorted.get(index).copied()
}

fn sum(a: u64, b: u64) -> Result<u64, Error> {
    a.checked_add(b)
        .ok_or_else(|| Error::invalid("分析统计超出数量范围"))
}
fn sum_optional(target: &mut Option<u64>, value: Option<u64>) -> Result<(), Error> {
    if let Some(value) = value {
        *target = Some(sum(target.unwrap_or(0), value)?);
    }
    Ok(())
}

fn classify_context_zone(
    tokens: Option<u64>,
    window: Option<u64>,
) -> (Option<f64>, AnalyticsContextZone) {
    let Some((tokens, window)) = tokens.zip(window.filter(|window| *window > 0)) else {
        return (None, AnalyticsContextZone::Unknown);
    };
    let (numerator, denominator) = (u128::from(tokens), u128::from(window));
    let zone = if numerator * 5 < denominator * 2 {
        AnalyticsContextZone::Smart
    } else if numerator * 2 < denominator {
        AnalyticsContextZone::Caution
    } else {
        AnalyticsContextZone::High
    };
    (Some(tokens as f64 / window as f64), zone)
}
