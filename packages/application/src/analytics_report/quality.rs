use super::gateway::{AnalyticsAccumulator, generation_sample};
use crate::{Error, analytics::AnalyticsRow};
use std::collections::BTreeMap;
use velune_application_api::QualityRank;

pub(super) fn failed(row: &AnalyticsRow) -> bool {
    matches!(row.outcome.as_str(), "failed" | "incomplete" | "rejected")
}
pub(super) fn timed_out(row: &AnalyticsRow) -> bool {
    row.timed_out == Some(true) || matches!(row.status, Some(408 | 504))
}

#[derive(Default)]
struct Group<'a> {
    totals: AnalyticsAccumulator,
    requests: Vec<&'a AnalyticsRow>,
    generation: Vec<f64>,
    rate_limited: u64,
    timeouts: u64,
}

pub(super) fn quality(
    requests: &[AnalyticsRow],
    model: Option<&str>,
) -> Result<Vec<QualityRank>, Error> {
    let mut groups = BTreeMap::<_, Group<'_>>::new();
    for row in requests
        .iter()
        .filter(|row| model.is_none_or(|id| id == row.provider_model_id))
    {
        let group = groups
            .entry((&row.provider_id, &row.model_record_key))
            .or_default();
        group.totals.add(row)?;
        group.requests.push(row);
        group.rate_limited += u64::from(row.status == Some(429));
        group.timeouts += u64::from(timed_out(row));
        if let Some((tokens, ms)) = generation_sample(row) {
            group.generation.push(tokens as f64 * 1000.0 / ms as f64);
        }
    }
    let mut ranks = groups
        .into_values()
        .map(|mut group| {
            let first = group.requests[0];
            group.generation.sort_by(f64::total_cmp);
            let percentile = |p: f64| {
                group
                    .generation
                    .get(((p * group.generation.len() as f64).ceil() as usize).saturating_sub(1))
                    .copied()
            };
            let totals = group.totals.finish();
            let slow = totals.elapsed_p95_ms.map_or(0, |threshold| {
                group
                    .requests
                    .iter()
                    .filter(|row| row.elapsed_ms >= threshold)
                    .count() as u64
            });
            QualityRank {
                provider_id: first.provider_id.clone(),
                provider_name: first.provider_name.clone(),
                model_key: first.model_record_key.clone(),
                model_id: first.provider_model_id.clone(),
                totals,
                rate_limited: group.rate_limited,
                timeouts: group.timeouts,
                slow,
                generation_p50: percentile(0.50),
                generation_p95: percentile(0.95),
            }
        })
        .collect::<Vec<_>>();
    ranks.sort_by(|a, b| {
        b.totals
            .request_count
            .cmp(&a.totals.request_count)
            .then_with(|| a.provider_id.cmp(&b.provider_id))
            .then_with(|| a.model_key.cmp(&b.model_key))
    });
    Ok(ranks)
}
