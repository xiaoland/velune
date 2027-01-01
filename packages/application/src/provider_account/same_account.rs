use crate::{
    config::{GatewayConfig, Protocol},
    data_changes::DataChanges,
    provider_authentication::AuthenticationMaterial,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use velune_agent_runtime::{execution::ExecutionTarget, probe::ProbeBudget};
use velune_application_api::DataTopic;

#[derive(Clone, PartialEq, Eq)]
struct Subscription {
    provider_id: String,
    credential_id: String,
    generation: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AccountCapture {
    gateway_id: String,
    target: ExecutionTarget,
    auth_path: PathBuf,
    subscriptions: Vec<Subscription>,
}

impl AccountCapture {
    fn subscriptions(gateway: &GatewayConfig) -> Vec<Subscription> {
        gateway
            .providers
            .iter()
            .filter_map(|provider| match &provider.authentication.material {
                AuthenticationMaterial::CodexSubscription {
                    credential_id,
                    configured: true,
                } if provider.enabled && provider.protocol == Protocol::Responses => {
                    Some(Subscription {
                        provider_id: provider.id.clone(),
                        credential_id: credential_id.clone(),
                        generation: provider.authentication.generation,
                    })
                }
                _ => None,
            })
            .collect()
    }

    pub(crate) fn new(
        gateway: &GatewayConfig,
        target: ExecutionTarget,
        auth_path: PathBuf,
    ) -> Option<Self> {
        let subscriptions = Self::subscriptions(gateway);
        (!subscriptions.is_empty()).then(|| Self {
            gateway_id: gateway.id.clone(),
            target,
            auth_path,
            subscriptions,
        })
    }

    pub(crate) fn read(&self, home: &Path) -> Vec<String> {
        let limit = 64 * 1024;
        let budget = ProbeBudget::new(Duration::from_secs(2));
        let Ok((login, _)) = self
            .target
            .read_file_slice(&self.auth_path, limit, 0, limit, &budget)
        else {
            return Vec::new();
        };
        self.subscriptions
            .iter()
            .filter(|subscription| {
                crate::subscription_auth::matches_codex_login(
                    home,
                    &subscription.credential_id,
                    subscription.generation,
                    &login,
                )
            })
            .map(|subscription| subscription.provider_id.clone())
            .collect()
    }

    fn paths<'a>(&'a self, home: &'a Path) -> impl Iterator<Item = PathBuf> + 'a {
        self.target
            .is_local()
            .then(|| self.auth_path.clone())
            .into_iter()
            .chain(self.subscriptions.iter().filter_map(move |subscription| {
                crate::subscription_auth::credential_path(home, &subscription.credential_id).ok()
            }))
    }
}

struct Entry {
    capture: AccountCapture,
    version: u64,
    result: Option<Vec<String>>,
    pending: bool,
    running: Option<u64>,
}

#[derive(Default)]
struct State {
    entries: BTreeMap<String, Entry>,
    version: u64,
    inflight: usize,
    stopped: bool,
}

pub(crate) struct SameAccountObservations {
    home: PathBuf,
    state: Mutex<State>,
    changes: OnceLock<DataChanges>,
}

impl SameAccountObservations {
    pub(super) fn new(home: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            home,
            state: Mutex::default(),
            changes: OnceLock::new(),
        })
    }

    pub(super) fn set_data_changes(&self, changes: DataChanges) {
        let _ = self.changes.set(changes);
    }

    fn publish(&self) {
        if let Some(changes) = self.changes.get() {
            changes.publish(DataTopic::RuntimeModels);
        }
    }

    /// Returns the current result and whether the observed paths changed.
    pub(crate) fn observe(
        self: &Arc<Self>,
        runtime: &str,
        capture: Option<AccountCapture>,
    ) -> (Vec<String>, bool) {
        let changed = {
            let mut state = self.state.lock().unwrap();
            if state.stopped {
                return (Vec::new(), false);
            }
            if let Some(entry) = state.entries.get(runtime)
                && Some(&entry.capture) == capture.as_ref()
            {
                return (entry.result.clone().unwrap_or_default(), false);
            }
            let old = state.entries.remove(runtime);
            if let Some(capture) = capture {
                state.version += 1;
                let version = state.version;
                state.entries.insert(
                    runtime.to_owned(),
                    Entry {
                        capture,
                        version,
                        result: None,
                        pending: true,
                        running: None,
                    },
                );
            } else if old.is_none() {
                return (Vec::new(), false);
            }
            old.is_some_and(|entry| entry.result.is_some_and(|keys| !keys.is_empty()))
        };
        if changed {
            self.publish();
        }
        self.start();
        (Vec::new(), true)
    }

    #[cfg(test)]
    pub(crate) fn settled(&self, runtime: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .entries
            .get(runtime)
            .is_some_and(|entry| {
                !entry.pending && entry.running.is_none() && entry.result.is_some()
            })
    }

    pub(crate) fn refresh_remote(self: &Arc<Self>, runtime: &str) {
        {
            let mut state = self.state.lock().unwrap();
            if let Some(entry) = state.entries.get_mut(runtime)
                && !entry.capture.target.is_local()
                && entry.running.is_none()
            {
                entry.pending = true;
            }
        }
        self.start();
    }

    pub(super) fn refresh_remote_providers(
        self: &Arc<Self>,
        providers: &BTreeSet<(String, String)>,
    ) {
        {
            let mut state = self.state.lock().unwrap();
            for entry in state.entries.values_mut() {
                if !entry.capture.target.is_local()
                    && entry.running.is_none()
                    && entry.capture.subscriptions.iter().any(|subscription| {
                        providers.contains(&(
                            entry.capture.gateway_id.clone(),
                            subscription.provider_id.clone(),
                        ))
                    })
                {
                    entry.pending = true;
                }
            }
        }
        self.start();
    }

    pub(super) fn configure(self: &Arc<Self>, gateways: &[GatewayConfig]) {
        let changed = {
            let mut state = self.state.lock().unwrap();
            state.version += 1;
            let version = state.version;
            let mut changed = false;
            state.entries.retain(|_, entry| {
                let subscriptions = gateways
                    .iter()
                    .find(|gateway| gateway.id == entry.capture.gateway_id)
                    .map(AccountCapture::subscriptions)
                    .unwrap_or_default();
                if entry.capture.subscriptions != subscriptions {
                    changed |= entry.result.take().is_some_and(|keys| !keys.is_empty());
                    entry.capture.subscriptions = subscriptions;
                    entry.version = version;
                    entry.pending = true;
                }
                !entry.capture.subscriptions.is_empty()
            });
            changed
        };
        if changed {
            self.publish();
        }
        self.start();
    }

    pub(crate) fn watch_paths(&self) -> BTreeSet<PathBuf> {
        self.state
            .lock()
            .unwrap()
            .entries
            .values()
            .flat_map(|entry| entry.capture.paths(&self.home))
            .collect()
    }

    pub(crate) fn paths_changed(self: &Arc<Self>, touches: impl Fn(&Path) -> bool) {
        let changed = {
            let mut state = self.state.lock().unwrap();
            state.version += 1;
            let version = state.version;
            let mut changed = false;
            for entry in state
                .entries
                .values_mut()
                .filter(|entry| entry.capture.paths(&self.home).any(|path| touches(&path)))
            {
                changed |= entry.result.take().is_some_and(|keys| !keys.is_empty());
                entry.version = version;
                entry.pending = true;
            }
            changed
        };
        if changed {
            self.publish();
        }
        self.start();
    }

    pub(super) fn stop(&self) {
        let mut state = self.state.lock().unwrap();
        state.stopped = true;
        state.entries.clear();
    }

    fn start(self: &Arc<Self>) {
        loop {
            let job = {
                let mut state = self.state.lock().unwrap();
                if state.stopped || state.inflight >= super::MAX_INFLIGHT {
                    return;
                }
                let Some((runtime, entry)) = state
                    .entries
                    .iter_mut()
                    .find(|(_, entry)| entry.pending && entry.running.is_none())
                else {
                    return;
                };
                entry.pending = false;
                entry.running = Some(entry.version);
                let job = (runtime.clone(), entry.version, entry.capture.clone());
                state.inflight += 1;
                job
            };
            let (runtime, version, capture) = job;
            let service = self.clone();
            let worker_runtime = runtime.clone();
            let spawned = std::thread::Builder::new()
                .name("same-account".into())
                .spawn(move || {
                    let result = capture.read(&service.home);
                    service.finish(&worker_runtime, version, result);
                    service.start();
                });
            if spawned.is_err() {
                self.finish(&runtime, version, Vec::new());
            }
        }
    }

    fn finish(&self, runtime: &str, version: u64, result: Vec<String>) {
        let changed = {
            let mut state = self.state.lock().unwrap();
            state.inflight -= 1;
            let Some(entry) = state.entries.get_mut(runtime) else {
                return;
            };
            if entry.running != Some(version) {
                return;
            }
            entry.running = None;
            if entry.version != version {
                return;
            }
            let changed = entry.result.as_deref().unwrap_or_default() != result;
            entry.result = Some(result);
            changed
        };
        if changed {
            self.publish();
        }
    }
}
