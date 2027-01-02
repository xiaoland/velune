use super::{InputAccess, Target};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Condvar, Mutex, mpsc},
    task::Waker,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use velune_agent_runtime::control::Observation;
use velune_agent_runtime::probe::ProbeBudget;

const WORKERS: usize = 4;
const QUEUE: usize = 32;
const CACHE: usize = 256;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const REFRESH: Duration = Duration::from_secs(2);
const DETAIL_REFRESH: Duration = Duration::from_secs(20);
const DETAIL_DEMAND_LEASE: Duration = Duration::from_secs(45);
const RETRY: Duration = Duration::from_secs(5);
const DEMAND_LEASE: Duration = Duration::from_secs(15);

type Probe = dyn Fn(&Target, &ProbeBudget) -> Observation + Send + Sync;

pub(in crate::local) struct ControlObservations {
    shared: Arc<Shared>,
    scheduler: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    entries: HashMap<Target, Entry>,
    next_id: u64,
    stopped: bool,
    owner_waker: Option<Waker>,
    history_changes: HashSet<Target>,
}

struct Entry {
    generation: u64,
    last_requested: Instant,
    checking_since: Instant,
    cached: Option<Cached>,
    refresh_at: Instant,
    suspended: bool,
    detailed: bool,
    history_stamp: Option<String>,
    flight: Option<Flight>,
}

struct Cached {
    observation: Observation,
    valid_until: Instant,
}

struct Flight {
    id: u64,
    generation: u64,
    budget: ProbeBudget,
    timeout_reported: bool,
}

struct Request {
    target: Target,
    id: u64,
    generation: u64,
    budget: ProbeBudget,
    dispatcher: tracing::Dispatch,
    span: tracing::Span,
}

impl ControlObservations {
    pub(in crate::local) fn new() -> std::io::Result<Self> {
        Self::start(Arc::new(Target::observe_with_budget))
    }

