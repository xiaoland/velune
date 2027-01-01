use crate::{config::GatewayConfig, provider_authentication::AuthenticationMaterial};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};
use velune_application_api::{
    ComposerQuotaCredits, DataTopic, ProviderAccountCredits, ProviderAccountDailyUsage,
    ProviderAccountFailure, ProviderAccountProfile, ProviderAccountResetGrant,
    ProviderAccountResets, ProviderAccountSource, ProviderAccountState, ProviderAccountStatus,
    ProviderAccountTopInvocation,
};
use velune_gateway::CredentialResolutionError;

mod collection;
mod model_usage;
mod projection;
pub(crate) mod same_account;

use collection::collect;
#[cfg(test)]
use collection::{collect_profile_payload, collect_reset_payload, collect_usage_payload, failure};
use projection::{empty_status, merge_analytics_status, status_from_entry};

const TTL: Duration = Duration::from_secs(15 * 60);
const RETRY_DELAY: Duration = Duration::from_secs(60);
const MAX_INFLIGHT: usize = 4;
type ProviderKey = (String, String);
type EntryKey = (String, CollectionScope);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CollectionScope {
    Credits,
    Full,
    Analysis,
}

impl CollectionScope {
    fn primary_source(self) -> ProviderAccountSource {
        match self {
            Self::Analysis => ProviderAccountSource::AnalyticsUsage,
            Self::Credits | Self::Full => ProviderAccountSource::Usage,
        }
    }
}

#[derive(Clone)]
struct Capture {
    credential_id: String,
    generation: u64,
    codex_client_version: String,
    cache_key: String,
}

#[derive(Clone)]
enum Binding {
    Unsupported,
    Unauthenticated,
    ChatGpt(Capture),
}

struct Entry {
    snapshot: Option<Snapshot>,
    failures: Vec<ProviderAccountFailure>,
    expired: bool,
    running: bool,
    force_pending: bool,
    fetched: Option<Instant>,
    fetched_at: Option<String>,
    retry_at: Instant,
    cancel: tokio::sync::watch::Sender<bool>,
}

#[derive(Default)]
struct State {
    bindings: BTreeMap<ProviderKey, Binding>,
    entries: BTreeMap<EntryKey, Entry>,
    stopped: bool,
    inflight: usize,
    demand: BTreeMap<EntryKey, Instant>,
}

#[derive(Clone, Default)]
struct Snapshot {
    identity_key: Option<String>,
    profile_identity_key: Option<String>,
    credits: Option<ProviderAccountCredits>,
    resets: Option<ProviderAccountResets>,
    profile: Option<ProviderAccountProfile>,
    model_usage: model_usage::Snapshot,
    credits_observed: Option<Observation>,
    reset_count_observed: Option<Observation>,
    reset_grants_observed: Option<Observation>,
    profile_observed: Option<Observation>,
}

#[derive(Clone)]
struct Observation {
    at: String,
    instant: Instant,
}

#[derive(Default)]
struct Collected {
    snapshot: Snapshot,
    failures: Vec<ProviderAccountFailure>,
    expired: bool,
    succeeded: bool,
}

pub(crate) struct ProviderAccountService {
    home: PathBuf,
    pub(crate) same_accounts: Arc<same_account::SameAccountObservations>,
    state: Mutex<State>,
    changes: OnceLock<crate::data_changes::DataChanges>,
}
impl ProviderAccountService {
    pub(crate) fn new(home: PathBuf, gateways: &[GatewayConfig]) -> Arc<Self> {
        let service = Arc::new(Self {
            same_accounts: same_account::SameAccountObservations::new(home.clone()),
            home,
            state: Mutex::new(State::default()),
            changes: OnceLock::new(),
        });
        service.configure(gateways);
        service
    }

    pub(crate) fn set_data_changes(&self, changes: crate::data_changes::DataChanges) {
        self.same_accounts.set_data_changes(changes.clone());
        let _ = self.changes.set(changes);
    }

