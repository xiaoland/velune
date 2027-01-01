use crate::config::{QuotaLimit, RoutingStrategy};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

mod plan;
pub use plan::Decision;
mod quota;
#[cfg(test)]
use quota::quota_margin;
pub use quota::{QuotaSnapshot, QuotaSource, QuotaWindow, UnknownQuotaSource};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIdentity {
    pub namespace: String,
    pub id: String,
}

#[derive(Clone, Default)]
pub struct SchedulingState(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    recent: BTreeMap<(String, String), (String, i64, String)>,
    providers: BTreeMap<(String, String), ProviderState>,
    routes: BTreeMap<(String, String, bool), RouteState>,
    sessions: BTreeMap<(String, String, String, String), Binding>,
}
#[derive(Default)]
struct ProviderState {
    active: usize,
    speeds: BTreeMap<String, f64>,
    epoch: u64,
    cooldown_generation: u64,
    cooldown: Option<Cooldown>,
}
impl ProviderState {
    fn admission(&self, epoch: u64, now: Instant) -> Result<(), ScheduleUnavailable> {
        if self.epoch != epoch {
            return Err(ScheduleUnavailable::new(
                AdmissionReason::BindingInvalidated,
                None,
            ));
        }
        if let Some(cooldown) = &self.cooldown
            && (cooldown.until > now || cooldown.probing)
        {
            return Err(ScheduleUnavailable::new(
                AdmissionReason::ProviderUnavailable,
                Some(
                    cooldown
                        .until
                        .saturating_duration_since(now)
                        .max(Duration::from_secs(1)),
                ),
            ));
        }
        Ok(())
    }
}
struct Cooldown {
    until: Instant,
    probing: bool,
}
#[derive(Default, Clone)]
struct RouteState {
    strategy: Option<RoutingStrategy>,
    members: Vec<(String, u32)>,
    cursor: usize,
    credits: BTreeMap<String, i128>,
}
struct Binding {
    at: Instant,
    provider: String,
    model: String,
    epoch: u64,
}

pub(crate) struct Candidate<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub model_id: &'a str,
    pub epoch: u64,
    pub limits: &'a [QuotaLimit],
    pub path: &'a [Arc<crate::ModelRoute>],
    pub budget: Option<&'a crate::ProviderBudget>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdmissionReason {
    Busy,
    DailyLimit,
    Pacing,
    CreditReserve,
    CreditUnknown,
    QuotaPending,
    QuotaExhausted,
    QuotaWindowMissing,
    ProviderUnavailable,
    BindingInvalidated,
}
impl AdmissionReason {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Busy => "budget_busy",
            Self::DailyLimit => "daily_limit",
            Self::Pacing => "quota_pacing",
            Self::CreditReserve => "credit_reserve",
            Self::CreditUnknown => "credit_unknown",
            Self::QuotaPending => "quota_pending",
            Self::QuotaExhausted => "quota_exhausted",
            Self::QuotaWindowMissing => "quota_window_missing",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::BindingInvalidated => "binding_invalidated",
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScheduleUnavailable {
    pub reason: AdmissionReason,
    pub retry_after: Option<Duration>,
}
impl ScheduleUnavailable {
    fn new(reason: AdmissionReason, retry_after: Option<Duration>) -> Self {
        Self {
            reason,
            retry_after,
        }
    }
    pub(crate) fn pending() -> Self {
        Self::new(AdmissionReason::QuotaPending, Some(Duration::from_secs(1)))
    }
    pub(crate) fn merge(&mut self, other: Self) {
        if self.retry_after.is_none()
            || other
                .retry_after
                .is_some_and(|delay| self.retry_after.is_some_and(|old| delay < old))
        {
            *self = other;
        }
    }
    pub(crate) fn status(self) -> u16 {
        if matches!(
            self.reason,
            AdmissionReason::QuotaExhausted
                | AdmissionReason::DailyLimit
                | AdmissionReason::Pacing
                | AdmissionReason::CreditReserve
        ) {
            429
        } else {
            503
        }
    }
    pub(crate) fn message(self) -> &'static str {
        match self.reason {
            AdmissionReason::Busy => "another request is using the last budget margin",
            AdmissionReason::DailyLimit => "daily quota allowance reached",
            AdmissionReason::Pacing => "usage is ahead of the reset schedule",
            AdmissionReason::CreditReserve => "credit reserve reached",
            AdmissionReason::CreditUnknown => "current USD balance cannot be determined",
            AdmissionReason::QuotaPending => {
                "provider quota observation is refreshing; retry shortly"
            }
            AdmissionReason::QuotaExhausted => "configured provider usage limit is reached",
            AdmissionReason::QuotaWindowMissing => {
                "configured quota window is absent from provider observations"
            }
            AdmissionReason::ProviderUnavailable => {
                "provider is cooling down after an upstream failure"
            }
            AdmissionReason::BindingInvalidated => {
                "provider binding changed; prepare a new execution"
            }
        }
    }
}
impl SchedulingState {
    pub fn recent(&self, gateway: &str, route: &str) -> Option<(String, i64, String)> {
        self.0
            .lock()
            .expect("scheduling state")
            .recent
            .get(&(gateway.into(), route.into()))
            .cloned()
    }

