use super::{context, evidence, execution, gateway, harnesses, quality, usage};
use crate::analytics::{
    AnalyticsRow, TurnFilter, TurnRow, read_linked_turns, scoped_requests, visit_turns_in_tx,
};
use crate::{Application, Error};
use std::collections::{BTreeMap, BTreeSet};
use velune_application_api::*;

#[derive(Default)]
pub(super) struct Population {
    pub requests: Vec<AnalyticsRow>,
    pub turns: Vec<(TurnRow, execution::ExecutionSample)>,
    pub projects: BTreeMap<String, String>,
    pub project_labels: BTreeMap<String, String>,
}

impl Population {
    pub fn project<'a>(
        &'a self,
        recorded: Option<&'a str>,
        conversation: Option<&str>,
    ) -> (&'a str, bool) {
        match recorded {
            Some(id) => (id, false),
            None => conversation
                .and_then(|id| self.projects.get(id))
                .map_or(("", false), |id| (id.as_str(), true)),
        }
    }
}

pub(super) fn validate(scope: &ObservedScope) -> Result<(), Error> {
    let days = &scope.day_boundaries_ms;
    if scope.from_ms >= scope.to_ms
        || !(2..=370).contains(&days.len())
        || days.first() != Some(&scope.from_ms)
        || days.last() != Some(&scope.to_ms)
        || days.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(Error::invalid("分析查询范围无效"));
    }
    Ok(())
}

enum Rows {
    Harnesses,
    Requests,
    Turns,
    RequestTurns,
}

impl Rows {
    fn for_evidence(query: &EvidenceQuery) -> Self {
        if query.kind == EvidenceKind::Request {
            Self::Requests
        } else {
            Self::for_source(query.filter.source)
        }
    }

    fn for_source(source: Option<ObservedSource>) -> Self {
        if source == Some(ObservedSource::Gateway) {
            Self::RequestTurns
        } else {
            Self::Turns
        }
    }
}

impl Application {
    pub fn read_observed_analytics(
        &self,
        query: ObservedAnalyticsQuery,
    ) -> Result<ObservedAnalyticsResult, Error> {
        if self.analytics.is_unavailable() {
            return Err(Error::invalid_message(
                self.analytics
                    .warning()
                    .unwrap_or_else(|| "分析存储不可用".into()),
            ));
        }
        use ObservedAnalyticsQuery as Q;
        use ObservedAnalyticsResult as R;
        Ok(match query {
            Q::Usage {
                scope,
                source,
                grouping,
            } => {
                let data = self.observed_population(
                    &scope,
                    if source == ObservedSource::Harness {
                        Rows::Turns
                    } else {
                        Rows::Requests
                    },
                    grouping == UsageGrouping::Project,
                )?;
                R::Usage(usage::usage(&scope, &data, source, grouping)?)
            }
            Q::Quality {
                scope,
                provider_model_id,
            } => {
                let data = self.observed_population(&scope, Rows::Requests, false)?;
                R::Quality(quality::quality(
                    &data.requests,
                    provider_model_id.as_deref(),
                )?)
            }
            Q::Context { scope } => R::Context(context::context(&self.observed_population(
                &scope,
                Rows::Turns,
                false,
            )?)?),
            Q::Harnesses { scope } => {
                let data = self.observed_population(&scope, Rows::Harnesses, false)?;
                R::Harnesses(harnesses::compare(&self.analytics, &scope, &data)?)
            }
            Q::Evidence { query } => {
                let data =
                    self.observed_population(&query.scope, Rows::for_evidence(&query), false)?;
                R::Evidence(evidence::page(&data, &query)?)
            }
            Q::Session {
                scope,
                mut filter,
                conversation_id,
            } => {
                filter.conversation_id = Some(conversation_id.clone());
                let data =
                    self.observed_population(&scope, Rows::for_source(filter.source), false)?;
                R::Session(context::session(
                    &data,
                    &filter,
                    &conversation_id,
                    &self.analytics,
                )?)
            }
            Q::Turn { turn_id } => R::Turn(self.observed_turn(&turn_id)?),
            Q::Request { request_id } => R::Request(self.observed_request(&request_id)?),
            Q::Export { query } => {
                let data =
                    self.observed_population(&query.scope, Rows::for_evidence(&query), false)?;
                R::Export(evidence::export(&data, &query)?)
            }
        })
    }

