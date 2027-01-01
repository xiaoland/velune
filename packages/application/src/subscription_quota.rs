use crate::{
    ProviderQuotaHistory, ProviderQuotaStatus, QuotaAlert, QuotaAlertKind, QuotaAlerts,
    QuotaBalanceObservation, QuotaFreshness, QuotaHistoryBalance, QuotaHistoryPoint,
    QuotaHistoryWindow, QuotaObservation, QuotaPaceObservation, QuotaPaceStatus,
    QuotaWindowObservation,
};
use crate::{
    config::{ExecutionBackend, GatewayConfig, ProviderQuotaSource},
    provider_authentication::AuthenticationMaterial,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use velune_gateway::{QuotaSnapshot, QuotaSource, QuotaWindow};

mod budget;
mod queries;

mod collection;
mod projection;

use collection::{collect, collect_kimi};
use projection::{
    alert_conditions, antigravity_projection, antigravity_window_fresh, history_point, pace,
};

type Key = (String, String);
struct Observation {
    windows: Vec<QuotaWindow>,
    balances: Vec<QuotaBalanceObservation>,
    available: Option<bool>,
    observed_at_ms: i64,
    expires_at_ms: i64,
}
type ObservationResult = Result<Observation, ()>;
const RETAINED_ALERTS: usize = 64;
#[derive(Clone, PartialEq, Eq)]
struct Binding {
    id: String,
    generation: u64,
    source: crate::config::ProviderQuotaSource,
    codex_client_version: Option<String>,
    binary: Option<String>,
    directory: LoginDirectory,
    kimi: Option<crate::kimi_quota::Capture>,
    ark: Option<crate::ark_quota::Capture>,
    account: Option<crate::api_account_quota::Capture>,
    ssh_destination: Option<String>,
}
impl Binding {
    fn execution_target(
        p: &crate::config::ProviderDefinition,
        source: ProviderQuotaSource,
    ) -> Option<Self> {
        let (binary, ssh_destination) = match &p.execution_backend {
            ExecutionBackend::AntigravityCli {
                binary,
                ssh_destination,
            }
            | ExecutionBackend::DevinCli {
                binary,
                ssh_destination,
            } => (binary, ssh_destination),
            _ => return None,
        };
        Some(Self {
            id: p.credential_reference(),
            generation: p.authentication.generation,
            source,
            codex_client_version: None,
            binary: Some(binary.clone()),
            ssh_destination: ssh_destination.clone(),
            directory: LoginDirectory::Owned,
            kimi: None,
            ark: None,
            account: None,
        })
    }

    fn uses_execution_target(&self) -> bool {
        matches!(
            self.source,
            ProviderQuotaSource::AntigravityCliUsage | ProviderQuotaSource::DevinCliUsage
        )
    }

    fn epoch(&self) -> String {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(
            format!("{:?}\0{}\0{}", self.source, self.id, self.generation).as_bytes(),
        );
        format!("{digest:x}")[..16].into()
    }
}
fn cli_binary(provider: &crate::config::ProviderDefinition) -> Option<String> {
    match &provider.execution_backend {
        crate::config::ExecutionBackend::ClaudeCli { binary } => Some(binary.clone()),
        crate::config::ExecutionBackend::Http
        | crate::config::ExecutionBackend::DevinCli { .. }
        | crate::config::ExecutionBackend::AntigravityCli { .. } => None,
    }
}
#[derive(Clone, PartialEq, Eq)]
enum LoginDirectory {
    Owned,
    Linked(Option<String>),
}
#[derive(Clone)]
struct ViewBinding {
    binding: Option<Binding>,
    incarnation: String,
}
#[derive(Clone)]
struct Entry {
    incarnation: String,
    binding: Option<Binding>,
    owner: Option<crate::kimi_quota::Owner>,
    reservation: Option<crate::kimi_quota::Owner>,
    identity_rejected: bool,
    windows: Vec<QuotaWindow>,
    balances: Vec<QuotaBalanceObservation>,
    available: Option<bool>,
    observed_at_ms: i64,
    expires_at_ms: i64,
    limits: Vec<crate::config::QuotaLimit>,
    alerting: BTreeSet<String>,
    running: bool,
    resample: bool,
    retry_at: Instant,
    demand_until: Option<Instant>,
    problem: Option<String>,
    cancel: tokio::sync::watch::Sender<bool>,
}
impl Entry {
    fn expire_observation(&mut self) {
        let expired = now_ms();
        self.expires_at_ms = self.expires_at_ms.min(expired);
        for window in &mut self.windows {
            window.expires_at_ms = window.expires_at_ms.min(expired);
        }
    }
}
#[derive(Default)]
struct State {
    entries: BTreeMap<Key, Entry>,
    inflight: usize,
    stopped: bool,
    alerts: VecDeque<QuotaAlert>,
    alert_sequence: u64,
}
pub(crate) struct SubscriptionQuota {
    home: PathBuf,
    scheduling: velune_gateway::SchedulingState,
    defer_identity_retirement: bool,
    identity_changes: Arc<Mutex<BTreeSet<Key>>>,
    identity_waker: Arc<Mutex<Option<std::task::Waker>>>,
    state: Mutex<State>,
    changes: OnceLock<crate::data_changes::DataChanges>,
    refresh_thread: OnceLock<std::thread::Thread>,
    history: Arc<crate::quota_history::QuotaHistory>,
}
struct GatewayView {
    service: Arc<SubscriptionQuota>,
    gateway_id: String,
    bindings: BTreeMap<String, ViewBinding>,
}

enum Refresh {
    IfDue,
    Forced,
    Explicit,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|v| i64::try_from(v.as_millis()).ok())
        .unwrap_or(0)
}
fn fresh(entry: &Entry) -> bool {
    let now = now_ms();
    if entry
        .binding
        .as_ref()
        .is_some_and(|binding| binding.source == ProviderQuotaSource::AntigravityCliUsage)
    {
        return entry
            .windows
            .iter()
            .any(|window| antigravity_window_fresh(window, now));
    }
    entry.observed_at_ms > 0
        && entry.observed_at_ms <= now
        && entry.expires_at_ms > now
        && entry
            .windows
            .iter()
            .all(|w| w.reset_at_ms.is_none_or(|reset| reset > now))
}
fn refresh_deadline(entry: &Entry, now: Instant) -> Option<Instant> {
    let binding = entry.binding.as_ref()?;
    if entry.running
        || (binding.source == ProviderQuotaSource::ArkCodingUsage && binding.ark.is_none())
    {
        return None;
    }
    let until = entry.demand_until?;
    let due = if !fresh(entry) || (binding.kimi.is_some() && entry.owner.is_none()) {
        now
    } else {
        let expiry = entry.expires_at_ms.saturating_sub(10_000);
        let expiry = entry
            .windows
            .iter()
            .filter_map(|window| window.reset_at_ms)
            .fold(expiry, i64::min);
        now + Duration::from_millis(expiry.saturating_sub(now_ms()).max(0) as u64)
    };
    let deadline = entry.retry_at.max(due);
    (deadline < until).then_some(deadline)
}

