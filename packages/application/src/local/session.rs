use super::*;
use velune_agent_runtime::{
    LiveError,
    cohub::CohubPromptTicket,
    creation::{DataRetention, Retained},
    work::{BackgroundTask, WorkStatus},
};

mod activity;
mod focus;

pub(super) struct ResumedHistory {
    pub(super) snapshot: browsing::HistorySnapshot,
    pub(super) head: crate::conversation::ConversationHead,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct SessionKey(u64);

impl Default for SessionKey {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

#[derive(Default)]
pub(super) struct Session {
    pub(super) history_requires_reload: bool,
    pub(super) close_generation: Option<reaping::CloseGeneration>,
    pub(super) close_side_chat_requested: bool,
    pub(super) cohub_details_pending: Option<std::time::Instant>,
    pub(super) saved_detached_turn: Option<String>,
    pub(super) acp_config_write: Option<super::acp_composition::AcpConfigWrite>,
    pub(super) cohub_submissions:
        BTreeMap<CohubPromptTicket, super::cohub_composition::CohubSubmission>,
    pub(super) rpc_submission: Option<super::rpc_submission::RpcSubmission>,
    pub(super) claude_submission: Option<super::claude_submission::ClaudeSubmission>,
    pub(super) claude_pending_origin: Option<super::claude_submission::ClaudeOrigin>,
    pub(super) claude_origins: Vec<(String, super::claude_submission::ClaudeOrigin)>,
    pub(super) pi_io_cleanup: Option<Box<execution_workers::PendingExecution>>,
    pub(super) pi_control: Option<editing::PiControl>,
    pub(super) pi_submission: Option<editing::PiSubmission>,
    pub(super) pi_edit: Option<editing::PiEdit>,
    pub(super) pi_edit_advancing: bool,
    pub(super) pi_cleanup_required: bool,
    pub(super) naming: Option<super::naming::Job>,
    pub(super) naming_attempted: bool,
    pub(super) claude_title_checked: bool,
    pub(super) finished_activity: Option<String>,
    pub(super) mcp_turn: Option<collaboration::BoundTurn>,
    pub(super) finished_mcp_activity: Option<(String, String)>,
    pub(super) scheduled_submission: Option<execution_workers::ExecutionTicket>,
    pub(super) scheduled_run: Option<(String, bool)>,
    pub(super) turn_observation: Option<velune_telemetry::Operation>,
    pub(super) turn_analytics: Option<super::turn_analytics::ActiveTurnTracker>,
    pub(super) key: SessionKey,
    pub(super) collaboration_ticket: Option<collaboration::Ticket>,
    pub(super) logical_projection: Option<continuation::LogicalProjection>,
    pub(super) transcript_projection: velune_agent_runtime::transcript::TranscriptProjection,
    pub(super) transcript_conversation_id: Option<String>,
    pub(super) history_cache_weight: Option<(u64, usize, usize)>,
    pub(super) active_state: ActiveState,
    pub(super) resumed_history: Option<ResumedHistory>,
    pub(super) legacy_input_identities:
        Option<super::legacy_history_identity::LegacyInputIdentities>,
    pub(super) history_window: Option<transcript_window::HistoryWindow>,
    pub(super) history_validation_failure: Option<crate::Failure>,
    pub(super) native_controls: super::native_control::NativeControls,
    execution: Option<super::execution::SessionExecution>,
    pub(super) configuration_changed: bool,
    pub(super) model_record_key: Option<String>,
    pub(super) model_selection: Option<Option<crate::ModelSelection>>,
    pub(super) unsubmitted_draft: Option<UnsubmittedDraft>,
    pub(super) pending_native_fork:
        Option<velune_agent_runtime::creation::Retained<velune_agent_runtime::native::PendingFork>>,
    pub(super) reference_context: Option<String>,
    pub(super) lane: Option<usize>,
    pub(super) source: Option<live::SourceWatch>,
    pub(super) cohub_observation: live::CohubObservation,
    pub(super) cohub_bridge_activity: Option<(u64, std::time::Instant)>,
    pub(super) last_execution: Option<std::time::Instant>,
    pub(super) cancel_requested: bool,
    pub(super) compacting: bool,
    pub(super) send_queue: follow_up::SendQueue,
    pub(super) side: Option<SideChat>,
}

#[derive(Clone)]
pub(super) struct SideChat {
    pub(super) parent_id: String,
    pub(super) first_question: String,
    pub(super) last_choice: Option<velune_application_api::TurnChoice>,
    pub(super) unread: bool,
    pub(super) expires_at: Option<std::time::Instant>,
    pub(super) id: String,
    pub(super) title: velune_conversation::ConversationTitle,
    pub(super) reference: crate::conversation::ConversationSnapshot,
    pub(super) prior: Vec<crate::conversation::Message>,
    pub(super) prior_executions: velune_conversation::Executions,
    pub(super) prior_work_notification_ids: Vec<String>,
    pub(super) segment: u64,
    pub(super) context: String,
    pub(super) context_pending: bool,
    pub(super) inherited: std::collections::BTreeSet<String>,
}

impl Session {
    pub(super) fn execution(&self) -> Option<&super::execution::SessionExecution> {
        self.execution.as_ref()
    }

