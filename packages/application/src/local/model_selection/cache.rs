use super::*;
use crate::local::observation::Observations;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use velune_application_api::{
    Failure, RuntimeModelCatalog, RuntimeModelKnown, RuntimeModelReadFailure,
};

/// How long an observation is current. Past it the list is still shown at once while a
/// new one is read behind it.
#[cfg(not(test))]
const MODEL_CATALOG_TTL: Duration = Duration::from_secs(120);
#[cfg(test)]
const MODEL_CATALOG_TTL: Duration = Duration::from_millis(400);
const MAX_MODEL_CATALOGS: usize = 64;
const STORE_FILE: &str = "model-catalogs.json";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CatalogKey {
    pub(super) source: Option<runtime_source::RuntimeSourceKey>,
    pub(super) space: Option<String>,
    pub(super) agent: Option<CohubAgent>,
    pub(super) catalog_model: Option<String>,
}

/// What survives a restart: the address of a catalog and a fingerprint of everything
/// its answer depends on (runtime configuration and execution target). A changed
/// fingerprint means the stored list belongs to a different source.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub(crate) struct Identity {
    runtime_id: String,
    space: Option<String>,
    agent: Option<String>,
    fingerprint: u64,
}

impl Identity {
    pub(super) fn new(
        runtime: &RuntimeInstance,
        execution: &runtime_execution::ResolvedExecution,
        key: &CatalogKey,
    ) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        // Everything that decides what is launched or asked: the settings (binary,
        // node, directories), the gateway the runtime uses and where it runs.
        format!("{:?}", runtime.execution_configuration()).hash(&mut hasher);
        format!("{:?}", runtime.settings).hash(&mut hasher);
        runtime.gateway_id.hash(&mut hasher);
        format!("{execution:?}").hash(&mut hasher);
        if let Some(model) = &key.catalog_model {
            model.hash(&mut hasher);
        }
        Self {
            runtime_id: runtime.id.clone(),
            space: key.space.clone(),
            agent: key.agent.as_ref().map(CohubAgent::id),
            fingerprint: hasher.finish(),
        }
    }
}

#[cfg(not(test))]
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(30);
#[cfg(test)]
const TEST_WINDOW: Duration = Duration::from_millis(400);