    pub(crate) fn configure(&self, gateways: &[GatewayConfig]) {
        self.same_accounts.configure(gateways);
        let bindings: BTreeMap<_, _> = gateways
            .iter()
            .flat_map(|gateway| {
                gateway
                    .providers
                    .iter()
                    .filter(|provider| provider.enabled)
                    .map(move |provider| {
                        let binding = match &provider.authentication.material {
                            AuthenticationMaterial::CodexSubscription {
                                credential_id,
                                configured: true,
                            } => {
                                let generation = provider.authentication.generation;
                                let codex_client_version =
                                    provider.effective_codex_client_version();
                                Binding::ChatGpt(Capture {
                                    credential_id: credential_id.clone(),
                                    generation,
                                    codex_client_version: codex_client_version.to_owned(),
                                    cache_key: cache_key(
                                        credential_id,
                                        generation,
                                        codex_client_version,
                                    ),
                                })
                            }
                            AuthenticationMaterial::CodexSubscription { .. } => {
                                Binding::Unauthenticated
                            }
                            _ => Binding::Unsupported,
                        };
                        ((gateway.id.clone(), provider.id.clone()), binding)
                    })
            })
            .collect();
        let live: BTreeSet<_> = bindings
            .values()
            .filter_map(|binding| match binding {
                Binding::ChatGpt(capture) => Some(capture.cache_key.clone()),
                _ => None,
            })
            .collect();
        let mut state = self.state.lock().expect("provider account state");
        state.bindings = bindings;
        state.demand.retain(|(key, _), _| live.contains(key));
        state.entries.retain(|(key, _), entry| {
            if live.contains(key) {
                true
            } else {
                entry.cancel.send_replace(true);
                false
            }
        });
        self.publish();
    }

    fn publish(&self) {
        if let Some(changes) = self.changes.get() {
            changes.publish(DataTopic::ProviderAccount);
            changes.refresh_pending();
        }
    }

    pub(crate) fn stop(&self) {
        self.same_accounts.stop();
        let mut state = self.state.lock().expect("provider account state");
        state.stopped = true;
        for entry in state.entries.values() {
            entry.cancel.send_replace(true);
        }
        state.entries.clear();
        state.bindings.clear();
    }

    pub(crate) fn query(
        self: &Arc<Self>,
        gateway_id: &str,
        provider_id: &str,
        force: bool,
    ) -> Result<ProviderAccountStatus, crate::Error> {
        self.query_account(gateway_id, provider_id, force, false)
    }

    pub(crate) fn query_analysis(
        self: &Arc<Self>,
        gateway_id: &str,
        provider_id: &str,
        force: bool,
    ) -> Result<ProviderAccountStatus, crate::Error> {
        self.query_account(gateway_id, provider_id, force, true)
    }

    fn query_account(
        self: &Arc<Self>,
        gateway_id: &str,
        provider_id: &str,
        force: bool,
        include_analytics: bool,
    ) -> Result<ProviderAccountStatus, crate::Error> {
        let mut state = self.state.lock().expect("provider account state");
        if state.stopped {
            return Ok(empty_status(
                gateway_id,
                provider_id,
                ProviderAccountState::Failed,
                Some("账户报告服务已停止"),
            ));
        }
        let binding = account_binding(&state, gateway_id, provider_id)?;
        let capture = match binding {
            Binding::Unsupported => {
                return Ok(empty_status(
                    gateway_id,
                    provider_id,
                    ProviderAccountState::Unsupported,
                    None,
                ));
            }
            Binding::Unauthenticated => {
                return Ok(empty_status(
                    gateway_id,
                    provider_id,
                    ProviderAccountState::Unauthenticated,
                    None,
                ));
            }
            Binding::ChatGpt(capture) => capture,
        };
        let status = |entry: &Entry, refreshing| {
            let mut status = status_from_entry(gateway_id, provider_id, entry);
            if refreshing {
                status.refreshing = true;
                status.state = ProviderAccountState::Refreshing;
            }
            status
        };
        let mut full = self.query_capture(
            &mut state,
            capture.clone(),
            CollectionScope::Full,
            force,
            status,
        );
        if include_analytics {
            let analytics = self.query_capture(
                &mut state,
                capture,
                CollectionScope::Analysis,
                force,
                status,
            );
            merge_analytics_status(&mut full, analytics);
        }
        Ok(full)
    }