    fn start(probe: Arc<Probe>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let (sender, receiver) = mpsc::sync_channel::<Request>(QUEUE);
        let receiver = Arc::new(Mutex::new(receiver));
        for index in 0..WORKERS {
            let shared = shared.clone();
            let receiver = receiver.clone();
            let probe = probe.clone();
            thread::Builder::new()
                .name(format!("velune-control-{index}"))
                .spawn(move || loop {
                    let request = receiver.lock().expect("control queue").recv();
                    let Ok(request) = request else { break };
                    let state = shared.state.lock().expect("control observations");
                    shared.wake.notify_one();
                    drop(state);
                    tracing::dispatcher::with_default(&request.dispatcher, || {
                        let _span = request.span.enter();
                        let started = Instant::now();
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            if request.budget.finished() {
                                Observation::Unknown
                            } else {
                                probe(&request.target, &request.budget)
                            }
                        })).unwrap_or(Observation::Unknown);
                        let mut state = shared.state.lock().expect("control observations");
                        state.complete(&request, result.clone(), Instant::now());
                        tracing::debug!(target: "velune_application", event = "control_observation_finished",
                            runtime = ?request.target.kind(), elapsed_ms = started.elapsed().as_millis() as u64,
                            cancelled = request.budget.cancelled(), expired = request.budget.expired(), observation = ?std::mem::discriminant(&result));
                        drop(state);
                        shared.wake.notify_one();
                    });
                })?;
        }
        let scheduler_shared = shared.clone();
        let dispatcher = tracing::dispatcher::get_default(Clone::clone);
        let scheduler = thread::Builder::new()
            .name("velune-control-scheduler".into())
            .spawn(move || {
                tracing::dispatcher::with_default(&dispatcher, || {
                    let mut state = scheduler_shared.state.lock().expect("control observations");
                    while !state.stopped {
                        let now = Instant::now();
                        let saturated = state.schedule(&sender, now);
                        if state.stopped {
                            break;
                        }
                        state = match state.next_deadline(now, saturated) {
                            Some(at) => {
                                scheduler_shared
                                    .wake
                                    .wait_timeout(
                                        state,
                                        at.saturating_duration_since(Instant::now()),
                                    )
                                    .expect("control scheduler")
                                    .0
                            }
                            None => scheduler_shared
                                .wake
                                .wait(state)
                                .expect("control scheduler"),
                        };
                    }
                })
            })?;
        Ok(Self {
            shared,
            scheduler: Some(scheduler),
        })
    }

    #[cfg(test)]
    pub(in crate::local) fn fixture(target: Target, observation: Observation) -> Self {
        let now = Instant::now();
        let mut state = State::default();
        assert!(state.admit(&target, now));
        let entry = state.entries.get_mut(&target).unwrap();
        entry.install(observation, now);
        entry.cached.as_mut().unwrap().valid_until = now + Duration::from_secs(120);
        Self {
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                wake: Condvar::new(),
            }),
            scheduler: None,
        }
    }

    pub(super) fn submit_external_queue(
        &self,
        target: &Target,
        owner: &velune_agent_runtime::control::Owner,
        submission: &str,
        input: &velune_agent_runtime::TurnInput,
    ) -> velune_agent_runtime::native::Result<velune_agent_runtime::native::ExternalQueueReceipt>
    {
        // A fixture supplies already-attributed ownership. Exercise the actual
        // receiver protocol and durable submission claims without a real Codex process.
        #[cfg(test)]
        if self.scheduler.is_none() {
            let config = velune_agent_runtime::history::HistoryConfig {
                kind: velune_agent_runtime::version::RuntimeKind::Codex166,
                execution: target.execution.clone(),
                os_home: target.os_home.clone(),
                environment_settings: Default::default(),
                binary: owner.binary.clone(),
                node_binary: Default::default(),
                resources_directory: Default::default(),
                root: target.agent_dir.join("sessions"),
                home: target.agent_dir.clone(),
            };
            return velune_agent_runtime::native::submit_external_queue(
                &config,
                &target.native_id,
                submission,
                input,
            );
        }
        target.submit_external_queue(owner, submission, input)
    }

    pub(in crate::local) fn access(&self, target: Target) -> InputAccess {
        let now = Instant::now();
        let mut state = self.shared.state.lock().expect("control observations");
        if state.stopped || !state.admit(&target, now) {
            return InputAccess::ControlUnavailable;
        }
        let entry = state
            .entries
            .get_mut(&target)
            .expect("admitted control target");
        if entry.suspended {
            entry.suspended = false;
            entry.checking_since = now;
            entry.refresh_at = now;
        }
        entry.last_requested = now;
        let access = entry.access(now);
        drop(state);
        self.shared.wake.notify_one();
        access
    }

    pub(in crate::local) fn set_waker(&self, waker: Option<Waker>) {
        self.shared
            .state
            .lock()
            .expect("control observations")
            .owner_waker = waker;
    }

    pub(in crate::local) fn external_controller(
        &self,
        target: &Target,
    ) -> Option<crate::conversation::ExternalController> {
        let state = self.shared.state.lock().expect("control observations");
        let cached = state.entries.get(target)?.cached.as_ref()?;
        if Instant::now() >= cached.valid_until {
            return None;
        }
        match &cached.observation {
            Observation::ExternalControl {
                owner,
                queue,
                takeover,
                ..
            } => Some(crate::conversation::ExternalController {
                name: owner.name.clone(),
                uses_owner_settings: queue.is_some(),
                takeover: takeover.as_ref().clone(),
            }),
            Observation::HeldElsewhere => Some(crate::conversation::ExternalController {
                name: "外部进程".into(),
                uses_owner_settings: false,
                takeover: crate::conversation::TakeoverAvailability {
                    owner_token: String::new(),
                    method: None,
                    unavailable_reason: Some("暂时无法识别会话持有方，请稍后重试。".into()),
                    confirmation: None,
                },
            }),
            _ => None,
        }
    }

    pub(in crate::local) fn external_queue(
        &self,
        target: &Target,
    ) -> Option<(
        velune_agent_runtime::control::Owner,
        Vec<crate::conversation::QueuedMessage>,
    )> {
        let state = self.shared.state.lock().expect("control observations");
        let cached = state.entries.get(target)?.cached.as_ref()?;
        if Instant::now() >= cached.valid_until {
            return None;
        }
        match &cached.observation {
            Observation::ExternalControl {
                owner,
                queue: Some(queue),
                ..
            } => Some((owner.as_ref().clone(), queue.clone())),
            _ => None,
        }
    }

    pub(in crate::local) fn record_external_queue(
        &self,
        target: &Target,
        owner: velune_agent_runtime::control::Owner,
        message: Option<crate::conversation::QueuedMessage>,
    ) {
        let mut state = self.shared.state.lock().expect("control observations");
        let now = Instant::now();
        state.next_id += 1;
        let generation = state.next_id;
        if let Some(entry) = state.entries.get_mut(target) {
            entry.generation = generation;
            if let Some(flight) = &entry.flight {
                flight.budget.cancel();
            }
            if let Some(cached) = entry.cached.as_mut()
                && let Observation::ExternalControl {
                    owner: current,
                    queue: Some(queue),
                    ..
                } = &mut cached.observation
                && current.as_ref() == &owner
                && let Some(message) = message
                && !queue.iter().any(|item| item.id == message.id)
            {
                queue.push(message);
            }
            entry.refresh_at = now;
        }
        self.shared.wake.notify_one();
    }

    pub(in crate::local) fn take_history_changes(&self) -> HashSet<Target> {
        let mut state = self.shared.state.lock().expect("control observations");
        std::mem::take(&mut state.history_changes)
    }

    pub(in crate::local) fn source_changed(&self, target: &Target) {
        let mut state = self.shared.state.lock().expect("control observations");
        if let Some(entry) = state.entries.get_mut(target)
            && !entry.suspended
        {
            entry.refresh_at = Instant::now();
        }
        self.shared.wake.notify_one();
    }

    pub(in crate::local) fn suspend(&self, target: &Target) {
        let mut state = self.shared.state.lock().expect("control observations");
        state.suspend(target, Instant::now());
        drop(state);
        self.shared.wake.notify_one();
    }

    pub(in crate::local) fn renew_detail_leases(&self) {
        let mut state = self.shared.state.lock().expect("control observations");
        let now = Instant::now();
        for entry in state.entries.values_mut() {
            if entry.detailed && !entry.suspended {
                entry.last_requested = now;
            }
        }
        self.shared.wake.notify_one();
    }

    pub(in crate::local) fn retain_detail_targets(
        &self,
        targets: &std::collections::HashSet<Target>,
    ) {
        let mut state = self.shared.state.lock().expect("control observations");
        let hidden: Vec<_> = state
            .entries
            .iter()
            .filter(|(target, entry)| entry.detailed && !targets.contains(*target))
            .map(|(target, _)| target.clone())
            .collect();
        for target in hidden {
            state.suspend(&target, Instant::now());
        }
        self.shared.wake.notify_one();
    }

    pub(in crate::local) fn invalidate(&self, target: &Target) {
        let mut state = self.shared.state.lock().expect("control observations");
        state.invalidate(target, Instant::now());
        drop(state);
        self.shared.wake.notify_one();
    }

    pub(in crate::local) fn held_elsewhere(&self, target: Target) {
        let now = Instant::now();
        let mut state = self.shared.state.lock().expect("control observations");
        if state.admit(&target, now) {
            state.invalidate(&target, now);
            let entry = state
                .entries
                .get_mut(&target)
                .expect("admitted control target");
            entry.install(Observation::HeldElsewhere, now);
        }
        drop(state);
        self.shared.wake.notify_one();
    }
}