    pub(super) fn execution_mut(&mut self) -> Option<&mut super::execution::SessionExecution> {
        self.execution.as_mut()
    }

    pub(super) fn execution_runtime_id(&self) -> Option<&str> {
        self.execution()
            .map(|execution| execution.runtime.id.as_str())
    }

    pub(super) fn gateway(&self) -> Option<&super::execution::GatewayExecution> {
        self.execution()
            .and_then(super::execution::SessionExecution::gateway)
    }

    pub(super) fn install_execution(
        &mut self,
        state: ActiveState,
        execution: super::execution::SessionExecution,
    ) {
        if self.history_validation_failure.is_some() && state.live().is_some() {
            self.history_validation_failure = None;
            self.source = None;
        }
        self.active_state = state;
        self.close_generation = None;
        if let Some(previous) = self.execution.replace(execution) {
            velune_agent_runtime::reaping::defer(move || drop(previous));
        }
        self.cohub_bridge_activity = None;
        self.configuration_changed = false;
    }

    pub(super) fn clear_execution(&mut self) {
        if let Some(execution) = self.take_execution() {
            velune_agent_runtime::reaping::defer(move || drop(execution));
        }
    }

    pub(super) fn take_execution(&mut self) -> Option<super::execution::SessionExecution> {
        self.cohub_bridge_activity = None;
        self.configuration_changed = false;
        self.execution.take()
    }

    pub(super) fn mark_native_project(&mut self, is_project: bool) {
        if let Some(execution) = &mut self.execution {
            execution.native_project |= is_project;
        }
    }

    pub(super) fn refresh_pending_native_fork(&mut self) -> Result<(), RuntimeError> {
        if let ActiveState::Native(native) = &self.active_state {
            self.pending_native_fork = native
                .pending_fork()
                .map_err(|error| RuntimeError::context("保留待创建原生分支", error))?;
        }
        Ok(())
    }

    pub(super) fn turn_running(&self) -> bool {
        self.active_state
            .live()
            .is_some_and(LiveConversation::turn_running)
            || self.history_turn_running()
    }

    pub(super) fn history_turn_running(&self) -> bool {
        matches!(&self.active_state, ActiveState::History(view)
            if matches!(view.run_state, RunState::Running | RunState::Stopping)
                && view.actions.can_cancel)
    }

    pub(super) fn pi(&mut self) -> Result<&mut pi::PiSession, RuntimeError> {
        match &mut self.active_state {
            ActiveState::Pi(session) => Ok(session),
            _ => Err(RuntimeError::invalid("会话执行尚未准备")),
        }
    }

    pub(super) fn work(&self) -> Result<Retained<Vec<BackgroundTask>>, LiveError> {
        self.active_state.live().map_or_else(
            || Ok(Retained::from_parts(Vec::new(), DataRetention::default())),
            BackgroundWork::work,
        )
    }

    pub(super) fn work_status(&self) -> WorkStatus {
        self.active_state
            .live()
            .map_or(WorkStatus::Untracked, BackgroundWork::work_status)
    }

