use super::*;
use crate::{SnapshotResult, local::conversation_history::LoadedConversationHistory};
use std::time::{Duration, Instant};
use velune_agent_runtime::activity::{self, Processes, SessionFormat, SessionStore, Signature};

mod cage_activity;
mod codex_list_state;
mod external_turns;
mod source_refresh;
pub(super) use codex_list_state::CodexListWatch;
pub(crate) use source_refresh::SourceRefreshOutcome;

mod cohub;
pub(super) use cohub::CohubObservation;
pub(crate) use cohub::{CohubLivenessRead, CohubObservationRequest, CohubObservationResult};

const SOURCE_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const SOURCE_REFRESH_RETRY_INTERVAL: Duration = Duration::from_secs(2);
const SOURCE_REFRESH_MAX_RETRY_INTERVAL: Duration = Duration::from_secs(60);
const SOURCE_LOCATE_INTERVAL: Duration = Duration::from_secs(10);
const OWN_WRITES_SETTLE: Duration = Duration::from_secs(5);
const LIVENESS_INTERVAL: Duration = Duration::from_secs(5);
const COHUB_LIVENESS_INTERVAL: Duration = Duration::from_secs(5);
const COHUB_DETAILS_INTERVAL: Duration = Duration::from_secs(8);
const COHUB_DETAILS_PATIENCE: Duration = Duration::from_secs(300);

pub(super) struct SourceWatch {
    conversation_id: String,
    path: Option<PathBuf>,
    signature: Option<Signature>,
    next_check: Instant,
    settle_until: Instant,
    refresh_due: Instant,
    retry_not_before: Instant,
    postponed_until: Instant,
    retry_interval: Duration,
    retry_only: bool,
    cohub_live_at: Option<Instant>,
    pub(super) refresh_generation: u64,
    pub(super) refresh_requested: bool,
    pub(super) refresh_pending: Option<u64>,
}

impl SourceWatch {
    fn new(conversation_id: String, now: Instant) -> Self {
        Self {
            conversation_id,
            path: None,
            signature: None,
            next_check: now,
            settle_until: now,
            refresh_due: now,
            retry_not_before: now,
            postponed_until: now,
            retry_interval: SOURCE_REFRESH_RETRY_INTERVAL,
            retry_only: false,
            cohub_live_at: None,
            refresh_generation: Self::next_generation(),
            refresh_requested: false,
            refresh_pending: None,
        }
    }

    fn next_generation() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn request_refresh(&mut self, due: Instant) {
        self.refresh_generation = Self::next_generation();
        self.retry_only = false;
        self.refresh_requested = true;
        self.refresh_due = due.max(self.retry_not_before).max(self.postponed_until);
    }

    fn defer_refresh(&mut self, now: Instant) {
        if now >= self.retry_not_before {
            self.retry_not_before = now + self.retry_interval;
            self.retry_interval = (self.retry_interval * 2).min(SOURCE_REFRESH_MAX_RETRY_INTERVAL);
        }
        self.retry_only = !self.refresh_requested || self.retry_only;
        self.refresh_requested = true;
        self.refresh_due = self.retry_not_before.max(self.postponed_until);
    }

    fn postpone_refresh(&mut self, now: Instant) {
        self.refresh_requested = true;
        self.postponed_until = now + SOURCE_REFRESH_RETRY_INTERVAL;
        self.refresh_due = self.postponed_until.max(self.retry_not_before);
    }

    fn reset_retry(&mut self, now: Instant) {
        if self.retry_only {
            self.refresh_requested = false;
        } else if self.refresh_due == self.retry_not_before
            || self.refresh_due == self.postponed_until
        {
            self.refresh_due = now;
        }
        self.retry_only = false;
        self.retry_not_before = now;
        self.postponed_until = now;
        self.retry_interval = SOURCE_REFRESH_RETRY_INTERVAL;
    }

    fn for_session<'a>(session: &'a mut session::Session, id: &str, now: Instant) -> &'a mut Self {
        if session
            .source
            .as_ref()
            .is_none_or(|watch| watch.conversation_id != id)
        {
            session.source = Some(Self::new(id.to_owned(), now));
        }
        session.source.as_mut().expect("source watch")
    }
}

#[derive(Default)]
struct CohubElsewhereState {
    active: BTreeMap<String, BTreeSet<String>>,
    scanned_at: Option<Instant>,
    scan_started_at: Option<Instant>,
}

#[derive(Default)]
pub(super) struct ElsewhereScan {
    at: Option<Instant>,
    completed_at: Option<Instant>,
    found: Vec<crate::ConversationActivityFact>,
    pending: Option<owner_events::Background<ExternalTurnSample>>,
    cage: cage_activity::CageActivity,
    cohub: std::cell::RefCell<CohubElsewhereState>,
}