impl Drop for ControlObservations {
    fn drop(&mut self) {
        let mut state = self.shared.state.lock().expect("control observations");
        state.stopped = true;
        for entry in state.entries.values() {
            if let Some(flight) = &entry.flight {
                flight.budget.cancel();
            }
        }
        drop(state);
        self.shared.wake.notify_one();
        if let Some(scheduler) = self.scheduler.take() {
            let _ = scheduler.join();
        }
    }
}

impl Entry {
    fn access(&self, now: Instant) -> InputAccess {
        match &self.cached {
            Some(cached) if now < cached.valid_until => match &cached.observation {
                Observation::Available | Observation::NotReported => InputAccess::Editable,
                Observation::HeldElsewhere => InputAccess::ExternalController,
                Observation::ExternalControl { queue: Some(_), .. } => InputAccess::ExternalQueue,
                Observation::ExternalControl { queue: None, .. } => InputAccess::ExternalController,
                Observation::Unknown => InputAccess::ControlUnavailable,
            },
            None if now.duration_since(self.checking_since) < PROBE_TIMEOUT => {
                InputAccess::CheckingControl
            }
            _ => InputAccess::ControlUnavailable,
        }
    }

    fn lease(&self) -> Instant {
        self.last_requested
            + if self.detailed {
                DETAIL_DEMAND_LEASE
            } else {
                DEMAND_LEASE
            }
    }

