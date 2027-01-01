use super::{
    observed::{Population, cost},
    sum, sum_optional,
};
use crate::Error;
use std::collections::BTreeMap;
use velune_application_api::*;

#[derive(Default)]
struct Totals {
    value: UsageTotals,
    costs: BTreeMap<(String, String), u64>,
}

struct Observation<'a> {
    date: i64,
    tokens: (Option<u64>, Option<u64>),
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    reasoning: Option<u64>,
    provider: (&'a str, &'a str),
    cost: Option<ObservedCost>,
    project: (&'a str, bool),
    model: (&'a str, &'a str),
    agent: (&'a str, &'a str),
}

impl Totals {
    fn add(&mut self, row: &Observation<'_>) -> Result<(), Error> {
        self.value.observations += 1;
        self.value.metered += u64::from(row.tokens.0.is_some() && row.tokens.1.is_some());
        sum_optional(&mut self.value.input_tokens, row.tokens.0)?;
        sum_optional(&mut self.value.output_tokens, row.tokens.1)?;
        sum_optional(&mut self.value.cache_read_tokens, row.cache_read)?;
        sum_optional(&mut self.value.cache_write_tokens, row.cache_write)?;
        sum_optional(&mut self.value.reasoning_tokens, row.reasoning)?;
        self.value.current_project_count += u64::from(row.project.1);
        if let Some(cost) = &row.cost {
            let amount = self
                .costs
                .entry((cost.currency.clone(), cost.rate_version.clone()))
                .or_default();
            *amount = sum(*amount, cost.amount_micros)?;
            self.value.priced += 1;
        }
        Ok(())
    }

    fn finish(mut self) -> UsageTotals {
        self.value.costs = self
            .costs
            .into_iter()
            .map(|((currency, rate_version), amount_micros)| ObservedCost {
                currency,
                rate_version,
                amount_micros,
            })
            .collect();
        self.value
    }
}

pub(super) fn usage(
    scope: &ObservedScope,
    data: &Population,
    source: ObservedSource,
    grouping: UsageGrouping,
) -> Result<ObservedUsage, Error> {
    let rows: Box<dyn Iterator<Item = Observation<'_>>> = match source {
        ObservedSource::Gateway => Box::new(data.requests.iter().map(|row| Observation {
            date: row.terminal_at_ms,
            tokens: (row.input_tokens, row.output_tokens),
            cache_read: super::gateway::cache_read_tokens(row),
            cache_write: row.cache_creation_input_tokens,
            reasoning: row.reasoning_output_tokens,
            provider: (&row.provider_id, &row.provider_name),
            cost: cost(row),
            project: data.project(row.project_id.as_deref(), row.conversation_id.as_deref()),
            model: (&row.model_record_key, &row.provider_model_id),
            agent: (
                row.runtime_id.as_deref().unwrap_or(""),
                row.runtime_name.as_deref().unwrap_or(""),
            ),
        })),
        ObservedSource::Harness => Box::new(data.turns.iter().map(|(row, _)| {
            Observation {
                date: row.ended_at_ms,
                tokens: (row.harness_input_tokens, row.harness_output_tokens),
                cache_read: row.harness_cache_read_tokens,
                cache_write: row.harness_cache_write_tokens,
                reasoning: row.harness_reasoning_tokens,
                provider: ("", ""),
                cost: None,
                project: data.project(row.project_id.as_deref(), Some(&row.conversation_id)),
                model: (
                    row.model_record_key
                        .as_deref()
                        .or(row.model_label.as_deref())
                        .unwrap_or(""),
                    row.model_label.as_deref().unwrap_or(""),
                ),
                agent: (&row.runtime_id, &row.runtime_name),
            }
        })),
    };
    let mut total = Totals::default();
    let mut days = scope
        .day_boundaries_ms
        .windows(2)
        .map(|bounds| (bounds[0], bounds[1], Totals::default()))
        .collect::<Vec<_>>();
    let mut ranking = BTreeMap::<&str, (&str, Totals)>::new();
    for row in rows {
        total.add(&row)?;
        let index = scope
            .day_boundaries_ms
            .partition_point(|date| *date <= row.date)
            - 1;
        days[index].2.add(&row)?;
        let (key, label) = match grouping {
            UsageGrouping::Model => row.model,
            UsageGrouping::Provider => row.provider,
            UsageGrouping::Agent => row.agent,
            UsageGrouping::Project => (
                row.project.0,
                data.project_labels
                    .get(row.project.0)
                    .map_or(row.project.0, String::as_str),
            ),
        };
        let label = if label.is_empty() {
            match grouping {
                UsageGrouping::Model => "模型未知",
                UsageGrouping::Provider => "提供商未知",
                UsageGrouping::Project => "项目未知",
                UsageGrouping::Agent => "代理未知",
            }
        } else {
            label
        };
        ranking
            .entry(key)
            .or_insert_with(|| (label, Totals::default()))
            .1
            .add(&row)?;
    }
    let mut ranking = ranking
        .into_iter()
        .map(|(key, (label, totals))| UsageRank {
            key: key.into(),
            label: label.into(),
            totals: totals.finish(),
        })
        .collect::<Vec<_>>();
    let tokens = |t: &UsageTotals| {
        u128::from(t.input_tokens.unwrap_or_default())
            + u128::from(t.output_tokens.unwrap_or_default())
    };
    ranking.sort_by(|a, b| {
        tokens(&b.totals)
            .cmp(&tokens(&a.totals))
            .then_with(|| a.key.cmp(&b.key))
    });
    Ok(ObservedUsage {
        totals: total.finish(),
        days: days
            .into_iter()
            .map(|(from_ms, to_ms, totals)| UsageBucket {
                from_ms,
                to_ms,
                totals: totals.finish(),
            })
            .collect(),
        ranking,
    })
}