impl SubscriptionQuota {
    pub(crate) fn new(
        home: PathBuf,
        gateways: &[GatewayConfig],
        scheduling: velune_gateway::SchedulingState,
    ) -> Arc<Self> {
        let service = Arc::new(Self {
            history: Arc::new(crate::quota_history::QuotaHistory::new(
                home.join("quota-history"),
            )),
            home,
            scheduling,
            defer_identity_retirement: false,
            identity_changes: Arc::default(),
            identity_waker: Arc::default(),
            changes: OnceLock::new(),
            refresh_thread: OnceLock::new(),
            state: Mutex::new(State::default()),
        });
        service.configure(gateways);
        Self::start_refresh(&service);
        service
    }
    pub(crate) fn fork_configuration(&self, gateways: &[GatewayConfig]) -> Arc<Self> {
        let state = self.state.lock().expect("quota state");
        let service = Arc::new(Self {
            home: self.home.clone(),
            scheduling: self.scheduling.clone(),
            defer_identity_retirement: true,
            identity_changes: self.identity_changes.clone(),
            identity_waker: self.identity_waker.clone(),
            changes: self.changes.clone(),
            refresh_thread: OnceLock::new(),
            history: self.history.clone(),
            state: Mutex::new(State {
                entries: state
                    .entries
                    .iter()
                    .map(|(key, entry)| {
                        let mut snapshot = entry.clone();
                        snapshot.cancel = tokio::sync::watch::channel(false).0;
                        snapshot.running = false;
                        snapshot.resample = false;
                        (key.clone(), snapshot)
                    })
                    .collect(),
                alerts: state.alerts.clone(),
                alert_sequence: state.alert_sequence,
                ..State::default()
            }),
        });
        drop(state);
        service.configure(gateways);
        Self::start_refresh(&service);
        service
    }