    pub(crate) fn query_credits(
        self: &Arc<Self>,
        gateway_id: &str,
        provider_id: &str,
        force: bool,
    ) -> Result<Option<(ComposerQuotaCredits, Option<String>)>, crate::Error> {
        let mut state = self.state.lock().expect("provider account state");
        if state.stopped {
            return Ok(None);
        }
        let Binding::ChatGpt(capture) = account_binding(&state, gateway_id, provider_id)? else {
            return Ok(None);
        };
        Ok(Some(self.query_capture(
            &mut state,
            capture,
            CollectionScope::Credits,
            force,
            credits_from_entry,
        )))
    }

    fn query_capture<T>(
        self: &Arc<Self>,
        state: &mut State,
        capture: Capture,
        scope: CollectionScope,
        force: bool,
        read: impl FnOnce(&Entry, bool) -> T,
    ) -> T {
        let capacity = state.inflight < MAX_INFLIGHT;
        let entry_key = (capture.cache_key.clone(), scope);
        let from_full = match scope {
            CollectionScope::Credits => fresh_full_credits(state, &capture.cache_key),
            CollectionScope::Full | CollectionScope::Analysis => None,
        };
        let now = Instant::now();
        let (result, start, refreshing) = {
            let entry = state
                .entries
                .entry(entry_key.clone())
                .or_insert_with(|| Entry {
                    snapshot: None,
                    failures: Vec::new(),
                    expired: false,
                    running: false,
                    force_pending: false,
                    fetched: None,
                    fetched_at: None,
                    retry_at: Instant::now(),
                    cancel: tokio::sync::watch::channel(false).0,
                });
            if let Some((snapshot, observed)) = from_full
                && !entry.running
                && !entry.expired
                && entry
                    .fetched
                    .is_none_or(|fetched| fetched < observed.instant)
            {
                entry.snapshot = Some(snapshot);
                entry.fetched = Some(observed.instant);
                entry.fetched_at = Some(observed.at);
                entry.failures.clear();
            }
            if force && !entry.expired {
                entry.force_pending = true;
            }
            let stale = entry_is_stale(entry);
            let refresh_requested = stale || entry.force_pending;
            let start = !entry.running
                && !entry.expired
                && capacity
                && Instant::now() >= entry.retry_at
                && refresh_requested;
            let retrying_failure =
                !entry.failures.is_empty() && !entry.force_pending && now < entry.retry_at;
            let refreshing =
                entry.running || (!entry.expired && refresh_requested && !retrying_failure);
            (read(entry, refreshing), start, refreshing)
        };
        if scope == CollectionScope::Credits || refreshing {
            let lease = if scope == CollectionScope::Credits {
                TTL + RETRY_DELAY * 2
            } else {
                RETRY_DELAY * 2
            };
            state.demand.insert(entry_key.clone(), now + lease);
            if let Some(changes) = self.changes.get() {
                changes.refresh_pending();
            }
        }
        if start {
            self.start(state, entry_key, capture);
        }
        result
    }

    fn start(self: &Arc<Self>, state: &mut State, key: EntryKey, capture: Capture) {
        let entry = state.entries.get_mut(&key).expect("provider account entry");
        let scope = key.1;
        entry.running = true;
        entry.force_pending = false;
        if scope == CollectionScope::Full {
            entry.failures.clear();
        }
        entry.expired = false;
        entry.retry_at = Instant::now() + RETRY_DELAY;
        let cancel = entry.cancel.subscribe();
        let cancel_signal = entry.cancel.clone();
        state.inflight += 1;
        let service = Arc::clone(self);
        std::thread::spawn(move || {
            let result = collect(service.home.clone(), capture, scope, cancel);
            service.finish(&key, &cancel_signal, result);
        });
    }