    pub fn invalidate_provider(&self, gateway_id: &str, provider_id: &str) {
        let mut state = self.0.lock().expect("scheduling state");
        let provider = state
            .providers
            .entry((gateway_id.into(), provider_id.into()))
            .or_default();
        provider.epoch = provider.epoch.wrapping_add(1);
        provider.cooldown_generation = provider.cooldown_generation.wrapping_add(1);
        provider.cooldown = None;
        provider.speeds.clear();
        state.sessions.retain(|(gateway, _, _, _), binding| {
            gateway != gateway_id || binding.provider != provider_id
        });
    }
    pub fn invalidate_credentials(&self, gateway_id: &str, provider_id: &str) {
        let mut state = self.0.lock().expect("scheduling state");
        let provider = state
            .providers
            .entry((gateway_id.into(), provider_id.into()))
            .or_default();
        provider.epoch = provider.epoch.wrapping_add(1);
        let epoch = provider.epoch;
        provider.cooldown_generation = provider.cooldown_generation.wrapping_add(1);
        if let Some(cooldown) = &mut provider.cooldown {
            cooldown.probing = false;
        }
        for ((gateway, _, _, _), binding) in &mut state.sessions {
            if gateway == gateway_id && binding.provider == provider_id {
                binding.epoch = epoch;
            }
        }
    }
    pub(crate) fn epoch(&self, gateway: &str, provider: &str) -> u64 {
        self.0
            .lock()
            .expect("scheduling state")
            .providers
            .entry((gateway.into(), provider.into()))
            .or_default()
            .epoch
    }
    pub(crate) fn next_retry(
        &self,
        gateway: &str,
        candidates: &[Candidate<'_>],
        quotas: &dyn QuotaSource,
    ) -> Option<Duration> {
        let now_ms = crate::analytics::now_ms();
        let facts: Vec<_> = candidates
            .iter()
            .map(|candidate| quota::evaluate(candidate, quotas, now_ms))
            .collect();
        let now = Instant::now();
        let state = self.0.lock().expect("scheduling state");
        let mut retry = None;
        for (candidate, quota) in candidates.iter().zip(facts) {
            let Some(provider) = state
                .providers
                .get(&(gateway.into(), candidate.provider.into()))
            else {
                continue;
            };
            if provider.epoch != candidate.epoch {
                continue;
            }
            let quota_delay = match quota {
                Ok(_) => Duration::ZERO,
                Err(blocked) => match blocked.retry_after {
                    Some(delay) => delay,
                    None => continue,
                },
            };
            let health_delay = provider
                .cooldown
                .as_ref()
                .map_or(Duration::ZERO, |cooldown| {
                    cooldown.until.saturating_duration_since(now)
                });
            earliest(
                &mut retry,
                quota_delay.max(health_delay).max(Duration::from_secs(1)),
            );
        }
        retry
    }
    pub(crate) fn acquire(
        &self,
        gateway: &str,
        candidate: &Candidate<'_>,
        quotas: &dyn QuotaSource,
    ) -> Result<SchedulePermit, ScheduleUnavailable> {
        let facts = quota::evaluate(candidate, quotas, crate::analytics::now_ms())?;
        let mut state = self.0.lock().expect("scheduling state");
        let provider = state
            .providers
            .entry((gateway.into(), candidate.provider.into()))
            .or_default();
        provider.admission(candidate.epoch, Instant::now())?;
        if facts.tight && provider.active > 0 {
            return Err(ScheduleUnavailable::new(
                AdmissionReason::Busy,
                Some(Duration::from_secs(1)),
            ));
        }
        provider.active += 1;
        let probe = if let Some(cooldown) = &mut provider.cooldown {
            cooldown.probing = true;
            true
        } else {
            false
        };
        Ok(SchedulePermit {
            state: self.clone(),
            gateway: gateway.into(),
            provider: candidate.provider.into(),
            epoch: provider.epoch,
            generation: provider.cooldown_generation,
            probe,
            refresh_after: facts.tight && !candidate.limits.is_empty(),
        })
    }
}
fn earliest(value: &mut Option<Duration>, delay: Duration) {
    *value = Some(value.map_or(delay, |old| old.min(delay)));
}

pub(crate) struct SchedulePermit {
    state: SchedulingState,
    gateway: String,
    provider: String,
    epoch: u64,
    generation: u64,
    probe: bool,
    pub(crate) refresh_after: bool,
}
impl SchedulePermit {
    pub(crate) fn responded(&self, status: u16) {
        if !self.probe || !(200..300).contains(&status) {
            return;
        }
        let mut state = self.state.0.lock().expect("scheduling state");
        let provider = state
            .providers
            .get_mut(&(self.gateway.clone(), self.provider.clone()))
            .expect("captured provider");
        if provider.epoch == self.epoch && provider.cooldown_generation == self.generation {
            provider.cooldown = None;
        }
    }
    pub(crate) fn cool(&self, duration: Duration) {
        let mut state = self.state.0.lock().expect("scheduling state");
        let provider = state
            .providers
            .get_mut(&(self.gateway.clone(), self.provider.clone()))
            .expect("captured provider");
        if provider.epoch != self.epoch {
            return;
        }
        let until = Instant::now() + duration;
        let until = provider
            .cooldown
            .as_ref()
            .map_or(until, |old| old.until.max(until));
        provider.cooldown_generation = provider.cooldown_generation.wrapping_add(1);
        provider.cooldown = Some(Cooldown {
            until,
            probing: false,
        });
    }
    pub(crate) fn selected(&self, candidate: &Candidate<'_>, reason: &str) {
        let mut state = self.state.0.lock().expect("scheduling state");
        if state.providers[&(self.gateway.clone(), self.provider.clone())].epoch != self.epoch {
            return;
        }
        for r in candidate.path {
            state.recent.insert(
                (self.gateway.clone(), r.record_key.clone()),
                (
                    candidate.model.to_owned(),
                    crate::analytics::now_ms(),
                    reason.into(),
                ),
            );
        }
    }
    pub(crate) fn speed(&self, model: &str, ms: f64) {
        let mut state = self.state.0.lock().expect("scheduling state");
        if let Some(p) = state
            .providers
            .get_mut(&(self.gateway.clone(), self.provider.clone()))
            && p.epoch == self.epoch
            && ms > 0.
        {
            p.speeds
                .entry(model.into())
                .and_modify(|v| *v = *v * 0.75 + ms * 0.25)
                .or_insert(ms);
        }
    }
    pub(crate) fn bind_session(&self, route: &str, model: &str, session: &SessionIdentity) {
        let mut state = self.state.0.lock().expect("scheduling state");
        let provider = state
            .providers
            .get(&(self.gateway.clone(), self.provider.clone()))
            .expect("captured provider");
        if provider.epoch != self.epoch {
            return;
        }
        state.sessions.insert(
            (
                self.gateway.clone(),
                session.namespace.clone(),
                session.id.clone(),
                route.into(),
            ),
            Binding {
                at: Instant::now(),
                provider: self.provider.clone(),
                model: model.into(),
                epoch: self.epoch,
            },
        );
    }
}
impl Drop for SchedulePermit {
    fn drop(&mut self) {
        let mut state = self.state.0.lock().expect("scheduling state");
        if let Some(provider) = state
            .providers
            .get_mut(&(self.gateway.clone(), self.provider.clone()))
        {
            provider.active = provider.active.saturating_sub(1);
            if self.probe
                && provider.epoch == self.epoch
                && provider.cooldown_generation == self.generation
                && let Some(cooldown) = &mut provider.cooldown
            {
                cooldown.probing = false;
            }
        }
    }
}

#[cfg(test)]
mod tests;