struct ExternalTurnSample {
    started: Instant,
    completed: Instant,
    turns: Vec<(String, SessionStore, Vec<String>)>,
}

impl ExternalTurnSample {
    fn read(started: Instant, sources: Vec<(String, SessionStore)>) -> Self {
        let mut processes = Processes::default();
        let turns = sources
            .into_iter()
            .map(|(id, store)| {
                let running = store.running(&mut processes);
                (id, store, running)
            })
            .collect();
        Self {
            started,
            completed: Instant::now(),
            turns,
        }
    }
}

impl ElsewhereScan {
    pub(super) fn note_cohub_project_activity(
        &self,
        runtime_id: &str,
        listed_ids: impl IntoIterator<Item = impl AsRef<str>>,
        active_ids: Vec<String>,
    ) {
        let mut cohub = self.cohub.borrow_mut();
        let active = cohub.active.entry(runtime_id.to_owned()).or_default();
        for id in listed_ids {
            active.remove(id.as_ref());
        }
        active.extend(active_ids);
        cohub.scanned_at.get_or_insert_with(Instant::now);
    }

    pub(super) fn note_cohub_conversation_running(
        &self,
        runtime_id: &str,
        conversation_id: &str,
        running: bool,
    ) {
        let mut cohub = self.cohub.borrow_mut();
        let set = cohub.active.entry(runtime_id.to_owned()).or_default();
        if running {
            set.insert(conversation_id.to_owned());
        } else {
            set.remove(conversation_id);
        }
        cohub.scanned_at.get_or_insert_with(Instant::now);
    }
}

