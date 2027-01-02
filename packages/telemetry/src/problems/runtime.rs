//! Process-local state shared by all telemetry owners of the same home.
use super::*;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct HealthyWatermark {
    pub through: u64,
    pub observation_id: Option<String>,
    pub time: i64,
}

#[derive(Default)]
pub(super) struct ScopeRuntime {
    pub reservation: Option<AttemptReservation>,
    pub healthy: BTreeMap<String, HealthyWatermark>,
    pub list_attempts: BTreeMap<String, u64>,
}

pub(super) struct AttemptReservation {
    pub last: u64,
    pub end: u64,
}

#[derive(Default)]
pub(crate) struct ProblemRuntime {
    pub(super) scopes: BTreeMap<String, ScopeRuntime>,
}

type SharedRuntime = Arc<Mutex<ProblemRuntime>>;
type RuntimeRegistry = BTreeMap<PathBuf, SharedRuntime>;
static RUNTIMES: OnceLock<Mutex<RuntimeRegistry>> = OnceLock::new();

impl ClientTelemetry {
    pub(super) fn problem_runtime(&self, directory: &Path) -> Result<&SharedRuntime> {
        if let Some(runtime) = self.problem_runtime.get() {
            return Ok(runtime);
        }
        let directory = directory.canonicalize()?;
        let mut registry = RUNTIMES
            .get_or_init(Mutex::default)
            .lock()
            .map_err(|_| Error::Unavailable)?;
        // Keep watermarks for the process lifetime, including when a client
        // replaces its last telemetry owner with another one.
        let runtime = registry.entry(directory).or_default().clone();
        Ok(self.problem_runtime.get_or_init(|| runtime))
    }
}