    fn observed_population(
        &self,
        scope: &ObservedScope,
        kind: Rows,
        project_labels: bool,
    ) -> Result<Population, Error> {
        validate(scope)?;
        let mut result = self.analytics.read_transaction(|tx| {
            let requests = scoped_requests(tx, scope, matches!(kind, Rows::Harnesses))?;
            let mut turns = Vec::new();
            if !matches!(kind, Rows::Requests) {
                let mut rows = Vec::new();
                let linked = requests
                    .iter()
                    .filter_map(|r| r.turn_id.as_deref())
                    .collect::<BTreeSet<_>>();
                if matches!(kind, Rows::RequestTurns) {
                    rows = read_linked_turns(tx, &linked)?;
                } else {
                    visit_turns_in_tx(
                        tx,
                        scope.from_ms,
                        scope.to_ms,
                        &TurnFilter {
                            runtime_id: scope.runtime_id.clone(),
                            ..Default::default()
                        },
                        |row| {
                            let accepted = if scope.provider_id.is_some() {
                                linked.contains(row.turn_id.as_str())
                            } else {
                                scope.model_key.as_ref().is_none_or(|key| {
                                    row.model_record_key.as_ref() == Some(key)
                                        || (row.model_record_key.is_none()
                                            && row.model_label.as_deref().unwrap_or("") == key)
                                        || linked.contains(row.turn_id.as_str())
                                })
                            };
                            if accepted {
                                rows.push(row);
                            }
                            Ok(())
                        },
                    )?;
                }
                let samples = execution::project_turns(tx, rows.clone())?;
                turns = rows.into_iter().zip(samples).collect();
            }
            Ok(Population {
                requests,
                turns,
                ..Default::default()
            })
        })?;
        if project_labels || scope.project_id.is_some() {
            let mut want = result
                .requests
                .iter()
                .filter(|row| row.project_id.is_none())
                .filter_map(|row| row.conversation_id.as_deref())
                .chain(
                    result
                        .turns
                        .iter()
                        .filter(|(row, _)| row.project_id.is_none())
                        .map(|(row, _)| row.conversation_id.as_str()),
                )
                .filter(|id| !id.is_empty())
                .collect::<BTreeSet<_>>();
            if project_labels {
                want.insert("");
            }
            let projects = self.runtime.analytics_project_index(&want);
            if scope.project_id.is_some()
                && let Some(issue) = projects.failure
            {
                let mut failure = issue.failure;
                if failure.class() == FailureClass::Defect {
                    failure.failure_class = FailureClass::Unavailable;
                }
                failure.message = format!(
                    "部分会话的项目归属无法确认，暂时无法按项目统计。{}",
                    failure.message
                );
                return Err(failure.into());
            }
            result.projects = projects.assignments;
            result.project_labels = projects.labels;
        }
        if let Some(project) = scope.project_id.as_deref() {
            let matches = |recorded: Option<&str>, conversation: Option<&str>| {
                recorded
                    .or_else(|| {
                        conversation.and_then(|id| result.projects.get(id).map(String::as_str))
                    })
                    .unwrap_or("")
                    == project
            };
            result
                .requests
                .retain(|row| matches(row.project_id.as_deref(), row.conversation_id.as_deref()));
            result
                .turns
                .retain(|(row, _)| matches(row.project_id.as_deref(), Some(&row.conversation_id)));
        }
        Ok(result)
    }

    fn observed_turn(&self, id: &str) -> Result<Option<ObservedTurnDetail>, Error> {
        let Some((turn, activities, requests)) = self.analytics.read_turn_detail(id)? else {
            return Ok(None);
        };
        Ok(Some(ObservedTurnDetail {
            value: execution::execution_turn(turn, &requests)?,
            activities: activities
                .into_iter()
                .map(|event| ObservedToolCall {
                    output_bytes: event.output_bytes,
                    event: execution::execution_activity(event),
                })
                .collect(),
            requests: requests
                .into_iter()
                .map(request)
                .collect::<Result<_, _>>()?,
        }))
    }

    fn observed_request(&self, id: &str) -> Result<Option<ObservedRequestDetail>, Error> {
        let Some((row, chain, linked)) = self.analytics.request_detail(id)? else {
            return Ok(None);
        };
        Ok(Some(ObservedRequestDetail {
            prompt: super::prompts::breakdown(&row, linked.as_ref().and_then(|(_, w)| *w))?
                .map(|(p, _)| p),
            request: request(row)?,
            retry_chain: chain.into_iter().map(request).collect::<Result<_, _>>()?,
            linked_turn_id: linked.map(|(id, _)| id),
        }))
    }
}

pub(super) fn cost(row: &AnalyticsRow) -> Option<ObservedCost> {
    Some(ObservedCost {
        amount_micros: row.estimated_cost_micros?,
        currency: row.cost_currency.clone()?,
        rate_version: row.cost_rate_version.clone()?,
    })
}

pub(super) fn payload(row: &AnalyticsRow) -> Option<PayloadBreakdown> {
    Some(PayloadBreakdown {
        system_tool_bytes: row.system_tool_bytes?,
        current_input_bytes: row.current_input_bytes?,
        history_bytes: row.history_bytes?,
        tool_result_bytes: row.tool_result_bytes?,
    })
}

pub(super) fn request(row: AnalyticsRow) -> Result<ObservedRequest, Error> {
    Ok(ObservedRequest {
        cost: cost(&row),
        payload: payload(&row),
        timed_out: row.timed_out,
        cache_read_ratio: gateway::cache_read_tokens(&row)
            .zip(row.input_tokens.filter(|n| *n > 0))
            .map(|(cached, input)| cached.min(input) as f64 / input as f64),
        value: gateway::analytics_request(row)?,
    })
}

pub(super) fn matches_request(row: &AnalyticsRow, filter: &EvidenceFilter) -> bool {
    filter
        .conversation_id
        .as_ref()
        .is_none_or(|id| row.conversation_id.as_ref() == Some(id))
        && filter
            .turn_id
            .as_ref()
            .is_none_or(|id| row.turn_id.as_ref() == Some(id))
        && filter
            .request_id
            .as_ref()
            .is_none_or(|id| &row.request_id == id)
        && filter
            .provider_model_id
            .as_ref()
            .is_none_or(|model| &row.provider_model_id == model)
        && match filter.issue {
            None => true,
            Some(RequestIssue::Failure) => quality::failed(row),
            Some(RequestIssue::RateLimited) => row.status == Some(429),
            Some(RequestIssue::Timeout) => quality::timed_out(row),
            Some(RequestIssue::Slow) => filter
                .minimum_latency_ms
                .is_some_and(|ms| row.elapsed_ms >= ms),
        }
}