struct CatalogEntry {
    key: CatalogKey,
    identity: Identity,
    // None when restored from disk.
    settled_at: Option<Instant>,
    default_permission: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredEntry {
    identity: Identity,
    observed_at_ms: u64,
    models: Vec<RuntimeModel>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ReportedWindow {
    identity: Identity,
    model: String,
    window: u64,
    #[serde(default)]
    observed_at_ms: i64,
}

#[derive(Default)]
pub(in crate::local) struct ModelCatalogs {
    epoch: String,
    entries: std::collections::VecDeque<CatalogEntry>,
    observations: Observations<Identity, Vec<RuntimeModel>>,
    store: Option<std::path::PathBuf>,
    stored: Vec<StoredEntry>,
    windows_store: Option<std::path::PathBuf>,
    windows: Vec<ReportedWindow>,
    #[cfg(test)]
    clock: Option<(Instant, i64)>,
}

impl ModelCatalogs {
    pub(in crate::local) fn open(home: &std::path::Path) -> Result<Self, RuntimeError> {
        let store = home.join(STORE_FILE);
        let stored = std::fs::read(&store)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let windows_store = home.join("model-context-windows.json");
        let windows = std::fs::read(&windows_store)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| RuntimeError::invalid("无法生成模型目录标识"))?;
        Ok(Self {
            epoch: random.iter().map(|byte| format!("{byte:02x}")).collect(),
            store: Some(store),
            stored,
            windows_store: Some(windows_store),
            windows,
            ..Self::default()
        })
    }

    pub(super) fn reported_window(&self, identity: &Identity, model: &str) -> Option<u64> {
        self.windows
            .iter()
            .find(|entry| &entry.identity == identity && entry.model == model)
            .map(|entry| entry.window)
    }

    pub(super) fn remember_windows(&mut self, samples: BTreeMap<(Identity, String), (u64, i64)>) {
        let mut changed = false;
        for ((identity, model), (window, observed_at_ms)) in samples {
            if self.windows.iter().any(|entry| {
                entry.identity == identity
                    && entry.model == model
                    && (entry.observed_at_ms > observed_at_ms
                        || (entry.observed_at_ms == observed_at_ms && entry.window == window))
            }) {
                continue;
            }
            self.windows
                .retain(|entry| entry.identity != identity || entry.model != model);
            self.windows.push(ReportedWindow {
                identity,
                model,
                window,
                observed_at_ms,
            });
            changed = true;
        }
        if changed && let Some(path) = &self.windows_store {
            let result = serde_json::to_vec(&self.windows)
                .map_err(std::io::Error::other)
                .and_then(|bytes| {
                    let temporary = path.with_extension("json.tmp");
                    std::fs::write(&temporary, bytes)?;
                    std::fs::rename(&temporary, path)
                });
            if let Err(error) = result {
                tracing::warn!(%error, "model context window cache was not saved");
            }
        }
    }

    #[cfg(test)]
    pub(in crate::local) fn invalidate(&mut self) {
        self.invalidate_matching(|_| true);
    }

    pub(in crate::local) fn invalidate_runtime(&mut self, id: &str) {
        self.invalidate_matching(|identity| identity.runtime_id == id);
    }

    pub(super) fn invalidate_matching(&mut self, matches: impl Fn(&Identity) -> bool) {
        self.entries.retain(|entry| !matches(&entry.identity));
        self.observations.invalidate(&matches);
        self.stored.retain(|entry| !matches(&entry.identity));
        self.save();
    }

    fn now(&self) -> (Instant, i64) {
        #[cfg(test)]
        if let Some(clock) = self.clock {
            return clock;
        }
        (
            Instant::now(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis() as i64),
        )
    }

    #[cfg(test)]
    pub(in crate::local) fn set_clock(&mut self, clock: (Instant, i64)) {
        self.clock = Some(clock);
    }

    fn save(&self) {
        let Some(path) = &self.store else { return };
        let result = serde_json::to_vec(&self.stored)
            .map_err(std::io::Error::other)
            .and_then(|bytes| {
                let temporary = path.with_extension("json.tmp");
                std::fs::write(&temporary, bytes)?;
                std::fs::rename(&temporary, path)
            });
        if let Err(error) = result {
            tracing::warn!(%error, "model catalog cache was not saved");
        }
    }

    fn ensure(&mut self, key: &CatalogKey, identity: &Identity) {
        // A change of effective source retires its observations, including pending reads.
        if self.entries.iter().any(|entry| {
            entry.identity == *identity
                && matches!((&entry.key.source, &key.source), (Some(old), Some(new)) if old != new)
        }) {
            self.invalidate_matching(|id| id == identity);
        }
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.identity == *identity)
        {
            let mut entry = self.entries.remove(index).expect("catalog index");
            if key.source.is_some() {
                entry.key.source = key.source.clone();
            }
            self.entries.push_back(entry);
            return;
        }
        if self.entries.len() >= MAX_MODEL_CATALOGS
            && let Some(index) = self.entries.iter().position(|entry| {
                self.observations
                    .get(&entry.identity)
                    .is_some_and(|obs| obs.in_flight.is_none())
            })
        {
            let removed = self.entries.remove(index).expect("catalog index");
            self.observations.invalidate(|id| *id == removed.identity);
        }
        self.observations.ensure(identity.clone());
        if let Some(stored) = self
            .stored
            .iter()
            .find(|stored| stored.identity == *identity)
        {
            let attempt = self.observations.begin(identity.clone());
            self.observations.settle(
                identity,
                attempt,
                stored.observed_at_ms as i64,
                Ok(stored.models.clone()),
            );
        }
        self.entries.push_back(CatalogEntry {
            key: key.clone(),
            identity: identity.clone(),
            settled_at: None,
            default_permission: None,
        });
    }

    pub(super) fn snapshot(
        &mut self,
        key: &CatalogKey,
        identity: &Identity,
    ) -> (RuntimeModelCatalog, bool) {
        self.ensure(key, identity);
        let entry = self.entries.back().expect("catalog entry");
        let observation = self
            .observations
            .get(identity)
            .expect("catalog observation");
        let (now, _) = self.now();
        let elapsed = entry.settled_at.map(|at| now.saturating_duration_since(at));
        let fresh = key.source.is_some()
            && observation.failure.is_none()
            && elapsed.is_some_and(|elapsed| elapsed < MODEL_CATALOG_TTL);
        #[cfg(not(test))]
        let retry_after = RETRY_AFTER_FAILURE;
        #[cfg(test)]
        let retry_after = TEST_WINDOW;
        let cooling = elapsed.is_some_and(|elapsed| {
            if observation.failure.is_some() {
                elapsed < retry_after
            } else {
                elapsed < MODEL_CATALOG_TTL
            }
        });
        (
            RuntimeModelCatalog {
                scope: Some(velune_application_api::RuntimeModelScope {
                    runtime_id: identity
                        .agent
                        .clone()
                        .unwrap_or_else(|| identity.runtime_id.clone()),
                    space: key.space.clone(),
                    catalog_model: key.catalog_model.clone(),
                }),
                observation_epoch: self.epoch.clone(),
                generation: observation.generation,
                version: observation.version,
                attempt: observation.in_flight,
                last_good: observation
                    .last_good
                    .as_ref()
                    .map(|known| RuntimeModelKnown {
                        models: known.value.clone(),
                        observed_at_ms: known.at_ms,
                        fresh,
                    }),
                failure: observation
                    .failure
                    .as_ref()
                    .map(|failure| RuntimeModelReadFailure {
                        cause: failure.value.clone(),
                        at_ms: failure.at_ms,
                    }),
            },
            cooling,
        )
    }

