use super::{AdmissionReason, Candidate, ScheduleUnavailable};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct QuotaWindow {
    pub id: String,
    pub model_ids: Option<Vec<String>>,
    pub used_percent: f64,
    pub reset_at_ms: Option<i64>,
    pub window_ms: Option<i64>,
    pub observed_at_ms: i64,
    pub expires_at_ms: i64,
}
impl QuotaWindow {
    pub fn remaining_period(&self, now_ms: i64) -> Option<f64> {
        let (reset, period) = (self.reset_at_ms?, self.window_ms.filter(|ms| *ms > 0)?);
        let ahead = reset - now_ms;
        (ahead > 0 && ahead as f64 <= period as f64 * 1.01)
            .then(|| (ahead as f64 / period as f64).min(1.0))
    }
}
#[derive(Debug, Clone)]
pub enum QuotaSnapshot {
    Known {
        available: Option<bool>,
        windows: Vec<QuotaWindow>,
    },
    Unknown,
    Stale {
        available: Option<bool>,
        windows: Vec<QuotaWindow>,
    },
    Unsupported,
}
pub trait QuotaSource: Send + Sync {
    fn snapshot(&self, provider_id: &str) -> QuotaSnapshot;
    fn daily(&self, _provider: &str, _window: &QuotaWindow, _now: i64) -> Option<(f64, i64)> {
        None
    }
    fn usd_cents(&self, _provider: &str, _credits: &crate::CreditBudget) -> Option<u64> {
        None
    }
    fn record_usage(
        &self,
        _provider: &str,
        _model: &str,
        _budget: &crate::ProviderBudget,
        _usage: crate::TokenUsage,
    ) {
    }
    fn refresh_quota(&self, _provider_id: &str) {}
}
pub struct UnknownQuotaSource;
impl QuotaSource for UnknownQuotaSource {
    fn snapshot(&self, _: &str) -> QuotaSnapshot {
        QuotaSnapshot::Unknown
    }
}
#[derive(Default, Clone)]
pub(super) struct Facts {
    pub depleted_windows: Vec<String>,
    pub margin: Option<f64>,
    pub tight: bool,
    pub reset: Option<i64>,
    pub cents: Option<u64>,
    pub daily_used: Option<f64>,
    pub window_index: Option<usize>,
}
pub(super) fn evaluate(
    c: &Candidate<'_>,
    source: &dyn QuotaSource,
    now: i64,
) -> Result<Facts, ScheduleUnavailable> {
    let mut facts = Facts::default();
    observe(c, source, now, &mut facts)?;
    Ok(facts)
}
pub(super) fn observe(
    c: &Candidate<'_>,
    source: &dyn QuotaSource,
    now: i64,
    facts: &mut Facts,
) -> Result<(), ScheduleUnavailable> {
    if let Some(b) = c.budget
        && !b.free_models.iter().any(|id| id == c.model_id)
        && let Some(credits) = &b.credits
    {
        let value = source
            .usd_cents(c.provider, credits)
            .ok_or(ScheduleUnavailable::new(
                AdmissionReason::CreditUnknown,
                None,
            ))?;
        facts.cents = Some(value);
        if value <= credits.reserve_cents {
            return Err(ScheduleUnavailable::new(
                AdmissionReason::CreditReserve,
                None,
            ));
        }

        facts.tight = value - credits.reserve_cents <= 100;
    }
    facts.margin = margin(c, source.snapshot(c.provider), now, source, facts)?;
    Ok(())
}
#[cfg(test)]
pub(super) fn quota_margin(
    c: &Candidate<'_>,
    snapshot: QuotaSnapshot,
    now: i64,
) -> Result<Option<f64>, ScheduleUnavailable> {
    margin(c, snapshot, now, &UnknownQuotaSource, &mut Facts::default())
}
fn margin(
    candidate: &Candidate<'_>,
    snapshot: QuotaSnapshot,
    now: i64,
    source: &dyn QuotaSource,
    facts: &mut Facts,
) -> Result<Option<f64>, ScheduleUnavailable> {
    let QuotaSnapshot::Known { windows, .. } = snapshot else {
        return if candidate.limits.is_empty() {
            Ok(None)
        } else {
            Err(if matches!(snapshot, QuotaSnapshot::Unsupported) {
                ScheduleUnavailable::new(AdmissionReason::QuotaWindowMissing, None)
            } else {
                ScheduleUnavailable::pending()
            })
        };
    };
    let applicable: Vec<_> = windows
        .iter()
        .filter(|window| {
            window
                .model_ids
                .as_ref()
                .is_none_or(|models| models.iter().any(|id| id == candidate.model_id))
        })
        .collect();
    let fresh = |window: &QuotaWindow| {
        window.used_percent.is_finite()
            && (0.0..=100.0).contains(&window.used_percent)
            && window.observed_at_ms <= now
            && window.expires_at_ms > now
            && window.reset_at_ms.is_none_or(|reset| reset > now)
    };
    let mut margin: Option<f64> = None;
    for (index, limit) in candidate.limits.iter().enumerate() {
        facts.window_index = Some(index);
        facts.daily_used = None;
        if windows.iter().any(|window| window.id == limit.window_id)
            && !applicable.iter().any(|window| window.id == limit.window_id)
        {
            continue;
        }
        let matching: Vec<_> = applicable
            .iter()
            .copied()
            .filter(|window| window.id == limit.window_id)
            .collect();
        if matching.is_empty() {
            return Err(ScheduleUnavailable::new(
                AdmissionReason::QuotaWindowMissing,
                None,
            ));
        }
        for window in matching {
            if !fresh(window) {
                return Err(ScheduleUnavailable::pending());
            }
            let remaining = f64::from(limit.max_used_percent) - window.used_percent;
            if remaining <= 0.0 {
                return Err(ScheduleUnavailable::new(
                    AdmissionReason::QuotaExhausted,
                    reset_delay(window, now),
                ));
            }
            if let Some(daily) = limit.daily_percent {
                let (used, end) = source
                    .daily(candidate.provider, window, now)
                    .ok_or_else(ScheduleUnavailable::pending)?;
                facts.daily_used = Some(used);
                let rest = f64::from(daily) - used;
                if limit.daily_reached(used) {
                    return Err(ScheduleUnavailable::new(
                        AdmissionReason::DailyLimit,
                        Some(Duration::from_millis(end.saturating_sub(now).max(1) as u64)),
                    ));
                }
                facts.tight |= rest <= 1.;
                let fraction = rest / f64::from(daily);
                margin = Some(margin.map_or(fraction, |old| old.min(fraction)));
            }
            if limit.keep_pace {
                let ahead = window.remaining_period(now).ok_or_else(|| {
                    ScheduleUnavailable::new(AdmissionReason::QuotaWindowMissing, None)
                })?;
                let fraction = remaining / f64::from(limit.max_used_percent);
                if let Some(at) = limit.pace_resume(
                    window.used_percent,
                    window.window_ms.unwrap(),
                    window.reset_at_ms.unwrap(),
                ) && at > now
                {
                    return Err(ScheduleUnavailable::new(
                        AdmissionReason::Pacing,
                        Some(Duration::from_millis(at.saturating_sub(now) as u64)),
                    ));
                }
                facts.tight |= fraction - ahead <= 0.01;
            }
            facts.tight |= remaining <= 1.;
            let remaining = paced(remaining / f64::from(limit.max_used_percent), window, now);
            margin = Some(margin.map_or(remaining, |old| old.min(remaining)));
        }
    }
    facts.window_index = None;
    for window in applicable.into_iter().filter(|window| fresh(window)) {
        if let Some(reset) = window.reset_at_ms {
            facts.reset = Some(facts.reset.map_or(reset, |old| old.min(reset)))
        }
        if window.used_percent == 100.0 {
            facts.depleted_windows.push(window.id.clone());
        }
        let remaining = (100.0 - window.used_percent) / 100.0;
        let remaining = paced(remaining, window, now);
        margin = Some(margin.map_or(remaining, |old| old.min(remaining)));
    }
    Ok(margin)
}
fn paced(remaining: f64, window: &QuotaWindow, now: i64) -> f64 {
    remaining / window.remaining_period(now).unwrap_or(1.0).max(0.01)
}
fn reset_delay(window: &QuotaWindow, now: i64) -> Option<Duration> {
    window
        .reset_at_ms
        .filter(|reset| *reset > now)
        .map(|reset| Duration::from_millis((reset - now) as u64))
}
