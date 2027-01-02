use super::runtime::{AttemptReservation, HealthyWatermark, ScopeRuntime};
use super::{reducer::Ledger, *};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    path::{Path, PathBuf},
};

pub(super) const MAX_EVENT_BYTES: usize = 32 * 1024;
pub(super) const HISTORY_BYTES: usize = 8 * 1024 * 1024;
const TAIL_BYTES: usize = 256 * 1024;
const TAIL_EVENTS: usize = 128;
const ATTEMPT_BLOCK: u64 = 1024;

#[derive(Default, Serialize, Deserialize)]
struct Journal {
    scopes: BTreeMap<String, ScopeJournal>,
}

#[derive(Default, Serialize, Deserialize)]
struct ScopeJournal {
    revision: u64,
    cursor: Option<legacy::Cursor>,
    checkpoint: Ledger,
    tail: Vec<Entry>,
}

/// Assign the potential record ID before committing an observation. Replaying
/// the same ordered tail after a restart must produce the exact same IDs.
#[derive(Clone, Serialize, Deserialize)]
enum Entry {
    Core {
        event: ProblemEvent,
        new_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prior_success: Option<HealthyWatermark>,
    },
    Legacy {
        problem: DiagnosticProblem,
        raw_activity: Option<String>,
        #[serde(default)]
        raw_shard: Option<String>,
    },
    Configuration {
        observation: configuration::ListObservation,
        record_ids: Vec<String>,
    },
    LegacyFinish {
        ids: Vec<String>,
        dismiss: bool,
        time: i64,
    },
}

impl Entry {
    fn reduce(self, state: &mut Ledger) -> Result<()> {
        match self {
            Self::Core {
                event,
                new_id,
                prior_success,
            } => {
                if let Some(success) = prior_success {
                    let activity = match &event {
                        ProblemEvent::Failed { activity, .. }
                        | ProblemEvent::Observed {
                            activity,
                            failure: Some(_),
                            ..
                        } => activity,
                        _ => return Err(Error::StorageFormat),
                    };
                    state.restore_success_before_failure(&activity.id, success);
                }
                state.apply(event, new_id)
            }
            Self::Legacy {
                problem,
                raw_activity,
                raw_shard,
            } => state.record_legacy(problem, raw_activity, raw_shard),
            Self::Configuration {
                observation,
                record_ids,
            } => configuration::reduce(state, observation, record_ids),
            Self::LegacyFinish { ids, dismiss, time } => {
                state.finish_legacy(ids, dismiss, time);
                Ok(())
            }
        }
    }
}

pub(super) struct Transaction<'a> {
    journal: &'a mut ScopeJournal,
    runtime: &'a ScopeRuntime,
    pending: PendingProgress,
    state: Ledger,
    changed: bool,
}

#[derive(Default)]
struct PendingProgress {
    healthy: BTreeMap<String, Option<HealthyWatermark>>,
    lists: BTreeMap<String, u64>,
}

impl PendingProgress {
    fn install(self, runtime: &mut ScopeRuntime) {
        for (id, success) in self.healthy {
            if let Some(success) = success {
                runtime.healthy.insert(id, success);
            } else {
                runtime.healthy.remove(&id);
            }
        }
        runtime.list_attempts.extend(self.lists);
    }
}

impl ScopeJournal {
    fn reduce(&self) -> Result<Ledger> {
        let mut state = self.checkpoint.clone();
        for entry in &self.tail {
            entry.clone().reduce(&mut state)?;
        }
        Ok(state)
    }
}

impl<'a> Transaction<'a> {
    fn begin(journal: &'a mut ScopeJournal, runtime: &'a ScopeRuntime) -> Result<Self> {
        let state = journal.reduce()?;
        Ok(Self {
            journal,
            runtime,
            pending: PendingProgress::default(),
            state,
            changed: false,
        })
    }

    pub(super) fn cursor(&self) -> Option<&legacy::Cursor> {
        self.journal.cursor.as_ref()
    }

    pub(super) fn set_cursor(&mut self, cursor: legacy::Cursor) {
        if self.journal.cursor.as_ref() != Some(&cursor) {
            self.journal.cursor = Some(cursor);
            self.changed = true;
        }
    }