    pub(crate) fn advance(self: &Arc<Self>) -> Option<Instant> {
        let now = Instant::now();
        let mut state = self.state.lock().expect("provider account state");
        state.demand.retain(|_, until| *until > now);
        if state.stopped || state.inflight >= MAX_INFLIGHT {
            return None;
        }
        let mut next = None;
        let mut due = Vec::new();
        for (key, until) in &state.demand {
            let Some(entry) = state
                .entries
                .get(key)
                .filter(|entry| !entry.running && !entry.expired)
            else {
                continue;
            };
            let deadline = if entry.force_pending {
                entry.retry_at
            } else {
                entry.retry_at.max(entry.fetched.map_or(now, |at| at + TTL))
            };
            if deadline >= *until {
                continue;
            }
            if deadline <= now {
                if let Some(capture) = state.bindings.values().find_map(|binding| match binding {
                    Binding::ChatGpt(capture) if capture.cache_key == key.0 => {
                        Some(capture.clone())
                    }
                    _ => None,
                }) {
                    due.push((key.clone(), capture));
                }
            } else {
                next = Some(next.map_or(deadline, |previous: Instant| previous.min(deadline)));
            }
        }
        let slots = MAX_INFLIGHT - state.inflight;
        for (key, capture) in due.into_iter().take(slots) {
            self.start(&mut state, key, capture);
        }
        if state.inflight >= MAX_INFLIGHT {
            None
        } else {
            next
        }
    }

    fn finish(
        &self,
        key: &EntryKey,
        cancel_signal: &tokio::sync::watch::Sender<bool>,
        result: Result<Collected, String>,
    ) {
        let mut state = self.state.lock().expect("provider account state");
        state.inflight = state.inflight.saturating_sub(1);
        if let Some(changes) = self.changes.get() {
            changes.refresh_pending();
        }
        if *cancel_signal.borrow() {
            return;
        }
        let Some(entry) = state.entries.get_mut(key) else {
            return;
        };
        entry.running = false;
        match result {
            Ok(mut collected) => {
                if collected.succeeded {
                    let observed = match key.1 {
                        CollectionScope::Credits => collected.snapshot.credits_observed.clone(),
                        CollectionScope::Full | CollectionScope::Analysis => None,
                    }
                    .unwrap_or_else(observation_now);
                    entry.fetched = Some(observed.instant);
                    entry.fetched_at = Some(observed.at);
                }
                let mut old = entry.snapshot.take().unwrap_or_default();
                if collected.snapshot.identity_key.is_none() {
                    collected.snapshot.identity_key = old.identity_key;
                }
                if collected.snapshot.profile_identity_key.is_none() {
                    collected.snapshot.profile_identity_key = old.profile_identity_key;
                }
                if collected.snapshot.credits.is_none() {
                    collected.snapshot.credits = old.credits;
                }
                if let Some(new_resets) = &mut collected.snapshot.resets {
                    if new_resets.available_count.is_none() {
                        new_resets.available_count = old
                            .resets
                            .as_ref()
                            .and_then(|resets| resets.available_count);
                    }
                    if new_resets.grants.is_none() {
                        new_resets.grants =
                            old.resets.as_mut().and_then(|resets| resets.grants.take());
                    }
                } else {
                    collected.snapshot.resets = old.resets;
                }
                if collected.snapshot.profile.is_none() {
                    collected.snapshot.profile = old.profile;
                }
                collected
                    .snapshot
                    .model_usage
                    .retain_missing(old.model_usage);
                if collected.snapshot.credits_observed.is_none() {
                    collected.snapshot.credits_observed = old.credits_observed;
                }
                if collected.snapshot.reset_count_observed.is_none() {
                    collected.snapshot.reset_count_observed = old.reset_count_observed;
                }
                if collected.snapshot.reset_grants_observed.is_none() {
                    collected.snapshot.reset_grants_observed = old.reset_grants_observed;
                }
                if collected.snapshot.profile_observed.is_none() {
                    collected.snapshot.profile_observed = old.profile_observed;
                }
                entry.snapshot = Some(collected.snapshot);
                entry.failures = collected.failures;
                entry.expired = collected.expired;
                if collected.expired {
                    entry.retry_at = Instant::now() + TTL;
                } else if !entry.failures.is_empty() {
                    entry.retry_at = Instant::now() + RETRY_DELAY;
                }
            }
            Err(message) => {
                entry.expired = false;
                entry.failures = vec![ProviderAccountFailure {
                    source: key.1.primary_source(),
                    message,
                }];
                entry.retry_at = Instant::now() + RETRY_DELAY;
            }
        }
        if key.1 != CollectionScope::Credits && !entry.force_pending {
            state.demand.remove(key);
        }
        let providers = state
            .bindings
            .iter()
            .filter_map(|(provider, binding)| {
                matches!(binding, Binding::ChatGpt(capture) if capture.cache_key == key.0)
                    .then(|| provider.clone())
            })
            .collect();
        drop(state);
        self.same_accounts.refresh_remote_providers(&providers);
        self.publish();
    }
}