    pub(super) fn work_pending(&self) -> bool {
        self.work_status().is_pending()
    }

    pub(super) fn has_pending_execution(&self) -> bool {
        matches!(self.active_state, ActiveState::Pending(_)) || self.has_pending_control()
    }

    pub(super) fn pending_reap(&self) -> Option<&execution_workers::PendingExecution> {
        match &self.active_state {
            ActiveState::Pending(pending) if pending.is_reaping() => Some(pending),
            _ => None,
        }
    }

    pub(super) fn has_pending_shutdown_work(&self) -> bool {
        self.has_pending_control()
            || matches!(&self.active_state, ActiveState::Pending(pending) if !pending.is_reaping())
    }

    fn has_pending_control(&self) -> bool {
        // Ordinary shutdown waits for an admitted reap through pending_reap().
        self.native_controls.operations_pending()
            || (self.native_controls.cleanup_required && self.pending_reap().is_none())
            || self.claude_submission.is_some()
            || self.rpc_submission.is_some()
            || !self.cohub_submissions.is_empty()
            || self.acp_config_write.is_some()
            || self.pi_submission.is_some()
            || self.pi_edit.is_some()
            || self.pi_control.is_some()
            || self.pi_io_cleanup.is_some()
    }

    pub(super) fn can_detach_on_shutdown(&self) -> bool {
        !self.has_pending_execution()
            && self.gateway().is_none()
            && self
                .execution()
                .is_none_or(|execution| !execution.uses_host_collaboration)
            && (self.history_turn_running()
                || self.active_state.live().is_some_and(|live| {
                    live.survives_host_exit()
                        && (live.detached_handle().is_none() || self.saved_detached_turn.is_some())
                }))
    }

    pub(super) fn pending_shutdown_interaction_count(&self) -> usize {
        self.active_state
            .live()
            .and_then(LiveConversation::snapshot)
            .map_or(0, |snapshot| {
                snapshot
                    .pending_interactions
                    .iter()
                    .filter(|interaction| interaction.requires_live_reply())
                    .count()
            })
    }

    pub(super) fn executing(&self) -> bool {
        self.turn_running() || self.execution_work_pending()
    }

    fn execution_work_pending(&self) -> bool {
        self.has_pending_control()
            || self.pi_edit_advancing
            || self.pi_cleanup_required
            || self
                .active_state
                .live()
                .is_some_and(LiveConversation::has_pending_requests)
            || self.work_pending()
            || self
                .active_state
                .live()
                .is_some_and(LiveConversation::has_pending_metadata)
    }

    pub(super) fn holds_host_runtime(&self) -> bool {
        let cloud = match &self.active_state {
            ActiveState::Cohub(_) => true,
            ActiveState::History(view) => {
                self.history_turn_running()
                    && !view
                        .pending_interactions
                        .iter()
                        .any(crate::conversation::RuntimeInteraction::requires_live_reply)
            }
            _ => false,
        };
        self.execution_work_pending()
            || (self.turn_running() && !(cloud && self.can_detach_on_shutdown()))
    }

    pub(super) fn uses_runtime(&self, id: &str) -> bool {
        self.execution_runtime_id() == Some(id)
            || self.logical_projection.as_ref().is_some_and(|projection| {
                projection
                    .link
                    .segments
                    .iter()
                    .any(|segment| segment.runtime_instance_id == id)
            })
            || self
                .projected()
                .is_some_and(|snapshot| snapshot.conversation.runtime_id == id)
    }

    pub(super) fn can_reopen_execution(&self) -> bool {
        self.side.is_none()
            && self.unsubmitted_draft.is_none()
            && self.pending_native_fork.is_none()
            && !self.requires_live_connection()
    }

    pub(super) fn retains_claude_connection(&self) -> bool {
        !self.history_requires_reload
            && matches!(&self.active_state, ActiveState::Native(native) if native.retains_claude_connection())
    }

    pub(super) fn requires_live_connection(&self) -> bool {
        self.active_state
            .live()
            .is_some_and(|live| !live.supports_reopen())
    }