    fn install(&mut self, observation: Observation, now: Instant) -> bool {
        let changed = self
            .cached
            .as_ref()
            .is_none_or(|cached| now >= cached.valid_until || cached.observation != observation);
        // Detailed holders now have a cheap file-change check. Check idle
        // holders too so a newly started turn promptly hides takeover.
        let active_holder = matches!(&observation, Observation::ExternalControl { .. });
        let interval = if self.detailed && active_holder {
            REFRESH
        } else if self.detailed
            && !matches!(
                observation,
                Observation::Available | Observation::NotReported
            )
        {
            DETAIL_REFRESH
        } else if observation == Observation::Unknown {
            RETRY
        } else {
            REFRESH
        };
        self.refresh_at = now + interval;
        self.cached = Some(Cached {
            observation,
            valid_until: self.refresh_at + PROBE_TIMEOUT,
        });
        changed
    }
}

impl State {
    fn admit(&mut self, target: &Target, now: Instant) -> bool {
        if self.entries.contains_key(target) {
            return true;
        }
        if self.entries.len() == CACHE {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.flight.is_none())
                .min_by_key(|(_, entry)| entry.last_requested)
                .map(|(target, _)| target.clone());
            let Some(oldest) = oldest else { return false };
            self.entries.remove(&oldest);
            self.history_changes.remove(&oldest);
        }
        self.next_id += 1;
        self.entries.insert(
            target.clone(),
            Entry {
                generation: self.next_id,
                last_requested: now,
                checking_since: now,
                cached: None,
                refresh_at: now,
                suspended: false,
                detailed: matches!(
                    target.probe,
                    velune_agent_runtime::control::Probe::CodexQueue
                ),
                history_stamp: None,
                flight: None,
            },
        );
        true
    }

    fn suspend(&mut self, target: &Target, now: Instant) {
        if self
            .entries
            .get(target)
            .is_some_and(|entry| !entry.suspended)
        {
            self.invalidate(target, now);
            self.entries
                .get_mut(target)
                .expect("suspended target")
                .suspended = true;
        }
    }

    fn invalidate(&mut self, target: &Target, now: Instant) {
        self.next_id += 1;
        if let Some(entry) = self.entries.get_mut(target) {
            entry.generation = self.next_id;
            entry.cached = None;
            entry.refresh_at = now;
            entry.checking_since = now;
            entry.last_requested = now;
            if let Some(flight) = &entry.flight {
                flight.budget.cancel();
            }
        }
    }

    fn next_deadline(&self, now: Instant, saturated: bool) -> Option<Instant> {
        self.entries
            .values()
            .filter_map(|entry| {
                if let Some(flight) = &entry.flight {
                    return (!flight.timeout_reported).then(|| flight.budget.deadline());
                }
                let lease = entry.lease();
                (!entry.suspended
                    && now < lease
                    && entry.refresh_at < lease
                    && (!saturated || entry.refresh_at > now))
                    .then_some(entry.refresh_at)
            })
            .min()
    }

    fn schedule(&mut self, sender: &mpsc::SyncSender<Request>, now: Instant) -> bool {
        for entry in self.entries.values_mut() {
            if let Some(flight) = &mut entry.flight
                && flight.budget.finished()
                && !flight.timeout_reported
            {
                flight.timeout_reported = true;
                if flight.generation == entry.generation {
                    let mut observation = entry
                        .cached
                        .as_ref()
                        .map(|cached| cached.observation.clone())
                        .unwrap_or(Observation::Unknown);
                    if let Observation::ExternalControl { takeover, .. } = &mut observation {
                        takeover.method = None;
                        takeover.confirmation = None;
                        takeover.unavailable_reason =
                            Some(velune_agent_runtime::control::CONTROL_STATUS_TIMEOUT.into());
                    } else {
                        observation = Observation::Unknown;
                    }
                    if entry.install(observation, now)
                        && let Some(waker) = &self.owner_waker
                    {
                        waker.wake_by_ref();
                    }
                    tracing::warn!(target: "velune_application", event = "control_observation_deadline",
                        in_flight_retained = true);
                }
            }
        }
        let mut due: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, entry)| {
                !entry.suspended
                    && entry.flight.is_none()
                    && now >= entry.refresh_at
                    && now < entry.lease()
            })
            .map(|(target, entry)| (target.clone(), entry.refresh_at))
            .collect();
        due.sort_by_key(|(_, due)| *due);
        for (target, _) in due {
            self.next_id += 1;
            let budget = ProbeBudget::new(PROBE_TIMEOUT);
            let generation = self.entries[&target].generation;
            let request = Request {
                target: target.clone(),
                id: self.next_id,
                generation,
                budget: budget.clone(),
                dispatcher: tracing::dispatcher::get_default(Clone::clone),
                span: tracing::debug_span!(target: "velune_application", "control_observation", runtime = ?target.kind()),
            };
            match sender.try_send(request) {
                Ok(()) => {
                    self.entries
                        .get_mut(&target)
                        .expect("scheduled control target")
                        .flight = Some(Flight {
                        id: self.next_id,
                        generation,
                        budget,
                        timeout_reported: false,
                    });
                }
                Err(mpsc::TrySendError::Full(_)) => return true,
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    self.stopped = true;
                    break;
                }
            }
        }
        false
    }

    fn complete(&mut self, request: &Request, result: Observation, now: Instant) {
        let Some(entry) = self.entries.get_mut(&request.target) else {
            return;
        };
        if !entry
            .flight
            .as_ref()
            .is_some_and(|flight| flight.id == request.id)
        {
            return;
        }
        let flight = entry.flight.take().expect("matching control flight");
        if self.stopped || entry.generation != request.generation {
            return;
        }
        // A substep can reach the deadline after holder identity and queue
        // evidence were obtained. Keep that observation; only its unfinished
        // facts are unknown. A cancelled generation must never be published.
        let partial_holder = matches!(
            result,
            Observation::ExternalControl { .. } | Observation::HeldElsewhere
        );
        let changed = if request.budget.cancelled() || (request.budget.expired() && !partial_holder)
        {
            if !flight.timeout_reported
                || entry.cached.as_ref().is_some_and(|cached| {
                    matches!(cached.observation, Observation::ExternalControl { .. })
                })
            {
                entry.install(Observation::Unknown, now)
            } else {
                false
            }
        } else {
            if let Observation::ExternalControl {
                history_stamp: Some(stamp),
                ..
            } = &result
                && entry.history_stamp.as_ref() != Some(stamp)
            {
                entry.history_stamp = Some(stamp.clone());
                self.history_changes.insert(request.target.clone());
            }
            entry.install(result, now)
        };
        if changed && let Some(waker) = &self.owner_waker {
            waker.wake_by_ref();
        }
    }
}

#[cfg(test)]
mod tests;