fn account_binding(
    state: &State,
    gateway_id: &str,
    provider_id: &str,
) -> Result<Binding, crate::Error> {
    state
        .bindings
        .get(&(gateway_id.to_owned(), provider_id.to_owned()))
        .cloned()
        .ok_or_else(|| crate::Error::not_found("提供商账户", provider_id))
}

fn fresh_full_credits(state: &State, cache_key: &str) -> Option<(Snapshot, Observation)> {
    let entry = state
        .entries
        .get(&(cache_key.into(), CollectionScope::Full))?;
    if entry.running
        || entry
            .failures
            .iter()
            .any(|failure| failure.source == ProviderAccountSource::Usage)
    {
        return None;
    }
    let snapshot = entry.snapshot.as_ref()?;
    let observed = snapshot.credits_observed.as_ref()?;
    if observed.instant.elapsed() >= TTL {
        return None;
    }
    Some((
        Snapshot {
            identity_key: snapshot.identity_key.clone(),
            credits: snapshot.credits.clone(),
            credits_observed: Some(observed.clone()),
            ..Snapshot::default()
        },
        observed.clone(),
    ))
}

fn credits_from_entry(entry: &Entry, refreshing: bool) -> (ComposerQuotaCredits, Option<String>) {
    let failed = entry.expired || !entry.failures.is_empty();
    let snapshot = entry.snapshot.as_ref();
    let stale = snapshot
        .and_then(|snapshot| snapshot.credits_observed.as_ref())
        .is_some_and(|observed| {
            failed
                || observed.instant.elapsed() >= TTL
                || entry
                    .fetched
                    .is_some_and(|fetched| fetched > observed.instant)
        });
    (
        ComposerQuotaCredits {
            observation: snapshot.and_then(|snapshot| snapshot.credits.clone()),
            stale,
            refreshing,
            failed,
        },
        snapshot.and_then(|snapshot| snapshot.identity_key.clone()),
    )
}

fn cache_key(credential_id: &str, generation: u64, codex_client_version: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"velune-provider-account-cache-v1\0");
    digest.update(credential_id.as_bytes());
    digest.update([0]);
    digest.update(generation.to_le_bytes());
    digest.update(codex_client_version.as_bytes());
    format!("sha256:{:x}", digest.finalize())
}

fn entry_is_stale(entry: &Entry) -> bool {
    entry.fetched.is_none_or(|time| time.elapsed() >= TTL)
        || entry.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .credits_observed
                .as_ref()
                .is_some_and(|observed| observed.instant.elapsed() >= TTL)
                || snapshot
                    .reset_count_observed
                    .as_ref()
                    .is_some_and(|observed| observed.instant.elapsed() >= TTL)
                || snapshot
                    .reset_grants_observed
                    .as_ref()
                    .is_some_and(|observed| observed.instant.elapsed() >= TTL)
                || snapshot
                    .profile_observed
                    .as_ref()
                    .is_some_and(|observed| observed.instant.elapsed() >= TTL)
                || snapshot.model_usage.is_stale()
        })
}

fn now_iso() -> String {
    use chrono::SecondsFormat;
    chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}
fn observation_now() -> Observation {
    Observation {
        at: now_iso(),
        instant: Instant::now(),
    }
}

#[cfg(test)]
mod tests;