    pub(super) fn pinned(&self) -> bool {
        !self.can_reopen_execution()
            || self
                .source
                .as_ref()
                .is_some_and(|watch| watch.refresh_pending.is_some())
            || self.naming.is_some()
            || self.executing()
            || !self.send_queue.is_empty()
            || self.projected().is_some_and(|snapshot| {
                snapshot
                    .pending_interactions
                    .iter()
                    .any(|interaction| interaction.blocks_turn())
            })
    }

    pub(super) fn cohub_seed(
        &self,
        snapshot: &crate::conversation::ConversationSnapshot,
    ) -> velune_agent_runtime::cohub::CohubResumeSeed {
        let origin = match &self.active_state {
            ActiveState::History(history) => Some(history.as_ref()),
            _ => self
                .resumed_history
                .as_ref()
                .map(|retained| &retained.snapshot),
        }
        .filter(|history| history.conversation.id == snapshot.conversation.id);
        velune_agent_runtime::cohub::CohubResumeSeed::from_snapshot(
            snapshot,
            origin.and_then(|history| history.cohub_resume.as_deref()),
        )
    }

    /// The adapter projection may contain only live messages after a resume.
    /// Use `native_transcript_snapshot` to read the known native transcript.
    pub(super) fn projected(&self) -> Option<&crate::conversation::ConversationSnapshot> {
        match &self.active_state {
            ActiveState::History(snapshot) => Some(snapshot.as_ref()),
            state => state.live().and_then(LiveConversation::snapshot),
        }
    }

    pub(super) fn presents(&self, id: &str) -> bool {
        if let Some(side) = &self.side {
            return side.id == id;
        }
        self.logical_projection
            .as_ref()
            .is_some_and(|projection| projection.link.id == id || projection.origin.id == id)
            || self
                .unsubmitted_draft
                .as_ref()
                .is_some_and(|draft| draft.public_id == id || draft.native_id == id)
            || self
                .projected()
                .is_some_and(|snapshot| snapshot.conversation.id == id)
            || (self.projected().is_none() && self.send_queue.belongs_to(id))
    }

    pub(super) fn observes(&self, runtime_id: &str, conversation_id: &str) -> bool {
        self.projected().is_some_and(|snapshot| {
            snapshot.context_runtime_id == runtime_id && self.presents(conversation_id)
        })
    }

    pub(super) fn public_id(&self) -> Option<&str> {
        self.side
            .as_ref()
            .map(|side| side.id.as_str())
            .or_else(|| {
                self.logical_projection
                    .as_ref()
                    .map(|projection| projection.link.id.as_str())
            })
            .or_else(|| {
                self.unsubmitted_draft
                    .as_ref()
                    .map(|draft| draft.public_id.as_str())
            })
    }

    pub(super) fn conversation_id(&self) -> Option<&str> {
        self.public_id()
            .or_else(|| self.projected().map(|view| view.conversation.id.as_str()))
    }

    pub(super) fn shutdown_identity(&self) -> String {
        self.conversation_id()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("session-{}", self.key.0))
    }

    fn is_empty(&self) -> bool {
        matches!(self.active_state, ActiveState::Empty)
            && self.unsubmitted_draft.is_none()
            && self.logical_projection.is_none()
            && self.send_queue.is_empty()
    }

    pub(super) fn set_history(&mut self, snapshot: impl Into<browsing::HistorySnapshot>) {
        self.history_window = None;
        self.set_retained_history(snapshot);
    }

    pub(super) fn set_retained_history(&mut self, snapshot: impl Into<browsing::HistorySnapshot>) {
        self.resumed_history = None;
        self.legacy_input_identities = None;
        self.history_requires_reload = false;
        self.history_validation_failure = None;
        self.active_state = ActiveState::History(Box::new(snapshot.into()));
        self.invalidate_history_cache_weight();
    }

    pub(super) fn remember_live_usage(&mut self) {
        if let Some(window) = &mut self.history_window
            && let ActiveState::Native(native) = &self.active_state
            && let Some(total) = native.codex_thread_usage()
        {
            window.usage.codex_total = Some(total.clone());
            window.usage.codex_through = native
                .snapshot()
                .and_then(|snapshot| {
                    snapshot
                        .messages
                        .iter()
                        .rev()
                        .find(|message| message.role == crate::conversation::MessageRole::User)
                })
                .map(|message| message.id.clone());
        }
    }