impl CoreRuntime {
    pub(crate) fn native_file_stores(&self) -> BTreeMap<String, SessionStore> {
        self.runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime))
            .filter_map(|runtime| Some((runtime.id.clone(), self.session_store(runtime)?)))
            .collect()
    }

    pub(crate) fn observed_source_changed(&mut self, id: &str) {
        let Some(session) = std::iter::once(&mut self.session)
            .chain(&mut self.parked)
            .find(|session| {
                session.conversation_id() == Some(id)
                    && matches!(session.active_state, ActiveState::History(_))
                    && session.side.is_none()
            })
        else {
            return;
        };
        let now = Instant::now();
        let watch = SourceWatch::for_session(session, id, now);
        watch.request_refresh(now);
    }

    pub(crate) fn take_observed_source_refresh(
        &mut self,
        id: &str,
    ) -> Option<(String, String, u64)> {
        let previous = self.session.key;
        if !self.focus_existing(id) {
            return None;
        }
        let request = self.take_source_refresh();
        self.focus_key(previous);
        request
    }

    pub(crate) fn observed_source_path(&self, runtime: &str, id: &str) -> Option<PathBuf> {
        let store = self.session_store(
            self.resolve_runtime_address(runtime)
                .configured_instance()
                .ok()?,
        )?;
        store.locate(id.strip_prefix(runtime)?.strip_prefix(':')?)
    }

    /// The runtime's own record of a conversation: its path and size. Absent for
    /// runtimes without a local file (ACP, Cohub, DeepSeek) or a session not yet written.
    pub(crate) fn native_store(
        &self,
        runtime: &str,
        id: &str,
    ) -> Option<velune_application_api::NativeStore> {
        let path = self.observed_source_path(runtime, id)?;
        let bytes = std::fs::metadata(&path).ok().map(|meta| meta.len());
        Some(velune_application_api::NativeStore {
            path: path.to_string_lossy().into_owned(),
            bytes,
        })
    }

    pub(super) fn runs_elsewhere(&self, conversation_id: &str) -> bool {
        self.external_activity_entries()
            .any(|(item, _)| item.conversation_id == conversation_id)
            || self.cohub_conversation_listed_active(conversation_id)
    }

    fn enabled_cohub_runtime_ids(&self) -> BTreeSet<String> {
        self.runtime_instances
            .iter()
            .filter(|runtime| {
                self.runtime_execution_enabled(runtime) && runtime.type_id == RuntimeKind::Cohub
            })
            .map(|runtime| runtime.id.clone())
            .collect()
    }

    fn cohub_conversation_listed_active(&self, conversation_id: &str) -> bool {
        let enabled = self.enabled_cohub_runtime_ids();
        let cohub = self.elsewhere.cohub.borrow();
        cohub
            .active
            .iter()
            .filter(|(runtime_id, _)| enabled.contains(runtime_id.as_str()))
            .any(|(_, ids)| ids.contains(conversation_id))
    }

    pub(crate) fn cohub_liveness_deadline(&self) -> Option<Instant> {
        let cohub = self.elsewhere.cohub.borrow();
        (self.observes_cohub_history() && cohub.scan_started_at.is_none()).then(|| {
            cohub
                .scanned_at
                .map_or_else(Instant::now, |at| at + COHUB_LIVENESS_INTERVAL)
        })
    }

    pub(crate) fn take_cohub_liveness_scan(&mut self) -> Option<Vec<CohubLivenessRead>> {
        let enabled = self.enabled_cohub_runtime_ids();
        let now = Instant::now();
        {
            let mut cohub = self.elsewhere.cohub.borrow_mut();
            cohub
                .active
                .retain(|runtime_id, _| enabled.contains(runtime_id.as_str()));
            if cohub.scan_started_at.is_some()
                || cohub
                    .scanned_at
                    .is_some_and(|at| now.duration_since(at) < COHUB_LIVENESS_INTERVAL)
            {
                return None;
            }
        }
        let targets: Vec<_> = self
            .runtime_instances
            .iter()
            .filter(|runtime| {
                self.runtime_execution_enabled(runtime) && runtime.type_id == RuntimeKind::Cohub
            })
            .filter_map(|runtime| self.cohub_liveness_read(runtime).ok())
            .collect();
        if targets.is_empty() {
            self.elsewhere.cohub.borrow_mut().scanned_at = Some(now);
            return None;
        }
        self.elsewhere.cohub.borrow_mut().scan_started_at = Some(now);
        Some(targets)
    }

    pub(crate) fn cancel_cohub_liveness_scan(&mut self) {
        let mut cohub = self.elsewhere.cohub.borrow_mut();
        cohub.scan_started_at = None;
        cohub.scanned_at = Some(Instant::now());
    }

    pub(crate) fn finish_cohub_liveness_scan(
        &mut self,
        results: Vec<(String, Result<Vec<String>, String>)>,
    ) -> bool {
        let enabled = self.enabled_cohub_runtime_ids();
        let now = Instant::now();
        let mut cohub = self.elsewhere.cohub.borrow_mut();
        let scan_started_at = cohub.scan_started_at.take().unwrap_or(now);
        {
            cohub.scanned_at = Some(now);
            cohub
                .active
                .retain(|runtime_id, _| enabled.contains(runtime_id.as_str()));
            for (runtime_id, outcome) in results {
                if !enabled.contains(&runtime_id) {
                    continue;
                }
                match outcome {
                    Ok(ids) => {
                        cohub.active.insert(runtime_id, ids.into_iter().collect());
                    }
                    Err(detail) => {
                        tracing::debug!(
                            target: "velune_application",
                            event = "cohub_liveness_scan_failed",
                            runtime_id = %runtime_id,
                            detail = %detail,
                        );
                    }
                }
            }
        }
        let mut refresh_needed = false;
        for session in std::iter::once(&mut self.session).chain(&mut self.parked) {
            if session.side.is_some() || session.unsubmitted_draft.is_some() {
                continue;
            }
            let Some(view) = session.projected() else {
                continue;
            };
            let runtime_id = view.conversation.runtime_id.clone();
            if !enabled.contains(&runtime_id) {
                continue;
            }
            let conversation_id = view.conversation.id.clone();
            let known_running = session.turn_running();
            if session
                .cohub_bridge_activity
                .is_some_and(|(_, at)| at >= scan_started_at)
                || session.cohub_observation.is_live()
                || session
                    .source
                    .as_ref()
                    .and_then(|watch| watch.cohub_live_at)
                    .is_some_and(|at| at >= scan_started_at)
            {
                let active = cohub.active.entry(runtime_id).or_default();
                if known_running {
                    active.insert(conversation_id);
                } else {
                    active.remove(&conversation_id);
                }
                continue;
            }
            if !matches!(session.active_state, ActiveState::History(_)) {
                continue;
            }
            let is_active = cohub
                .active
                .get(&runtime_id)
                .is_some_and(|ids| ids.contains(&conversation_id));
            if is_active != known_running {
                if let Some(history) = session.history_mut() {
                    history.run_state = if is_active {
                        RunState::Running
                    } else {
                        RunState::Idle
                    };
                    history.actions.can_cancel = is_active;
                    if !is_active {
                        history.follow_up.queue.clear();
                    }
                    history.revision = history.revision.saturating_add(1);
                }
                let watch = SourceWatch::for_session(session, &conversation_id, now);
                watch.request_refresh(now);
                watch.next_check = now + COHUB_LIVENESS_INTERVAL;
                refresh_needed = true;
            }
        }
        refresh_needed
    }
}

#[cfg(all(test, unix))]
mod activity_tests;

#[cfg(test)]
mod activity_merge_tests;

#[cfg(test)]
mod pi_child_tests;