    fn append(&mut self, entry: Entry) -> Result<()> {
        entry.clone().reduce(&mut self.state)?;
        self.journal.tail.push(entry);
        self.changed = true;
        Ok(())
    }

    pub(super) fn apply(&mut self, event: ProblemEvent) -> Result<()> {
        let (new_id, prior_success) = match &event {
            ProblemEvent::Recovered {
                activity_id,
                through_attempt,
                occurred_at_unix_ms,
            } if !self.state.has_open_activity(activity_id) => {
                self.remember_success(activity_id, *through_attempt, None, *occurred_at_unix_ms);
                return Ok(());
            }
            ProblemEvent::Observed {
                activity,
                attempt,
                observation_id,
                failure: None,
                occurred_at_unix_ms,
            } if !self.state.has_open_activity(&activity.id) => {
                self.remember_success(
                    &activity.id,
                    *attempt,
                    Some(observation_id),
                    *occurred_at_unix_ms,
                );
                return Ok(());
            }
            ProblemEvent::Failed { activity, .. }
            | ProblemEvent::Observed {
                activity,
                failure: Some(_),
                ..
            } => {
                // Only a real failure can turn a previously unseen successful
                // activity into durable progress. Include the prior success
                // when needed so replay also rejects late failures and raw aliases.
                let prior = self.healthy(&activity.id).cloned();
                self.pending.healthy.insert(activity.id.clone(), None);
                (legacy::format_id(&crate::config::random_id()?), prior)
            }
            _ => (String::new(), None),
        };
        self.append(Entry::Core {
            event,
            new_id,
            prior_success,
        })
    }

    fn healthy(&self, id: &str) -> Option<&HealthyWatermark> {
        match self.pending.healthy.get(id) {
            Some(success) => success.as_ref(),
            None => self.runtime.healthy.get(id),
        }
    }

    fn remember_success(&mut self, id: &str, through: u64, observation: Option<&str>, time: i64) {
        let previous = self.healthy(id);
        if through <= self.state.activity_through(id)
            || previous.is_some_and(|previous| through <= previous.through)
        {
            return;
        }
        let observation_id = observation
            .map(str::to_owned)
            .or_else(|| previous.and_then(|previous| previous.observation_id.clone()));
        self.pending.healthy.insert(
            id.into(),
            Some(HealthyWatermark {
                through,
                observation_id,
                time,
            }),
        );
    }

    pub(super) fn record_legacy(
        &mut self,
        problem: DiagnosticProblem,
        raw_activity: Option<String>,
        raw_shard: Option<String>,
    ) -> Result<()> {
        self.append(Entry::Legacy {
            problem,
            raw_activity,
            raw_shard,
        })
    }

    pub(super) fn configuration(
        &mut self,
        observation: configuration::ListObservation,
    ) -> Result<()> {
        let previous = self
            .state
            .list_attempts
            .get(&observation.peer_id)
            .copied()
            .into_iter()
            .chain(
                self.runtime
                    .list_attempts
                    .get(&observation.peer_id)
                    .copied(),
            )
            .chain(self.pending.lists.get(&observation.peer_id).copied())
            .max()
            .unwrap_or(0);
        if observation.attempt <= previous {
            return Ok(());
        }
        if observation.failures.is_empty()
            && !self
                .state
                .visible()
                .iter()
                .any(|record| observation.can_recover(&self.state, record))
        {
            self.pending
                .lists
                .insert(observation.peer_id, observation.attempt);
            return Ok(());
        }
        let mut record_ids = Vec::with_capacity(observation.failures.len());
        for _ in &observation.failures {
            record_ids.push(legacy::format_id(&crate::config::random_id()?));
        }
        self.append(Entry::Configuration {
            observation,
            record_ids,
        })
    }

    fn retire_raw(&mut self, retained: &BTreeSet<String>) {
        if self.state.retire_raw_correlations(retained) {
            self.journal.checkpoint = self.state.clone();
            self.journal.tail.clear();
            self.changed = true;
        }
    }