    pub(super) fn history_mut(&mut self) -> Option<&mut browsing::HistorySnapshot> {
        self.invalidate_history_cache_weight();
        match &mut self.active_state {
            ActiveState::History(snapshot) => Some(snapshot),
            _ => None,
        }
    }

    fn history_cache_weight(&mut self) -> usize {
        let key = match &self.active_state {
            ActiveState::History(snapshot) => (snapshot.revision, snapshot.messages.len()),
            _ => {
                self.history_cache_weight = None;
                return 0;
            }
        };
        if let Some((revision, messages, bytes)) = self.history_cache_weight
            && (revision, messages) == key
        {
            return bytes;
        }
        let bytes = match &self.active_state {
            ActiveState::History(snapshot) => serialized_size_estimate(&snapshot.snapshot),
            _ => 0,
        }
        .saturating_add(self.history_window.as_ref().map_or(0, |window| {
            window
                .older_pages
                .iter()
                .chain(window.seed.iter())
                .fold(0usize, |bytes, page| {
                    bytes.saturating_add(serialized_size_estimate(&page.snapshot))
                })
        }));
        self.history_cache_weight = Some((key.0, key.1, bytes));
        bytes
    }

    pub(super) fn invalidate_history_cache_weight(&mut self) {
        self.history_cache_weight = None;
    }
}

const RETAINED_IDLE_SESSIONS: usize = 8;
const RETAINED_HISTORY_SESSIONS: usize = 128;
const RETAINED_HISTORY_BYTES: usize = 64 * 1024 * 1024;

#[derive(Default)]
struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn serialized_size_estimate(value: &impl serde::Serialize) -> usize {
    let mut counter = ByteCounter::default();
    if serde_json::to_writer(&mut counter, value).is_ok() {
        counter.0
    } else {
        0
    }
}

#[derive(Default)]
pub(super) struct FinishedTurns {
    sequence: u64,
    turns: std::collections::VecDeque<crate::FinishedTurn>,
}

const RETAINED_FINISHED_TURNS: usize = 64;

impl CoreRuntime {
    pub(super) fn lane_projection(
        &mut self,
        target: &velune_agent_runtime::execution::ExecutionTarget,
        runtime_projection: &Path,
    ) -> PathBuf {
        let lane = self.reserve_lane();
        target.join_path(runtime_projection, Path::new(&format!("lane-{lane}")))
    }

    pub(super) fn reserve_lane(&mut self) -> usize {
        let lane = self.session.lane.unwrap_or_else(|| {
            let taken: std::collections::BTreeSet<usize> = self
                .parked
                .iter()
                .filter_map(|session| session.lane)
                .collect();
            (0..).find(|lane| !taken.contains(lane)).expect("free lane")
        });
        self.session.lane = Some(lane);
        lane
    }
}

pub(super) fn trim_history_sessions(
    parked: &mut Vec<Session>,
    kept: &mut Vec<bool>,
    observed: &std::collections::BTreeSet<(String, String)>,
) {
    let mut history_count = 0usize;
    let mut history_bytes = 0usize;
    for session in parked.iter_mut() {
        if matches!(session.active_state, ActiveState::History(_)) {
            history_count += 1;
            history_bytes = history_bytes.saturating_add(session.history_cache_weight());
        }
    }
    let mut index = 0;
    while (history_count > RETAINED_HISTORY_SESSIONS || history_bytes > RETAINED_HISTORY_BYTES)
        && index < parked.len()
    {
        if kept[index]
            || !matches!(parked[index].active_state, ActiveState::History(_))
            || observed
                .iter()
                .any(|(runtime_id, id)| parked[index].observes(runtime_id, id))
        {
            index += 1;
            continue;
        }
        let removed = parked.remove(index);
        kept.remove(index);
        history_count -= 1;
        history_bytes = history_bytes.saturating_sub(
            removed
                .history_cache_weight
                .map_or(0, |(_, _, bytes)| bytes),
        );
        index = 0;
    }
}

#[cfg(test)]
mod history_cache_tests;
