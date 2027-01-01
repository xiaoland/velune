use super::owner_events::Background;
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use velune_agent_runtime::{
    creation::{DataRetention, Retained},
    execution::{DetachedSessionHandle, DetachedSessionState},
    history::HistoryFailureKind,
};

mod attachment;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    handle: DetachedSessionHandle,
    runtime_id: String,
    cwd: Option<String>,
    source: SourceIdentity,
    #[serde(default)]
    selection: Option<crate::ModelSelection>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    public_id: Option<String>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceIdentity {
    agent_dir: PathBuf,
    os_home: Option<PathBuf>,
    resources: PathBuf,
}

impl SourceIdentity {
    fn from_context(context: &runtime_execution::ExecutionContext) -> Self {
        Self {
            agent_dir: context.agent_dir.clone(),
            os_home: context.os_home.clone(),
            resources: context.resources.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct Registry {
    path: PathBuf,
    records: BTreeMap<String, Record>,
    queued: VecDeque<String>,
    pending: Option<Pending>,
    errors: BTreeMap<String, ConnectionFailure>,
    unreadable: bool,
}

enum ConnectionFailure {
    Recoverable {
        detail: String,
        retry: Retry,
    },
    Permanent {
        detail: String,
        class: velune_application_api::FailureClass,
    },
}

impl ConnectionFailure {
    fn detail(&self) -> &str {
        match self {
            Self::Recoverable { detail, .. } | Self::Permanent { detail, .. } => detail,
        }
    }

    fn retry(&self) -> Option<&Retry> {
        match self {
            Self::Recoverable { retry, .. } => Some(retry),
            Self::Permanent { .. } => None,
        }
    }
}

struct Retry {
    due: Instant,
    delay: Duration,
    since: Instant,
}

enum Attachment {
    Running(
        Box<NativeSession>,
        Option<Box<conversation_history::LoadedConversationHistory>>,
    ),
    Finished(Result<browsing::LoadedHistory, RuntimeError>),
}

struct Pending {
    id: String,
    handle: DetachedSessionHandle,
    runtime: RuntimeInstance,
    capture: execution::SessionExecutionCapture,
    worker: Background<Result<Attachment, RuntimeError>>,
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.abandon_attachment();
    }
}

impl Registry {
    pub(super) fn open(home: &Path) -> Self {
        let mut registry = Self::default();
        registry.path = home.join("detached-turns.json");
        let read = match fs::read(&registry.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(RuntimeError::from),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return registry,
            Err(error) => Err(error.into()),
        };
        match read {
            Ok(records) => {
                registry.records = records;
                registry.queued.extend(registry.records.keys().cloned());
            }
            Err(error) => {
                registry.unreadable = true;
                tracing::warn!(target: "velune_application", event = "detached_turn_registry_unavailable", detail = %error);
            }
        }
        registry
    }

    fn abandon_attachment(&mut self) {
        if let Some(Pending { worker, .. }) = self.pending.take() {
            worker.abandon_and_join();
        }
    }

    fn store(&mut self, id: &str, record: Option<Record>) -> Result<(), RuntimeError> {
        if self.unreadable {
            return Err(RuntimeError::invalid("无法读取远端轮次恢复记录"));
        }
        let mut records = self.records.clone();
        match record {
            Some(record) => {
                records.insert(id.into(), record);
            }
            None => {
                records.remove(id);
            }
        }
        crate::repository::commit(&self.path, &serde_json::to_vec(&records)?)?;
        self.records = records;
        self.errors.remove(id);
        Ok(())
    }

    pub(super) fn note_connection_failure(&mut self, id: &str, error: &RuntimeError) {
        let now = Instant::now();
        let previous = self.errors.get(id).and_then(ConnectionFailure::retry);
        let delay = next_detached_retry_delay(previous.map(|retry| retry.delay));
        self.note_failure(
            id,
            ConnectionFailure::Recoverable {
                detail: error.to_string(),
                retry: Retry {
                    due: now + delay,
                    delay,
                    since: previous.map_or(now, |retry| retry.since),
                },
            },
        );
    }

    pub(super) fn contains(&self, id: &str) -> bool {
        self.find(id).is_some()
    }

    pub(super) fn connection_lost(&self, id: &str) -> bool {
        self.find(id)
            .is_some_and(|native_id| self.errors.contains_key(native_id))
    }

    fn note_attachment_failure(&mut self, id: &str, error: &RuntimeError) {
        match error {
            RuntimeError::Contract(failure)
                if failure.class() == crate::FailureClass::Unavailable
                    && matches!(failure.phase.as_str(), "runtime_environment" | "history") =>
            {
                self.note_connection_failure(id, error);
            }
            RuntimeError::History(history, _)
                if matches!(
                    history.kind(),
                    HistoryFailureKind::Transport
                        | HistoryFailureKind::Timeout
                        | HistoryFailureKind::Spawn
                        | HistoryFailureKind::ProcessExit
                        | HistoryFailureKind::CageGuestUnavailable
                        | HistoryFailureKind::CageShareUnmounted
                ) =>
            {
                self.note_connection_failure(id, error);
            }
            RuntimeError::Io(..) | RuntimeError::Busy(_) => self.note_connection_failure(id, error),
            _ => self.note_failure(
                id,
                ConnectionFailure::Permanent {
                    class: error.class(),
                    detail: match error {
                        RuntimeError::Invalid(detail, ..) => detail.clone(),
                        _ => error.to_string(),
                    },
                },
            ),
        }
    }

    fn note_failure(&mut self, id: &str, failure: ConnectionFailure) {
        if self.records.contains_key(id) {
            match &failure {
                ConnectionFailure::Recoverable { detail, .. } => {
                    tracing::warn!(target: "velune_application", event = "detached_turn_connection_failed",
                        detail = %detail, retry = true);
                }
                ConnectionFailure::Permanent { detail, .. } => {
                    tracing::info!(target: "velune_application", event = "detached_turn_connection_failed",
                        detail = %detail, retry = false);
                }
            }
            self.errors.insert(id.to_owned(), failure);
        }
    }

    fn queue(&mut self, id: &str) {
        if !self.queued.iter().any(|queued| queued == id)
            && self.pending.as_ref().is_none_or(|pending| pending.id != id)
        {
            self.queued.push_back(id.to_owned());
        }
    }

    fn find(&self, id: &str) -> Option<&str> {
        self.records
            .get_key_value(id)
            .map(|(key, _)| key.as_str())
            .or_else(|| {
                self.records.iter().find_map(|(key, record)| {
                    (record.public_id.as_deref() == Some(id)).then_some(key.as_str())
                })
            })
    }
}

impl CoreRuntime {
    pub(crate) fn list_detached_recovery_problems(
        &mut self,
    ) -> Result<Vec<crate::DetachedRecoveryProblem>, RuntimeError> {
        self.advance_detached_turns();
        if self.detached_turns.unreadable {
            return Err(RuntimeError::invalid("无法读取远端轮次恢复记录"));
        }
        Ok(self
            .detached_turns
            .errors
            .iter()
            .filter_map(|(id, failure)| {
                let ConnectionFailure::Permanent { detail, class } = failure else {
                    return None;
                };
                let record = self.detached_turns.records.get(id)?;
                let conversation_id = record.public_id.as_ref().unwrap_or(id).clone();
                let user_facing = velune_application_api::UserFacing::for_class(
                    velune_application_api::LocalizedText::plain("恢复会话"),
                    *class,
                    None,
                    velune_application_api::RecoveryContext {
                        conversation_id: Some(&conversation_id),
                        target: Some(&record.runtime_id),
                    },
                );
                Some(crate::DetachedRecoveryProblem {
                    recovery_id: record.handle.generation.clone(),
                    conversation_id,
                    runtime_id: record.runtime_id.clone(),
                    detail: detail.clone(),
                    failure_class: Some(*class),
                    user_facing: Some(user_facing),
                })
            })
            .collect())
    }

    pub(crate) fn discard_detached_recovery(
        &mut self,
        recovery_id: &str,
    ) -> Result<(), RuntimeError> {
        if self.detached_turns.unreadable {
            return Err(RuntimeError::invalid("无法读取远端轮次恢复记录"));
        }
        let Some((id, _)) = self
            .detached_turns
            .records
            .iter()
            .find(|(_, record)| record.handle.generation == recovery_id)
        else {
            return Ok(());
        };
        if !matches!(
            self.detached_turns.errors.get(id),
            Some(ConnectionFailure::Permanent { .. })
        ) {
            return Err(RuntimeError::classified_invalid(
                "轮次恢复状态已变化，请刷新问题列表".into(),
                velune_application_api::FailureClass::Stale,
            ));
        }
        let id = id.clone();
        self.detached_turns.store(&id, None)?;
        self.detached_turns.queued.retain(|queued| queued != &id);
        self.signal_owner(OwnerEvent::Detached);
        Ok(())
    }

    pub(super) fn sync_detached_record(&mut self) -> Result<(), RuntimeError> {
        let live = self.session.active_state.live();
        let handle = live.and_then(LiveConversation::detached_handle);
        if let Some((handle, snapshot)) = handle.zip(live.and_then(LiveConversation::snapshot)) {
            if self.session.side.is_some()
                || self.session.gateway().is_some()
                || self
                    .session
                    .execution()
                    .is_none_or(|execution| execution.uses_host_collaboration)
            {
                return Ok(());
            }
            let id = &snapshot.conversation.id;
            let execution = self.session.execution().expect("checked execution");

            if self
                .detached_turns
                .records
                .get(id)
                .is_none_or(|record| &record.handle != handle)
            {
                let capture = execution
                    .captured
                    .as_ref()
                    .ok_or_else(|| RuntimeError::invalid("无法确认远端轮次的原始执行位置"))?;
                let context =
                    self.execution_context_from(&execution.runtime, &capture.execution)?;
                if !handle.matches_target(&context.target) {
                    return Err(RuntimeError::invalid("远端轮次的实际执行目标不匹配"));
                }
                let effort = match &self.session.active_state {
                    ActiveState::Native(native) => {
                        native.claude_launched_effort().map(str::to_owned)
                    }
                    _ => None,
                };
                self.detached_turns.store(
                    id,
                    Some(Record {
                        handle: handle.clone(),
                        runtime_id: snapshot.conversation.runtime_id.clone(),
                        cwd: snapshot.conversation.cwd.clone(),
                        source: SourceIdentity::from_context(&context),
                        selection: self.session.model_selection.clone().flatten(),
                        effort,
                        public_id: self
                            .session
                            .logical_projection
                            .as_ref()
                            .map(|projection| projection.link.id.clone()),
                    }),
                )?;
            }
            self.session.saved_detached_turn = Some(id.clone());
        } else if live.is_some_and(|live| !live.turn_running())
            && let Some(id) = self.session.saved_detached_turn.as_deref()
        {
            self.detached_turns.store(id, None)?;
            self.session.saved_detached_turn = None;
        }
        Ok(())
    }

    pub(super) fn finish_detached_reap(
        &mut self,
        record: Option<String>,
    ) -> Result<(), RuntimeError> {
        if let Some(id) = record {
            self.detached_turns.store(&id, None)?;
        }
        Ok(())
    }

    pub(super) fn abandon_detached_attachment(&mut self) {
        self.detached_turns.abandon_attachment();
    }

    fn detached_session(&self, id: &str) -> Option<&session::Session> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.saved_detached_turn.as_deref() == Some(id))
    }

