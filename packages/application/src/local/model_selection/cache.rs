use super::*;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
    pub(super) source: runtime_source::RuntimeSourceKey,
    pub(super) space: Option<String>,
    pub(super) agent: Option<CohubAgent>,
    pub(super) catalog_model: Option<String>,
}

/// What survives a restart: the address of a catalog and a fingerprint of everything
/// its answer depends on (runtime configuration and execution target). A changed
/// fingerprint means the stored list belongs to a different source.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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

impl Observed {
    pub(super) fn observation(&self) -> super::Observation {
        super::Observation {
            at_ms: Some(self.at_ms),
            refreshing: false,
            failed: self.failed.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Observed {
    pub(super) models: Vec<RuntimeModel>,
    /// Unix milliseconds of the read that produced the list.
    pub(super) at_ms: u64,
    /// The latest refresh that did not succeed; the list above is still the last good one.
    pub(super) failed: Option<velune_application_api::RuntimeModelRefreshFailure>,
}

/// A refresh failed with nobody waiting for it.
struct FailedRefresh {
    identity: Identity,
    failure: velune_application_api::Failure,
    at_ms: u64,
    at: Instant,
}

/// After a failed refresh the host does not try again for this long, so clients that
/// re-read on the announcement are not sent round in circles.
#[cfg(not(test))]
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(30);
#[cfg(test)]
const RETRY_AFTER_FAILURE: Duration = Duration::from_millis(400);

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// What the host already knows about one catalog.
#[derive(Debug)]
pub(super) enum CatalogLookup {
    /// Observed within the freshness window; no probe needed.
    Fresh(Observed),
    /// Older than the window, or kept from before a restart: show it now, refresh behind it.
    Stale(Observed),
    /// Never read successfully, and the latest attempt failed moments ago.
    Failed(velune_application_api::Failure),
    Unknown,
}

struct CatalogEntry {
    key: CatalogKey,
    identity: Identity,
    /// `None` for a list that came from disk: it has not been read in this run.
    loaded_at: Option<Instant>,
    observed: Observed,
    // Only a fresh session probe observes the default. A live session's
    // current mode reflects edits for that session and must not replace it.
    default_permission: Option<String>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredEntry {
    identity: Identity,
    observed_at_ms: u64,
    models: Vec<RuntimeModel>,
}

#[derive(Default)]
pub(in crate::local) struct ModelCatalogs {
    pub(super) generation: u64,
    entries: std::collections::VecDeque<CatalogEntry>,
    /// Reads in progress, so one probe serves every client asking for the same catalog.
    flights: Vec<(CatalogKey, u64)>,
    next_flight: u64,
    store: Option<std::path::PathBuf>,
    stored: Vec<StoredEntry>,
    failures: Vec<FailedRefresh>,
}

impl ModelCatalogs {
    /// Opens the host's remembered catalogs. A missing or unreadable file is an empty cache.
    pub(in crate::local) fn open(home: &std::path::Path) -> Self {
        let store = home.join(STORE_FILE);
        let stored = std::fs::read(&store)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self {
            store: Some(store),
            stored,
            ..Self::default()
        }
    }

    /// A login, gateway or environment change makes every remembered list suspect.
    pub(in crate::local) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entries.clear();
        self.flights.clear();
        self.stored.clear();
        self.failures.clear();
        self.save();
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

    fn recent_failure(
        &self,
        identity: &Identity,
        now: Instant,
    ) -> Option<(velune_application_api::RuntimeModelRefreshFailure, bool)> {
        self.failures
            .iter()
            .find(|failed| failed.identity == *identity)
            .map(|failed| {
                (
                    velune_application_api::RuntimeModelRefreshFailure {
                        message: failed.failure.to_string(),
                        at_ms: failed.at_ms,
                    },
                    now.saturating_duration_since(failed.at) < RETRY_AFTER_FAILURE,
                )
            })
    }

    pub(super) fn lookup(
        &mut self,
        key: &CatalogKey,
        identity: &Identity,
        now: Instant,
    ) -> CatalogLookup {
        let failure = self.recent_failure(identity, now);
        let cooling = failure.as_ref().is_some_and(|(_, cooling)| *cooling);
        let failed = failure.map(|(failure, _)| failure);
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.key == *key && entry.identity == *identity)
        {
            let entry = self.entries.remove(index).expect("catalog cache index");
            let mut observed = entry.observed.clone();
            observed.failed = failed;
            let fresh = cooling
                || entry
                    .loaded_at
                    .is_some_and(|at| now.saturating_duration_since(at) < MODEL_CATALOG_TTL);
            self.entries.push_back(entry);
            return if fresh {
                CatalogLookup::Fresh(observed)
            } else {
                CatalogLookup::Stale(observed)
            };
        }
        let Some(stored) = self
            .stored
            .iter()
            .find(|stored| stored.identity == *identity)
        else {
            return match self
                .failures
                .iter()
                .find(|failed| failed.identity == *identity)
                .filter(|_| cooling)
            {
                Some(failed) => CatalogLookup::Failed(failed.failure.clone()),
                None => CatalogLookup::Unknown,
            };
        };
        let observed = Observed {
            models: stored.models.clone(),
            at_ms: stored.observed_at_ms,
            failed,
        };
        self.push(CatalogEntry {
            key: key.clone(),
            identity: identity.clone(),
            loaded_at: None,
            default_permission: None,
            observed: observed.clone(),
        });
        if cooling {
            CatalogLookup::Fresh(observed)
        } else {
            CatalogLookup::Stale(observed)
        }
    }

    pub(in crate::local) fn default_permission(
        &self,
        runtime: &RuntimeInstance,
        execution: &runtime_execution::ResolvedExecution,
    ) -> Option<String> {
        self.entries
            .iter()
            .find(|entry| {
                entry.identity.runtime_id == runtime.id
                    && entry
                        .loaded_at
                        .is_some_and(|at| at.elapsed() < MODEL_CATALOG_TTL)
                    && entry.identity == Identity::new(runtime, execution, &entry.key)
            })?
            .default_permission
            .clone()
    }

    pub(super) fn flight(&self, key: &CatalogKey) -> Option<u64> {
        self.flights
            .iter()
            .find_map(|(flight, id)| (flight == key).then_some(*id))
    }

    pub(super) fn begin_flight(&mut self, key: CatalogKey) -> u64 {
        self.next_flight = self.next_flight.wrapping_add(1);
        self.flights.push((key, self.next_flight));
        self.next_flight
    }

    pub(in crate::local) fn end_flight(&mut self, id: u64) {
        self.flights.retain(|(_, flight)| *flight != id);
    }

    fn push(&mut self, entry: CatalogEntry) {
        self.entries.retain(|known| known.key != entry.key);
        if self.entries.len() >= MAX_MODEL_CATALOGS {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// Remembers a read, and with it that the latest refresh did not fail. Returns the
    /// time the read is remembered by.
    pub(super) fn insert(
        &mut self,
        key: CatalogKey,
        identity: Identity,
        models: Vec<RuntimeModel>,
        default_permission: Option<String>,
    ) -> u64 {
        let at_ms = now_ms();
        self.failures.retain(|failed| failed.identity != identity);
        self.stored.retain(|stored| stored.identity != identity);
        if self.stored.len() >= MAX_MODEL_CATALOGS {
            self.stored.remove(0);
        }
        self.stored.push(StoredEntry {
            identity: identity.clone(),
            observed_at_ms: at_ms,
            models: models.clone(),
        });
        self.save();
        self.push(CatalogEntry {
            key,
            identity,
            default_permission,
            loaded_at: Some(Instant::now()),
            observed: Observed {
                models,
                at_ms,
                failed: None,
            },
        });
        at_ms
    }

    /// A refresh failed with nobody waiting for it. The last good list stays; the failure
    /// travels with it so clients can say the list may be out of date.
    pub(super) fn record_failure(
        &mut self,
        identity: &Identity,
        failure: velune_application_api::Failure,
    ) {
        self.failures.retain(|failed| failed.identity != *identity);
        self.failures.push(FailedRefresh {
            identity: identity.clone(),
            failure,
            at_ms: now_ms(),
            at: Instant::now(),
        });
    }
}