    pub(in crate::local) fn default_permission(
        &self,
        runtime: &RuntimeInstance,
        execution: &runtime_execution::ResolvedExecution,
    ) -> Option<String> {
        let now = self.now().0;
        self.entries
            .iter()
            .find(|entry| {
                entry.identity.runtime_id == runtime.id
                    && entry
                        .settled_at
                        .is_some_and(|at| now.saturating_duration_since(at) < MODEL_CATALOG_TTL)
                    && entry.identity == Identity::new(runtime, execution, &entry.key)
                    && self
                        .observations
                        .get(&entry.identity)
                        .is_some_and(|obs| obs.failure.is_none() && obs.in_flight.is_none())
            })?
            .default_permission
            .clone()
    }

    pub(super) fn begin(&mut self, key: &CatalogKey, identity: &Identity) -> u64 {
        self.ensure(key, identity);
        self.observations.begin(identity.clone())
    }

    pub(super) fn is_current(&self, identity: &Identity, attempt: u64) -> bool {
        self.observations
            .get(identity)
            .is_some_and(|observation| observation.in_flight == Some(attempt))
    }

    pub(super) fn settle(
        &mut self,
        identity: &Identity,
        attempt: u64,
        result: Result<Vec<RuntimeModel>, Failure>,
        permission: Option<String>,
    ) -> bool {
        let (now, at_ms) = self.now();
        let succeeded = result.is_ok();
        let Some(observation) = self.observations.settle(identity, attempt, at_ms, result) else {
            return false;
        };
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.identity == *identity)
            .expect("observed catalog");
        entry.settled_at = Some(now);
        if succeeded {
            entry.default_permission = permission;
            self.stored.retain(|stored| stored.identity != *identity);
            if self.stored.len() >= MAX_MODEL_CATALOGS {
                self.stored.remove(0);
            }
            self.stored.push(StoredEntry {
                identity: identity.clone(),
                observed_at_ms: at_ms as u64,
                models: observation
                    .last_good
                    .as_ref()
                    .expect("successful observation")
                    .value
                    .clone(),
            });
            self.save();
        }
        true
    }

    #[cfg(test)]
    pub(super) fn insert(
        &mut self,
        key: CatalogKey,
        identity: Identity,
        models: Vec<RuntimeModel>,
        permission: Option<String>,
    ) {
        let attempt = self.begin(&key, &identity);
        self.settle(&identity, attempt, Ok(models), permission);
    }
}

#[cfg(test)]
mod context_window_tests {
    use super::*;

    #[test]
    fn reported_windows_survive_restart_and_older_reads_do_not_replace_them() {
        let root = velune_test_support::TempRoot::new("context-window-cache");
        let identity = Identity {
            runtime_id: "claude".into(),
            space: None,
            agent: None,
            fingerprint: 1,
        };
        let model = "claude-sonnet-4-5".to_owned();
        let key = (identity.clone(), model.clone());
        let mut catalogs = ModelCatalogs::open(root.path()).unwrap();
        catalogs.remember_windows(BTreeMap::from([(key.clone(), (200_000, 10))]));
        catalogs.remember_windows(BTreeMap::from([(key.clone(), (400_000, 20))]));
        drop(catalogs);
        let mut catalogs = ModelCatalogs::open(root.path()).unwrap();
        catalogs.remember_windows(BTreeMap::from([(key, (200_000, 10))]));
        assert_eq!(catalogs.reported_window(&identity, &model), Some(400_000));
        assert_eq!(
            catalogs.reported_window(&identity, "claude-sonnet-4-5[1m]"),
            None
        );
        let changed = Identity {
            fingerprint: 2,
            ..identity
        };
        assert_eq!(catalogs.reported_window(&changed, &model), None);
    }
}