    fn detached_is_attached(&self, id: &str) -> bool {
        self.detached_session(id).is_some_and(|session| {
            !session.native_controls.cleanup_required
                && (session.has_pending_execution()
                    || session
                        .active_state
                        .live()
                        .and_then(LiveConversation::detached_handle)
                        .is_some())
        })
    }

    pub(super) fn require_detached_turn_connection(
        &mut self,
        id: &str,
        retry: bool,
    ) -> Result<(), RuntimeError> {
        let Some(native_id) = self.detached_turns.find(id).map(str::to_owned) else {
            return Ok(());
        };
        if self.detached_is_attached(&native_id) {
            return Ok(());
        }
        if retry {
            self.request_detached_turn_connection(id);
        }
        if self.detached_turns.find(id).is_none() || self.detached_is_attached(&native_id) {
            return Ok(());
        }
        Err(self.detached_turn_connection_error(&native_id))
    }

    pub(super) fn retry_detached_turns_on_refresh(&mut self) {
        let ids: Vec<_> = self
            .detached_turns
            .errors
            .iter()
            .filter(|(_, failure)| matches!(failure, ConnectionFailure::Recoverable { .. }))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            self.request_detached_turn_connection(&id);
        }
    }

    pub(super) fn retry_detached_turns_after_runtime_change(&mut self, changed: &BTreeSet<String>) {
        let affected = |id: &str| {
            self.detached_turns.records.get(id).is_some_and(|record| {
                changed.contains(&record.runtime_id)
                    || record.public_id.as_ref().is_some_and(|public_id| {
                        self.conversation_links.iter().any(|link| {
                            &link.id == public_id
                                && link
                                    .segments
                                    .iter()
                                    .any(|segment| changed.contains(&segment.runtime_instance_id))
                        })
                    })
            })
        };
        let ids: Vec<_> = self
            .detached_turns
            .errors
            .iter()
            .filter(|(id, failure)| {
                matches!(failure, ConnectionFailure::Permanent { .. }) && affected(id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        if !ids.is_empty() {
            self.signal_owner(OwnerEvent::Detached);
        }
        for id in ids {
            self.detached_turns.queue(&id);
        }
    }

    pub(crate) fn request_detached_turn_connection(&mut self, id: &str) {
        if let Some(native_id) = self.detached_turns.find(id).map(str::to_owned)
            && !self.detached_is_attached(&native_id)
        {
            self.detached_turns.queue(&native_id);
            self.signal_owner(OwnerEvent::Detached);
        }
    }

    pub(crate) fn detached_turn_connection_pending(&self, id: &str) -> Result<bool, RuntimeError> {
        let Some(native_id) = self.detached_turns.find(id) else {
            return Ok(false);
        };
        if self.detached_is_attached(native_id) {
            return Ok(false);
        }
        if self.detached_turns.queued.iter().any(|id| id == native_id)
            || self
                .detached_turns
                .pending
                .as_ref()
                .is_some_and(|pending| pending.id == native_id)
        {
            return Ok(true);
        }
        Err(self.detached_turn_connection_error(native_id))
    }

    fn detached_turn_connection_error(&self, native_id: &str) -> RuntimeError {
        let failure = crate::Failure::new(
            crate::FailureClass::Unavailable,
            match self.detached_turns.errors.get(native_id) {
                Some(failure) => format!(
                    "无法重新连接远端轮次，请重新打开会话重试。{}",
                    failure.detail()
                ),
                None => "正在重新连接远端轮次，请稍后重试".into(),
            },
        )
        .with_code("detached_turn_reconnect");
        RuntimeError::from(failure)
    }

    pub(crate) fn detached_work_waiting(&self) -> bool {
        self.detached_turns.pending.is_none() && !self.detached_turns.queued.is_empty()
    }

    pub(crate) fn advance_detached_events(&mut self) -> Option<Instant> {
        self.advance_detached_turns();
        if self.detached_turns.pending.is_some() {
            return None;
        }
        let now = Instant::now();
        self.detached_turns
            .errors
            .iter()
            .filter_map(|(id, failure)| {
                let retry = failure.retry()?;
                (!self.detached_turns.queued.contains(id)
                    && !self.detached_is_attached(id)
                    && self.detached_retry_allowed(id, retry, now))
                .then_some(retry.due)
            })
            .min()
    }

    fn detached_retry_allowed(&self, id: &str, retry: &Retry, at: Instant) -> bool {
        self.observed_conversations
            .iter()
            .any(|(_, observed_id)| self.detached_turns.find(observed_id) == Some(id))
            || at.duration_since(retry.since) < Duration::from_secs(600)
    }

    pub(super) fn advance_detached_turns(&mut self) {
        if let Some(pending) = self.detached_turns.pending.take() {
            match pending.worker.take() {
                Some(Ok(result)) => {
                    let id = pending.id.clone();
                    match self.finish_detached_attachment(pending, result) {
                        Ok(()) => self.signal_owner(OwnerEvent::Sessions),
                        Err(error) => self.detached_turns.note_attachment_failure(&id, &error),
                    }
                }
                None => {
                    self.detached_turns.pending = Some(pending);
                    return;
                }
                Some(Err(_)) => {
                    self.detached_turns.note_connection_failure(
                        &pending.id,
                        &RuntimeError::invalid("远端轮次连接任务已终止"),
                    );
                }
            }
        }
        let now = Instant::now();
        let due: Vec<_> = self
            .detached_turns
            .errors
            .iter()
            .filter_map(|(id, failure)| {
                let retry = failure.retry()?;
                if now < retry.due || self.detached_is_attached(id) {
                    return None;
                }
                self.detached_retry_allowed(id, retry, now)
                    .then(|| id.clone())
            })
            .collect();
        for id in due {
            self.detached_turns.queue(&id);
        }
        for _ in 0..self.detached_turns.queued.len() {
            let id = self
                .detached_turns
                .queued
                .pop_front()
                .expect("queued attachment");
            if self
                .detached_session(&id)
                .is_some_and(|session| session.native_controls.cleanup_required)
            {
                self.detached_turns.queued.push_back(id);
                continue;
            }
            if self.detached_is_attached(&id) {
                continue;
            }
            let Some(record) = self.detached_turns.records.get(&id).cloned() else {
                continue;
            };
            match self.start_detached_attachment(id.clone(), record) {
                Ok(pending) => {
                    self.detached_turns.pending = Some(pending);
                    break;
                }
                Err(error) => {
                    self.detached_turns.note_attachment_failure(&id, &error);
                }
            }
        }
    }
}

fn next_detached_retry_delay(previous: Option<Duration>) -> Duration {
    use backon::BackoffBuilder;
    backon::ExponentialBuilder::new()
        .with_min_delay(previous.unwrap_or(Duration::from_secs(2)))
        .with_max_delay(Duration::from_secs(15))
        .with_max_times(2)
        .build()
        .nth(usize::from(previous.is_some()))
        .expect("the sequence provides both the initial and subsequent delay")
}

#[test]
fn detached_retry_schedule_starts_over_at_two_seconds_and_caps_at_fifteen() {
    let mut previous = None;
    for seconds in [2, 4, 8, 15, 15, 15] {
        let delay = next_detached_retry_delay(previous);
        assert_eq!(delay, Duration::from_secs(seconds));
        previous = Some(delay);
    }
    assert_eq!(next_detached_retry_delay(None), Duration::from_secs(2));
}
