use super::*;
use velune_agent_runtime::{
    activity::{SessionFacts, claude_running_ids},
    execution::{ExecutionTarget, RuntimeEnvironmentSettings, RuntimeHealthCheck},
    probe::ProbeBudget,
};

const ACTIVITY_PROBE: &str = include_str!("cage_claude_activity.py");
const ACTIVITY_TIMEOUT: Duration = Duration::from_secs(4);
// Renew even without events to discover accounts created outside the watched
// directories, and to bound the lifetime of a disconnected guest helper.
const WATCH_LEASE: Duration = Duration::from_secs(45);
const ACTIVITY_OUTPUT_LIMIT: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
struct CageSource {
    target: ExecutionTarget,
    claude_dir: Option<PathBuf>,
}

enum GuestActivity {
    Stopped,
    Ready(Vec<SessionFacts>),
}

impl CageSource {
    fn running(
        &self,
        previous: Option<Vec<SessionFacts>>,
        cancel: ProbeCancellation,
    ) -> Option<GuestActivity> {
        let budget = ProbeBudget::with_cancellation(ACTIVITY_TIMEOUT, cancel.clone());
        if matches!(self.target, ExecutionTarget::ClaudeCageLocal(_)) {
            let report = self.target.probe_environment(None, &budget);
            let status = report.cage_status?;
            if !status.vm_running {
                return Some(GuestActivity::Stopped);
            }
            if self.claude_dir.is_none() {
                return matches!(report.connection, RuntimeHealthCheck::Available)
                    .then(|| GuestActivity::Ready(Vec::new()));
            }
        }
        let mut command = velune_process::command("python3");
        command
            .current_dir("/")
            .args(["-c", ACTIVITY_PROBE])
            .arg(self.claude_dir.as_ref()?);
        let budget = if let Some(previous) = previous {
            command
                .arg(serde_json::to_string(&previous).ok()?)
                .arg(WATCH_LEASE.as_secs().to_string());
            ProbeBudget::with_cancellation(WATCH_LEASE + ACTIVITY_TIMEOUT, cancel)
        } else {
            budget
        };
        let output = self
            .target
            .run_command_with_limit(
                command,
                None,
                None,
                &RuntimeEnvironmentSettings::default(),
                &budget,
                ACTIVITY_OUTPUT_LIMIT,
            )
            .ok()?;
        if output.exit_code != 0 || output.timed_out || output.truncated {
            return None;
        }
        serde_json::from_str(&output.stdout)
            .ok()
            .map(GuestActivity::Ready)
    }
}

struct Read {
    job: owner_events::Background<Option<GuestActivity>>,
    cancel: ProbeCancellation,
    started: Instant,
    watching: bool,
}

impl Drop for Read {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

// A guest can become reachable without changing the set of running turns.
// Keep the edge until the list owner has consumed it, including when another
// reader collects the activity result first.
#[derive(PartialEq)]
enum Connection {
    Unavailable,
    Recovered,
    Ready,
}

struct Account {
    connection: Connection,
    source: CageSource,
    pending: Option<Read>,
    next: Instant,
    scanned: Option<Instant>,
    /// The guest's last raw report; the next read returns when it changes.
    facts: Vec<SessionFacts>,
    found: Vec<crate::ConversationActivityFact>,
}

impl Account {
    fn start(&mut self, now: Instant, observed: bool, waker: Option<std::task::Waker>) {
        if self.pending.is_some() || self.next > now {
            return;
        }
        let previous = (observed
            && self.source.claude_dir.is_some()
            && self.connection != Connection::Unavailable)
            .then(|| self.facts.clone());
        let watching = previous.is_some();
        let source = self.source.clone();
        let cancel = ProbeCancellation::default();
        let token = cancel.clone();
        self.next = now + LIVENESS_INTERVAL;
        if let Ok(job) = owner_events::Background::spawn("velune-cage-activity", waker, move || {
            source.running(previous, token)
        }) {
            self.pending = Some(Read {
                job,
                cancel,
                started: now,
                watching,
            });
        }
    }

    fn collect(&mut self, id: &str, observed: bool) -> bool {
        let Some(result) = self.pending.as_ref().and_then(|read| read.job.take()) else {
            return false;
        };
        let read = self.pending.take().expect("completed read");
        let now = Instant::now();
        self.next = now + LIVENESS_INTERVAL;
        let Ok(Some(activity)) = result else {
            // Transport loss is not evidence of idle. Retain only this
            // account's last observation and retry with a bounded delay.
            self.connection = Connection::Unavailable;
            return false;
        };
        let running = match activity {
            GuestActivity::Stopped => {
                self.connection = Connection::Unavailable;
                self.facts.clear();
                Vec::new()
            }
            GuestActivity::Ready(facts) => {
                if self.connection == Connection::Unavailable {
                    self.connection = Connection::Recovered;
                }
                let running = claude_running_ids(&facts);
                self.facts = facts;
                running
            }
        };
        let found: Vec<_> = running
            .into_iter()
            .map(|native| external_turns::external_turn(id, &native))
            .collect();
        let changed = self.found != found;
        if observed
            && self.source.claude_dir.is_some()
            && self.connection != Connection::Unavailable
            && (!read.watching || changed || now.duration_since(read.started) >= LIVENESS_INTERVAL)
        {
            // Rearm immediately on change. Unsupported guests and stopped VMs
            // return unchanged immediately and use the slower retry instead.
            self.next = now;
        }
        self.scanned = Some(if read.watching { now } else { read.started });
        self.found = found;
        changed
    }
}

#[derive(Default)]
pub(super) struct CageActivity {
    observed: bool,
    accounts: BTreeMap<String, Account>,
}

impl CageActivity {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.accounts
            .values()
            .filter(|account| account.pending.is_none())
            .map(|account| account.next)
            .min()
    }

