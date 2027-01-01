use super::*;

pub(super) fn antigravity_projection(mut windows: Vec<QuotaWindow>) -> QuotaSnapshot {
    windows.retain(antigravity_window_mapped);
    if windows.is_empty() {
        return QuotaSnapshot::Unknown;
    }
    let now = now_ms();
    if windows
        .iter()
        .any(|window| antigravity_window_fresh(window, now))
    {
        QuotaSnapshot::Known {
            windows,
            available: None,
        }
    } else {
        QuotaSnapshot::Stale {
            windows,
            available: None,
        }
    }
}

fn antigravity_window_mapped(window: &QuotaWindow) -> bool {
    window.model_ids.as_ref().is_some_and(|ids| !ids.is_empty())
}

pub(super) fn antigravity_window_fresh(window: &QuotaWindow, now: i64) -> bool {
    window.observed_at_ms > 0
        && window.observed_at_ms <= now
        && window.expires_at_ms > now
        && window.reset_at_ms.is_none_or(|reset| reset > now)
}

pub(super) fn pace(window: &QuotaWindow) -> Option<QuotaPaceObservation> {
    let observed = window.observed_at_ms;
    let ahead = window.remaining_period(observed)?;
    let (reset, period) = (window.reset_at_ms?, window.window_ms? as f64);
    let used = window.used_percent.clamp(0.0, 100.0);
    let expected = 100.0 * (1.0 - ahead);
    if used >= 100.0 {
        return Some(QuotaPaceObservation {
            expected_used_percent: expected,
            runs_out_at_ms: None,
            status: QuotaPaceStatus::Exhausted,
        });
    }
    let elapsed = period * (1.0 - ahead);
    let runs_out_at_ms = (elapsed >= period * 0.02 && used > 0.0)
        .then(|| observed + ((100.0 - used) * elapsed / used) as i64)
        .filter(|at| *at < reset);
    let status = if runs_out_at_ms.is_some() && used > expected + 3.0 {
        QuotaPaceStatus::RunsOutBeforeReset
    } else {
        QuotaPaceStatus::OnPace
    };
    Some(QuotaPaceObservation {
        expected_used_percent: expected,
        runs_out_at_ms,
        status,
    })
}
type AlertCondition = (QuotaAlertKind, Option<String>, Option<u8>);
pub(super) fn alert_conditions(
    observation: &Observation,
    limits: &[crate::config::QuotaLimit],
    antigravity: bool,
) -> BTreeMap<String, AlertCondition> {
    let mut raised = BTreeMap::new();
    if observation.available == Some(false) {
        raised.insert(
            "unavailable".into(),
            (QuotaAlertKind::Unavailable, None, None),
        );
    }
    for window in &observation.windows {
        if antigravity
            && !(antigravity_window_mapped(window)
                && antigravity_window_fresh(window, observation.observed_at_ms))
        {
            continue;
        }
        let scope = window
            .model_ids
            .as_ref()
            .map_or(String::new(), |ids| ids.join(","));
        if window.used_percent >= 100.0 {
            raised.insert(
                format!("exhausted:{}:{scope}", window.id),
                (QuotaAlertKind::Exhausted, Some(window.id.clone()), None),
            );
        } else if let Some(limit) = limits.iter().find(|limit| {
            limit.window_id == window.id && window.used_percent >= f64::from(limit.max_used_percent)
        }) {
            raised.insert(
                format!("cap:{}:{scope}", window.id),
                (
                    QuotaAlertKind::CapReached,
                    Some(window.id.clone()),
                    Some(limit.max_used_percent),
                ),
            );
        }
    }
    raised
}
pub(super) fn history_point(observation: &Observation) -> QuotaHistoryPoint {
    QuotaHistoryPoint {
        observed_at_ms: observation.observed_at_ms,
        available: observation.available,
        windows: observation
            .windows
            .iter()
            .map(|w| QuotaHistoryWindow {
                id: w.id.clone(),
                model_ids: w.model_ids.clone(),
                used_percent: w.used_percent,
                reset_at_ms: w.reset_at_ms,
                window_ms: w.window_ms,
            })
            .collect(),
        balances: observation
            .balances
            .iter()
            .map(|b| QuotaHistoryBalance {
                id: b.id.clone(),
                amount: b.amount,
                unit: b.unit.clone(),
            })
            .collect(),
    }
}