    fn start_refresh(service: &Arc<Self>) {
        let weak = Arc::downgrade(service);
        let worker = std::thread::Builder::new()
            .name("velune-quota-refresh".into())
            .spawn(move || {
                loop {
                    let Some(service) = weak.upgrade() else {
                        return;
                    };
                    let now = Instant::now();
                    let mut due = Vec::new();
                    let mut next = None;
                    {
                        let state = service.state.lock().expect("quota state");
                        if state.stopped {
                            return;
                        }
                        if state.inflight < 4 {
                            for (key, entry) in &state.entries {
                                let Some(deadline) = refresh_deadline(entry, now) else {
                                    continue;
                                };
                                if deadline <= now {
                                    due.push((
                                        key.clone(),
                                        ViewBinding {
                                            binding: entry.binding.clone(),
                                            incarnation: entry.incarnation.clone(),
                                        },
                                    ));
                                } else {
                                    next = Some(next.map_or(deadline, |previous: Instant| {
                                        previous.min(deadline)
                                    }));
                                }
                            }
                        }
                    }
                    if !due.is_empty() {
                        for ((gateway, provider), binding) in due {
                            let _ = service.query_binding_inner(
                                &gateway,
                                &provider,
                                Refresh::IfDue,
                                Some(&binding),
                                false,
                            );
                        }
                        continue;
                    }
                    drop(service);
                    match next {
                        Some(deadline) => std::thread::park_timeout(
                            deadline.saturating_duration_since(Instant::now()),
                        ),
                        None => std::thread::park(),
                    }
                }
            });
        match worker {
            Ok(worker) => {
                let _ = service.refresh_thread.set(worker.thread().clone());
            }
            Err(_) => {
                tracing::warn!(target: "velune_application", event = "quota_refresh_unavailable")
            }
        }
    }

    fn wake_refresh(&self) {
        if let Some(thread) = self.refresh_thread.get() {
            thread.unpark();
        }
    }

    pub(crate) fn set_data_changes(&self, changes: crate::data_changes::DataChanges) {
        let _ = self.changes.set(changes);
    }

    fn publish(&self, topic: velune_application_api::DataTopic) {
        if let Some(changes) = self.changes.get() {
            changes.publish(topic);
        }
    }

    pub(crate) fn set_identity_waker(&self, waker: Option<std::task::Waker>) {
        *self.identity_waker.lock().expect("quota identity waker") = waker;
    }

    pub(crate) fn take_identity_changes(&self) -> BTreeSet<Key> {
        std::mem::take(
            &mut *self
                .identity_changes
                .lock()
                .expect("quota identity changes"),
        )
    }