    pub(super) fn entries(
        &self,
    ) -> impl Iterator<Item = (&crate::ConversationActivityFact, Option<Instant>)> {
        self.accounts
            .values()
            .flat_map(|account| account.found.iter().map(|item| (item, account.scanned)))
    }
}

impl CoreRuntime {
    fn cage_source(&self, runtime: &RuntimeInstance) -> Option<CageSource> {
        if !self.runtime_execution_enabled(runtime) {
            return None;
        }
        if runtime.type_id != RuntimeKind::ClaudeCode {
            let binary = self.local_cage_key(&runtime.id)?;
            return self
                .history_failures
                .borrow()
                .iter()
                .any(|failure| {
                    failure.runtime_id == runtime.id && browsing::cage_outage(&failure.failure.code)
                })
                .then_some(CageSource {
                    target: ExecutionTarget::ClaudeCageLocal(
                        velune_agent_runtime::execution::LocalCageTarget { binary },
                    ),
                    claude_dir: None,
                });
        }
        let context = self.history_source_context(runtime).ok()?;
        matches!(
            context.target,
            ExecutionTarget::ClaudeCageLocal(_) | ExecutionTarget::ClaudeCage(_)
        )
        .then_some(CageSource {
            target: context.target,
            claude_dir: Some(context.agent_dir),
        })
    }

    pub(crate) fn observe_cage_activity(&mut self, observed: bool) {
        let cage = &mut self.elsewhere.cage;
        if observed == cage.observed {
            return;
        }
        cage.observed = observed;
        let now = Instant::now();
        for account in cage.accounts.values_mut() {
            if !observed && account.pending.as_ref().is_some_and(|read| read.watching) {
                account.pending = None;
            }
            account.next = now;
        }
        if observed {
            self.poll_cage_turns(now);
        }
    }

    pub(super) fn poll_cage_turns(&mut self, now: Instant) {
        let sources: BTreeMap<_, _> = self
            .runtime_instances
            .iter()
            .filter_map(|runtime| {
                let source = self.cage_source(runtime)?;
                let blocked = self.cage_history_blocked(&runtime.id);
                Some((runtime.id.clone(), (source, blocked)))
            })
            .collect();
        let waker = self.owner_waker(OwnerEvent::Changes);
        let cage = &mut self.elsewhere.cage;
        cage.accounts.retain(|id, account| {
            sources
                .get(id)
                .is_some_and(|(source, _)| source == &account.source)
        });
        for (id, (source, blocked)) in sources {
            let account = cage.accounts.entry(id).or_insert_with(|| Account {
                connection: Connection::Unavailable,
                source,
                pending: None,
                next: now,
                scanned: None,
                facts: Vec::new(),
                found: Vec::new(),
            });
            if blocked && account.connection == Connection::Ready {
                // A history read can see a disconnect between activity
                // samples. Confirm recovery instead of waiting for a turn.
                account.connection = Connection::Unavailable;
                account.pending = None;
            }
            account.start(now, cage.observed, waker.clone());
        }
    }

    pub(crate) fn take_recovered_history_sources(&mut self) -> BTreeSet<String> {
        use velune_application_api::{FailureClass, HistoryReadStage};
        let mut sources = BTreeSet::new();
        let mut recovered_cages = BTreeSet::new();
        let mut failures = self.history_failures.borrow_mut();
        for (id, account) in &mut self.elsewhere.cage.accounts {
            if account.connection != Connection::Recovered {
                continue;
            }
            account.connection = Connection::Ready;
            if let ExecutionTarget::ClaudeCageLocal(cage) = &account.source.target {
                recovered_cages.insert(cage.binary.clone());
            }
            if failures.iter().any(|error| {
                error.runtime_id == *id
                    && matches!(
                        error.stage,
                        HistoryReadStage::Index | HistoryReadStage::Summary
                    )
                    && matches!(
                        error.failure.failure_class,
                        FailureClass::Unavailable | FailureClass::Io
                    )
            }) {
                sources.insert(id.clone());
            }
        }
        if !recovered_cages.is_empty()
            && failures
                .iter()
                .any(|failure| browsing::cage_outage(&failure.failure.code))
        {
            let recovered = |id: &str| {
                self.local_cage_key(id)
                    .is_some_and(|key| recovered_cages.contains(&key))
            };
            failures.retain(|failure| {
                !browsing::cage_outage(&failure.failure.code) || !recovered(&failure.runtime_id)
            });
            sources.extend(
                self.runtime_instances
                    .iter()
                    .filter(|runtime| {
                        self.runtime_execution_enabled(runtime) && recovered(&runtime.id)
                    })
                    .map(|runtime| runtime.id.clone()),
            );
        }
        sources
    }

    #[cfg(test)]
    pub(in crate::local) fn cage_activity_scan_finished(&self) -> bool {
        let accounts = &self.elsewhere.cage.accounts;
        !accounts.is_empty() && accounts.values().all(|account| account.pending.is_none())
    }

    pub(super) fn collect_cage_turns(&mut self) -> bool {
        let mut changed = false;
        let mut accounts = std::mem::take(&mut self.elsewhere.cage.accounts);
        accounts.retain(|id, account| {
            let current = self
                .resolve_runtime_address(id)
                .configured_instance()
                .ok()
                .and_then(|runtime| self.cage_source(runtime));
            if current.as_ref() != Some(&account.source) {
                changed |= !account.found.is_empty();
                return false;
            }
            changed |= account.collect(id, self.elsewhere.cage.observed);
            true
        });
        self.elsewhere.cage.accounts = accounts;
        changed
    }
}