    pub(super) fn finish_legacy(
        &mut self,
        ids: Vec<String>,
        dismiss: bool,
        time: i64,
    ) -> Result<()> {
        self.append(Entry::LegacyFinish { ids, dismiss, time })
    }

    fn compact(&mut self) -> Result<()> {
        if !self.changed {
            return Ok(());
        }
        let rolled_history = self.state.compact()?;
        if rolled_history
            || self.journal.tail.len() >= TAIL_EVENTS
            || serde_json::to_vec(&self.journal.tail)?.len() >= TAIL_BYTES
        {
            self.journal.checkpoint = self.state.clone();
            self.journal.tail.clear();
            self.changed = true;
        }
        if self.changed {
            self.journal.revision = self
                .journal
                .revision
                .checked_add(1)
                .ok_or(Error::StorageFormat)?;
        }
        Ok(())
    }

    fn snapshot(&mut self) -> Result<ProblemSnapshot> {
        self.compact()?;
        Ok(ProblemSnapshot {
            revision: self.journal.revision,
            records: self.state.visible(),
        })
    }

    pub(super) fn diagnostics(&mut self) -> Result<Vec<DiagnosticProblem>> {
        self.compact()?;
        Ok(self.state.diagnostics())
    }
}

impl ClientTelemetry {
    pub(super) fn problem_transaction(
        &self,
        scope: &str,
        update: impl FnOnce(&mut Transaction<'_>) -> Result<()>,
    ) -> Result<ProblemSnapshot> {
        self.problem_transaction_with_raw(scope, true, update)
    }

    pub(super) fn problem_transaction_with_raw(
        &self,
        scope: &str,
        import_raw: bool,
        update: impl FnOnce(&mut Transaction<'_>) -> Result<()>,
    ) -> Result<ProblemSnapshot> {
        self.with_problem_state_inner(scope, import_raw, |transaction| {
            update(transaction)?;
            transaction.snapshot()
        })
    }

    pub(super) fn with_problem_state<T>(
        &self,
        scope: &str,
        update: impl FnOnce(&mut Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_problem_state_inner(scope, true, update)
    }

    fn with_problem_state_inner<T>(
        &self,
        scope: &str,
        import_raw: bool,
        update: impl FnOnce(&mut Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let directory = self.problem_storage(scope)?;
        let home = directory.parent().ok_or(Error::StorageFormat)?;
        let mut runtime = self
            .problem_runtime(&directory)?
            .lock()
            .map_err(|_| Error::Unavailable)?;
        let scope_runtime = runtime.scopes.entry(scope.into()).or_default();
        // Lock independently of the diagnostic writer. The journal is reopened
        // under the lock even across different ClientTelemetry owners.
        let _lock = crate::local_log::lock_directory(&directory)?;
        let path = directory.join("checkpoint.json");
        let mut journal = Journal::read(&path)?;
        let scope_journal = journal.scopes.entry(scope.into()).or_default();
        let mut transaction = Transaction::begin(scope_journal, scope_runtime)?;

        // Explicit problem reads and failure transactions import raw tracing.
        // Healthy callbacks do not advance the raw diagnostic cursor. The
        // committed prefix can be replayed without holding the writer lock.
        if import_raw {
            let files = committed_logs(&home.join("logs"))?;
            let retained = files
                .iter()
                .filter_map(|(path, _)| {
                    crate::local_log::logical_log_path(path)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                })
                .collect();
            super::legacy::replay(&mut transaction, files)?;
            transaction.retire_raw(&retained);
        }
        let result = update(&mut transaction)?;
        // Publish the tail, reduced checkpoint, scope revision and raw cursor
        // together. Old files or a partial write cannot resurrect an activity.
        let changed = transaction.changed;
        let pending = transaction.pending;
        if changed {
            journal.write(&path)?;
        }
        pending.install(scope_runtime);
        Ok(result)
    }
    fn problem_storage(&self, scope: &str) -> Result<PathBuf> {
        let writer = self.writer.as_ref().ok_or(Error::Unavailable)?;
        if writer.health().closed {
            return Err(Error::Closed);
        }
        if scope.trim().is_empty() || scope.len() > 4096 {
            return Err(Error::InvalidProblemEvent);
        }
        let home = self.directory.parent().ok_or(Error::StorageFormat)?;
        let directory = home.join("problem-journal");
        match std::fs::create_dir(&directory) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
        Ok(directory)
    }

    pub(super) fn allocate_problem_attempt(&self, scope: &str) -> Result<u64> {
        let directory = self.problem_storage(scope)?;
        let mut runtime = self
            .problem_runtime(&directory)?
            .lock()
            .map_err(|_| Error::Unavailable)?;
        let scope_runtime = runtime.scopes.entry(scope.into()).or_default();
        let _lock = crate::local_log::lock_directory(&directory)?;
        // Reserve a durably exclusive range. Recheck the small counter file
        // under its lock so an overlapping process that reserved a newer
        // range causes us to abandon the remainder of our older range.
        let path = directory.join("attempts.json");
        let mut counters: BTreeMap<String, u64> = read_private(&path)?;
        if let Some(reservation) = &mut scope_runtime.reservation
            && counters.get(scope) == Some(&reservation.end)
            && reservation.last < reservation.end
        {
            reservation.last += 1;
            return Ok(reservation.last);
        }
        let previous = match counters.get(scope) {
            Some(previous) => *previous,
            None => {
                let journal = Journal::read(&directory.join("checkpoint.json"))?;
                match journal.scopes.get(scope) {
                    Some(scope) => scope.reduce()?.max_attempt(),
                    None => 0,
                }
            }
        };
        let attempt = previous.checked_add(1).ok_or(Error::StorageFormat)?;
        let end = previous.saturating_add(ATTEMPT_BLOCK);
        counters.insert(scope.into(), end);
        write_private(&path, &counters, false)?;
        scope_runtime.reservation = Some(AttemptReservation { last: attempt, end });
        Ok(attempt)
    }
}

impl Journal {
    fn read(path: &Path) -> Result<Self> {
        read_private(path)
    }
    fn write(&self, path: &Path) -> Result<()> {
        write_private(path, self, true)
    }
}

fn read_private<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match crate::local_log::read_log(path) {
        Ok(file) => Ok(serde_json::from_reader(file)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

fn write_private(path: &Path, value: &impl Serialize, _checkpoint: bool) -> Result<()> {
    let directory = path.parent().ok_or(Error::StorageFormat)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    #[cfg(windows)]
    crate::windows_private::protect(temp.path(), false)?;
    serde_json::to_writer(temp.as_file_mut(), value)?;
    temp.as_file_mut().flush()?;
    temp.as_file().sync_all()?;
    #[cfg(test)]
    if _checkpoint && FAIL_COMMIT.with(|flag| flag.replace(false)) {
        return Err(std::io::Error::other("injected checkpoint write failure").into());
    }
    temp.persist(path).map_err(|e| e.error)?;
    #[cfg(unix)]
    std::fs::File::open(directory)?.sync_all()?;
    #[cfg(test)]
    WRITE_COUNTS.with(|counts| {
        let (checkpoints, attempts) = counts.get();
        counts.set(if _checkpoint {
            (checkpoints + 1, attempts)
        } else {
            (checkpoints, attempts + 1)
        });
    });
    Ok(())
}

#[cfg(test)]
thread_local! {
    static FAIL_COMMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static WRITE_COUNTS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(test)]
pub(super) fn fail_next_commit() {
    FAIL_COMMIT.with(|flag| flag.set(true));
}

#[cfg(test)]
pub(super) fn write_counts() -> (usize, usize) {
    WRITE_COUNTS.with(std::cell::Cell::get)
}

fn committed_logs(directory: &Path) -> Result<Vec<(PathBuf, std::io::Take<std::fs::File>)>> {
    let _committed = crate::local_log::lock_directory(directory)?;
    let mut shards = Vec::new();
    for path in crate::local_log::ordered_logs(directory)? {
        let file = crate::local_log::read_log(&path)?;
        let length = file.metadata()?.len();
        shards.push((path, file.take(length)));
    }
    Ok(shards)
}