    pub(crate) fn configure(&self, gateways: &[GatewayConfig]) {
        let desired: BTreeMap<Key, (Option<Binding>, Vec<crate::config::QuotaLimit>)> = gateways
            .iter()
            .flat_map(|g| {
                g.providers.iter().filter(|p| p.enabled).map(|p| {
                    let source = p.effective_quota_source();
                    let binding: Option<Binding> = match (&p.authentication.material, source) {
                        (
                            AuthenticationMaterial::CodexSubscription { credential_id, .. },
                            crate::config::ProviderQuotaSource::CodexUsage,
                        ) => Some(Binding {
                            id: credential_id.clone(),
                            generation: p.authentication.generation,
                            source,
                            codex_client_version: Some(
                                p.effective_codex_client_version().into(),
                            ),
                            binary: None,
                            directory: LoginDirectory::Owned,
                            kimi: None,
                            ark: None,
                            account: None,
                            ssh_destination: None,
                        }),
                        (
                            AuthenticationMaterial::ClaudeCli { credential_id, .. },
                            crate::config::ProviderQuotaSource::ClaudeCliUsage,
                        ) => Some(Binding {
                            id: credential_id.clone(),
                            generation: p.authentication.generation,
                            source,
                            codex_client_version: None,
                            binary: cli_binary(p),
                            directory: LoginDirectory::Owned,
                            kimi: None,
                            ark: None,
                            account: None,
                            ssh_destination: None,
                        }),
                        (
                            AuthenticationMaterial::ClaudeCliLinked { config_dir, .. },
                            crate::config::ProviderQuotaSource::ClaudeCliUsage,
                        ) => Some(Binding {
                            id: p.id.clone(),
                            generation: p.authentication.generation,
                            source,
                            codex_client_version: None,
                            binary: cli_binary(p),
                            directory: LoginDirectory::Linked(config_dir.clone()),
                            kimi: None,
                            ark: None,
                            account: None,
                            ssh_destination: None,
                        }),
                        (
                            AuthenticationMaterial::ApiKey { value },
                            crate::config::ProviderQuotaSource::KimiUsage,
                        ) => crate::config::kimi_quota_region(&p.endpoint).map(|region| {
                            Binding {
                                id: p.id.clone(),
                                generation: p.authentication.generation,
                                source,
                                codex_client_version: None,
                                binary: None,
                                directory: LoginDirectory::Owned,
                                ark: None,
                                account: None,
                                ssh_destination: None,
                                kimi: Some(crate::kimi_quota::Capture {
                                    region,
                                    key: value.clone(),
                                }),
                            }
                        }),
                        (
                            AuthenticationMaterial::ApiKey { .. },
                            crate::config::ProviderQuotaSource::ArkCodingUsage,
                        ) => Some(Binding {
                            id: p.id.clone(),
                            generation: p.authentication.generation,
                            source,
                            codex_client_version: None,
                            binary: None,
                            directory: LoginDirectory::Owned,
                            kimi: None,
                            account: None,
                            ssh_destination: None,
                            ark: p.quota_authentication.access_key().map(|key| {
                                crate::ark_quota::Capture {
                                    key: key.clone(),
                                    generation: p.quota_authentication.generation,
                                    confirmed: p
                                        .quota_authentication
                                        .description(p.authentication.generation)
                                        .binding_confirmed,
                                }
                            }),
                        }),
                        (
                            AuthenticationMaterial::ApiKey { value },
                            crate::config::ProviderQuotaSource::ApiAccount,
                        ) => velune_application_api::api_account_service(&p.endpoint).map(
                            |service| Binding {
                                id: p.id.clone(),
                                generation: p.authentication.generation,
                                source,
                                codex_client_version: None,
                                binary: None,
                                directory: LoginDirectory::Owned,
                                kimi: None,
                                ark: None,
                                ssh_destination: None,
                                account: Some(crate::api_account_quota::Capture {
                                    service,
                                    key: value.clone(),
                                }),
                            },
                        ),
                        (
                            AuthenticationMaterial::AntigravityCli,
                            ProviderQuotaSource::AntigravityCliUsage,
                        )
                        | (
                            AuthenticationMaterial::DevinCli,
                            ProviderQuotaSource::DevinCliUsage,
                        ) => Binding::execution_target(p, source),
                        _ => None,
                    };
                    (
                        (g.id.clone(), p.id.clone()),
                        (binding, p.quota_limits.clone()),
                    )
                })
            })
            .collect();
        let mut state = self.state.lock().expect("quota state");
        let State {
            entries, alerts, ..
        } = &mut *state;
        alerts.retain(|alert| {
            let key = (alert.gateway_id.clone(), alert.provider_id.clone());
            let old = entries.get(&key).and_then(|entry| entry.binding.as_ref());
            !old.is_some_and(Binding::uses_execution_target)
                || desired
                    .get(&key)
                    .is_some_and(|(binding, _)| binding.as_ref() == old)
        });
        state.entries.retain(|key, entry| {
            if let Some((_, limits)) = desired.get(key) {
                entry.limits = limits.clone();
            }
            if desired.get(key).map(|(binding, _)| binding) == Some(&entry.binding) {
                return true;
            }
            let _ = entry.cancel.send(true);
            if let Some((binding, _)) = desired.get(key)
                && binding.as_ref().is_some_and(|b| b.kimi.is_some())
                && entry.binding.as_ref().is_some_and(|b| b.kimi.is_some())
            {
                entry.reservation = entry.owner.take().or(entry.reservation.take());
                entry.binding = binding.clone();
                entry.running = false;
                entry.identity_rejected = false;
                entry.cancel = tokio::sync::watch::channel(false).0;
                entry.retry_at = Instant::now();
                entry.problem = None;
                return true;
            }
            false
        });
        let history_bindings = desired
            .iter()
            .map(|((gateway, provider), (binding, _))| {
                (
                    crate::quota_history::QuotaHistory::name(gateway, provider),
                    binding.as_ref().map(Binding::epoch),
                )
            })
            .collect();
        for (key, (binding, limits)) in desired {
            state.entries.entry(key).or_insert_with(|| Entry {
                incarnation: crate::new_record_key(),
                binding,
                owner: None,
                reservation: None,
                identity_rejected: false,
                windows: Vec::new(),
                balances: Vec::new(),
                available: None,
                observed_at_ms: 0,
                expires_at_ms: 0,
                limits,
                alerting: BTreeSet::new(),
                running: false,
                resample: false,
                retry_at: Instant::now(),
                demand_until: None,
                problem: None,
                cancel: tokio::sync::watch::channel(false).0,
            });
        }
        drop(state);
        self.history.configure(history_bindings);
        self.wake_refresh();
    }
    pub(crate) async fn authorize(
        self: &Arc<Self>,
        gateway: &str,
        provider: &str,
        generation: u64,
    ) -> Result<(), velune_gateway::CredentialResolutionError> {
        use velune_gateway::CredentialResolutionError as Error;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let _ = self
                .query(gateway, provider, false)
                .map_err(|_| Error::Unavailable)?;
            {
                let state = self.state.lock().expect("quota state");
                let entry = state
                    .entries
                    .get(&(gateway.to_owned(), provider.to_owned()))
                    .ok_or(Error::StaleBinding)?;
                if state.stopped
                    || entry.binding.as_ref().is_none_or(|binding| {
                        binding.generation != generation || binding.kimi.is_none()
                    })
                {
                    return Err(Error::StaleBinding);
                }
                if entry.owner.is_some() {
                    return Ok(());
                }
                if entry.identity_rejected || !entry.running {
                    return Err(Error::Unavailable);
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::Timeout);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    pub(crate) fn identity_status(&self, gateway: &str, provider: &str) -> (bool, Option<String>) {
        let state = self.state.lock().expect("quota state");
        state
            .entries
            .get(&(gateway.to_owned(), provider.to_owned()))
            .map_or((false, None), |entry| {
                (
                    entry.owner.is_some(),
                    entry
                        .owner
                        .as_ref()
                        .or(entry.reservation.as_ref())
                        .map(crate::kimi_quota::Owner::label),
                )
            })
    }
    pub(crate) fn source(self: &Arc<Self>, gateway_id: &str) -> Arc<dyn QuotaSource> {
        Arc::new(GatewayView {
            service: self.clone(),
            gateway_id: gateway_id.into(),
            bindings: self
                .state
                .lock()
                .expect("quota state")
                .entries
                .iter()
                .filter(|(key, _)| key.0 == gateway_id)
                .map(|(key, entry)| {
                    (
                        key.1.clone(),
                        ViewBinding {
                            binding: entry.binding.clone(),
                            incarnation: entry.incarnation.clone(),
                        },
                    )
                })
                .collect(),
        })
    }
    pub(crate) fn stop(&self) {
        let mut state = self.state.lock().expect("quota state");
        state.stopped = true;
        for entry in state.entries.values_mut() {
            let _ = entry.cancel.send(true);
        }
        self.wake_refresh();
    }
}
impl Drop for SubscriptionQuota {
    fn drop(&mut self) {
        self.wake_refresh();
        self.stop();
    }
}
impl QuotaSource for GatewayView {
    fn daily(&self, provider: &str, w: &QuotaWindow, now: i64) -> Option<(f64, i64)> {
        self.allowance(provider, w, now)
    }
    fn usd_cents(&self, provider: &str, b: &velune_ai::CreditBudget) -> Option<u64> {
        self.balance(provider, b)
    }
    fn record_usage(
        &self,
        provider: &str,
        model: &str,
        b: &velune_ai::ProviderBudget,
        usage: velune_gateway::TokenUsage,
    ) {
        if self.debit(provider, model, b, usage).is_err() {
            tracing::warn!("无法记录路由预算用量");
        }
    }

    fn refresh_quota(&self, provider_id: &str) {
        if let Some(binding) = self.bindings.get(provider_id) {
            {
                let mut state = self.service.state.lock().expect("quota state");
                let Some(entry) = state
                    .entries
                    .get_mut(&(self.gateway_id.clone(), provider_id.to_owned()))
                    .filter(|entry| {
                        entry.binding == binding.binding && entry.incarnation == binding.incarnation
                    })
                else {
                    return;
                };
                entry.resample = entry.running;
                entry.expire_observation();
            }
            let _ = self.service.query_binding(
                &self.gateway_id,
                provider_id,
                Refresh::Forced,
                Some(binding),
            );
        }
    }
    fn snapshot(&self, provider_id: &str) -> QuotaSnapshot {
        let Some(binding) = self.bindings.get(provider_id) else {
            return QuotaSnapshot::Unknown;
        };
        let Ok(status) = self.service.query_binding(
            &self.gateway_id,
            provider_id,
            Refresh::IfDue,
            Some(binding),
        ) else {
            return QuotaSnapshot::Unknown;
        };
        if binding.binding.as_ref().is_some_and(|b| {
            b.source == crate::config::ProviderQuotaSource::ArkCodingUsage
                && b.ark.as_ref().is_none_or(|a| !a.confirmed)
        }) {
            return QuotaSnapshot::Unknown;
        }
        let status = status.observation;
        let windows: Vec<QuotaWindow> = status
            .windows
            .into_iter()
            .map(|w| QuotaWindow {
                id: w.id,
                model_ids: w.model_ids,
                used_percent: w.used_percent,
                reset_at_ms: w.reset_at_ms,
                window_ms: w.window_ms,
                observed_at_ms: w.observed_at_ms.expect("provider observation timestamp"),
                expires_at_ms: w.expires_at_ms.expect("provider observation expiry"),
            })
            .collect();
        if binding
            .binding
            .as_ref()
            .is_some_and(|binding| binding.source == ProviderQuotaSource::AntigravityCliUsage)
        {
            return antigravity_projection(windows);
        }
        match status.freshness {
            QuotaFreshness::Fresh => QuotaSnapshot::Known {
                windows,
                available: status.available,
            },
            QuotaFreshness::Stale => QuotaSnapshot::Stale {
                windows,
                available: status.available,
            },
            QuotaFreshness::Unknown => QuotaSnapshot::Unknown,
            QuotaFreshness::Unsupported => QuotaSnapshot::Unsupported,
        }
    }
}
#[cfg(test)]
mod availability_tests;
#[cfg(test)]
mod configuration_tests;
