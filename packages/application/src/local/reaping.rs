use super::{execution::SessionExecution, runtime_source::RuntimeSourceKey, *};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    task::Waker,
    thread::JoinHandle,
    time::{Duration, Instant},
};
use velune_agent_runtime::reaping::Work;

// ACP can restore a setting and close with two 15 s RPC deadlines, then wait
// 1 s for EOF. The remaining time covers restart interruption and finalization.
pub(crate) const EXIT_REAP_WINDOW: Duration = Duration::from_secs(45);

#[derive(Clone)]
pub(super) struct CloseKey {
    runtime: String,
    native: String,
    source: Option<RuntimeSourceKey>,
}

impl CloseKey {
    fn new(runtime: &str, conversation: &str, source: Option<RuntimeSourceKey>) -> Self {
        Self {
            runtime: runtime.to_owned(),
            native: conversation
                .strip_prefix(runtime)
                .and_then(|id| id.strip_prefix(':'))
                .unwrap_or(conversation)
                .to_owned(),
            source,
        }
    }

    fn matches(&self, other: &Self) -> bool {
        self.native == other.native
            && (self.runtime == other.runtime
                || self
                    .source
                    .as_ref()
                    .zip(other.source.as_ref())
                    .is_some_and(|(left, right)| left.same_writer_source(right)))
    }
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct CloseGeneration(u64);

type CloseReceipt = (CloseGeneration, Result<(), crate::Failure>);

pub(super) enum CloseOutcome {
    Exited,
    Detached,
    Failed(RuntimeError),
    Unknown(RuntimeError),
}

impl CloseOutcome {
    pub(super) fn into_result(self) -> Result<(), RuntimeError> {
        match self {
            Self::Exited | Self::Detached => Ok(()),
            Self::Failed(error) | Self::Unknown(error) => Err(error),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CloseMode {
    Stop,
    InterruptAndStop,
    Detach,
    ReleaseManaged,
}

pub(super) fn close_execution(
    mut state: ActiveState,
    execution: Option<SessionExecution>,
    mode: CloseMode,
    pending_releases: Vec<Work>,
) -> CloseOutcome {
    for release in pending_releases {
        release();
    }
    if mode == CloseMode::ReleaseManaged
        && let ActiveState::Native(native) = &mut state
        && let Err(error) = native.release_override()
    {
        tracing::warn!(target: "velune_application", event = "gateway_release_restore_failed", detail = %error);
    }
    let outcome = if let Some(live) = state.live_mut() {
        let remote = live.detached_handle().is_some();
        let interrupt = if mode == CloseMode::InterruptAndStop {
            live.cancel()
        } else {
            Ok(())
        };
        let result = if mode == CloseMode::Detach {
            live.detach()
        } else {
            live.shutdown()
        };
        match interrupt.and(result) {
            Ok(()) if mode == CloseMode::Detach => CloseOutcome::Detached,
            Ok(()) => CloseOutcome::Exited,
            Err(error) if remote => CloseOutcome::Unknown(RuntimeError::operation_indeterminate(
                format!("远端运行时关闭未确认：{error}"),
            )),
            Err(error) => CloseOutcome::Failed(RuntimeError::context("runtime shutdown", error)),
        }
    } else {
        CloseOutcome::Exited
    };
    drop(state);
    if let Some(execution) = execution {
        if let Some(gateway) = execution.gateway() {
            gateway.finish_user_turn();
        }
        drop(execution);
    }
    outcome
}

struct Receipt {
    generation: CloseGeneration,
    outcome: CloseOutcome,
}

pub(super) struct PendingClose {
    key: Option<CloseKey>,
    session: Option<session::SessionKey>,
    pub(super) detached_record: Option<String>,
}

pub(super) struct Reaper {
    jobs: Option<mpsc::Sender<Work>>,
    threads: Vec<JoinHandle<()>>,
    receipts: mpsc::Receiver<Receipt>,
    completion: mpsc::Sender<Receipt>,
    pending: BTreeMap<CloseGeneration, PendingClose>,
    unknown: Vec<CloseKey>,
    generation: AtomicU64,
    waker: Option<Waker>,
}

impl Reaper {
    pub(super) fn start() -> std::io::Result<Self> {
        let (jobs, receive) = mpsc::channel::<Work>();
        let (completion, receipts) = mpsc::channel();
        let receive = Arc::new(Mutex::new(receive));
        let mut reaper = Self {
            jobs: Some(jobs),
            threads: Vec::new(),
            receipts,
            completion,
            pending: BTreeMap::new(),
            unknown: Vec::new(),
            generation: AtomicU64::new(0),
            waker: None,
        };
        for index in 0..2 {
            let receive = receive.clone();
            reaper.threads.push(std::thread::Builder::new().name(format!("velune-reaper-{index}")).spawn(move || {
                loop {
                    let work = receive.lock().unwrap().recv();
                    let Ok(work) = work else { break };
                    if catch_unwind(AssertUnwindSafe(work)).is_err() {
                        tracing::error!(target: "velune_application", event = "reaper_work_panicked");
                    }
                }
            })?);
        }
        Ok(reaper)
    }

    pub(super) fn set_waker(&mut self, waker: Option<Waker>) {
        self.waker = waker;
    }

    pub(super) fn next_generation(&self) -> CloseGeneration {
        CloseGeneration(self.generation.fetch_add(1, Ordering::Relaxed) + 1)
    }

    pub(super) fn retain_unknown(&mut self, key: CloseKey) {
        if !self.unknown.iter().any(|unknown| unknown.matches(&key)) {
            self.unknown.push(key);
        }
    }

    pub(super) fn enqueue(&self, work: Work) {
        // The owner retains the sender and the receiver threads until final shutdown.
        // A failed job cannot terminate a receiver thread.
        self.jobs
            .as_ref()
            .expect("reaper already stopped")
            .send(work)
            .expect("reaper receivers must remain live");
    }

    pub(super) fn submit(
        &mut self,
        key: Option<CloseKey>,
        session: Option<session::SessionKey>,
        detached_record: Option<String>,
        work: impl FnOnce() -> CloseOutcome + Send + 'static,
    ) -> CloseGeneration {
        let generation = self.next_generation();
        self.pending.insert(
            generation,
            PendingClose {
                key,
                session,
                detached_record,
            },
        );
        let completion = self.completion.clone();
        let waker = self.waker.clone();
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        self.enqueue(Box::new(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                tracing::dispatcher::with_default(&dispatch, work)
            }))
            .unwrap_or_else(|_| {
                CloseOutcome::Unknown(RuntimeError::operation_indeterminate(
                    "回收者异常终止，关闭结果未确认",
                ))
            });
            let _ = completion.send(Receipt {
                generation,
                outcome,
            });
            if let Some(waker) = waker {
                waker.wake();
            }
        }));
        generation
    }

    pub(super) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }

    fn settle(
        &mut self,
        receipt: Receipt,
    ) -> Option<(CloseGeneration, PendingClose, CloseOutcome)> {
        let pending = self.pending.remove(&receipt.generation)?;
        if matches!(receipt.outcome, CloseOutcome::Unknown(_))
            && let Some(key) = &pending.key
        {
            self.retain_unknown(key.clone());
        }
        Some((receipt.generation, pending, receipt.outcome))
    }

    fn take(&mut self) -> Option<(CloseGeneration, PendingClose, CloseOutcome)> {
        let receipt = self.receipts.try_recv().ok()?;
        self.settle(receipt)
    }

    pub(super) fn wait_until(
        &mut self,
        deadline: Instant,
    ) -> Result<Option<(CloseGeneration, PendingClose, CloseOutcome)>, RuntimeError> {
        let receipt = self
            .receipts
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| RuntimeError::operation_indeterminate("关闭窗口已到，运行时仍在收尾"))?;
        Ok(self.settle(receipt))
    }

    fn blocks(&self, key: &CloseKey) -> Result<bool, RuntimeError> {
        if self.unknown.iter().any(|closed| closed.matches(key)) {
            return Err(RuntimeError::operation_indeterminate(
                "原运行时的关闭结果未确认",
            ));
        }
        Ok(self.pending.values().any(|pending| {
            pending
                .key
                .as_ref()
                .is_some_and(|closing| closing.matches(key))
        }))
    }
}

impl Drop for Reaper {
    fn drop(&mut self) {
        self.jobs.take();
        for worker in self.threads.drain(..) {
            let _ = worker.join();
        }
    }
}

impl CoreRuntime {
    pub(crate) fn reaping_cursor(&self) -> CloseGeneration {
        CloseGeneration(
            self.execution_workers
                .reaper
                .as_ref()
                .map_or(0, |reaper| reaper.generation.load(Ordering::Relaxed)),
        )
    }

    pub(crate) fn pending_reaps_after(&self, cursor: CloseGeneration) -> BTreeSet<CloseGeneration> {
        self.execution_workers
            .reaper
            .as_ref()
            .into_iter()
            .flat_map(|reaper| reaper.pending.keys())
            .copied()
            .filter(|generation| *generation > cursor)
            .collect()
    }

    pub(crate) fn enqueue_runtime_reap(&self, work: Work) {
        self.execution_workers
            .reaper
            .as_ref()
            .expect("owner reaper must be running")
            .enqueue(work);
    }

    pub(crate) fn stopping_environment_ids(&self) -> Vec<String> {
        self.stopping_environments.keys().cloned().collect()
    }

    pub(super) fn active_close_key(&self) -> Option<CloseKey> {
        let view = self.session.active_state.live()?.snapshot()?;
        Some(CloseKey::new(
            &view.conversation.runtime_id,
            &view.conversation.id,
            self.active_execution_source().ok(),
        ))
    }

    pub(crate) fn conversation_reaping(
        &self,
        runtime: &str,
        id: &str,
    ) -> Result<bool, RuntimeError> {
        if std::iter::once(&self.session).chain(&self.parked).any(|session| {
            session.presents(id) && matches!(&session.active_state, ActiveState::Pending(pending) if pending.is_reaping())
        }) {
            return Ok(true);
        }
        let Some(reaper) = self.execution_workers.reaper.as_ref() else {
            return Ok(false);
        };
        if !reaper.pending() && reaper.unknown.is_empty() {
            return Ok(false);
        }
        let actual_runtime = self
            .conversation_operation_runtime_id(runtime, id)
            .unwrap_or_else(|_| runtime.to_owned());
        let source = self
            .resolve_runtime_address(&actual_runtime)
            .configured_instance()
            .ok()
            .and_then(|runtime| self.runtime_source_key(runtime).ok());
        if reaper.blocks(&CloseKey::new(&actual_runtime, id, source))? {
            return Ok(true);
        }
        if let Some(link) = self.conversation_links.iter().find(|link| link.id == id) {
            for segment in &link.segments {
                let runtime = &segment.runtime_instance_id;
                let source = self
                    .resolve_runtime_address(runtime)
                    .configured_instance()
                    .ok()
                    .and_then(|runtime| self.runtime_source_key(runtime).ok());
                if reaper.blocks(&CloseKey::new(
                    runtime,
                    &segment.native_conversation_id,
                    source,
                ))? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(super) fn ensure_writer_reaped(&self, runtime: &str, id: &str) -> Result<(), RuntimeError> {
        if self.conversation_reaping(runtime, id)? {
            return Err(RuntimeError::busy());
        }
        Ok(())
    }

    pub(crate) fn reap_resources(&mut self, releases: Vec<Work>) {
        self.reap_polled_resources(None, releases);
    }

    pub(super) fn reap_polled_resources(&mut self, key: Option<CloseKey>, releases: Vec<Work>) {
        if releases.is_empty() {
            return;
        }
        if !self.owner_wakers.is_empty()
            && let Some(reaper) = &mut self.execution_workers.reaper
        {
            reaper.submit(key, None, None, move || {
                for release in releases {
                    release();
                }
                CloseOutcome::Exited
            });
        } else {
            for release in releases {
                release();
            }
        }
    }

    fn apply_close_receipt(
        &mut self,
        generation: CloseGeneration,
        pending: PendingClose,
        outcome: CloseOutcome,
    ) -> Result<(), RuntimeError> {
        if matches!(outcome, CloseOutcome::Exited) {
            if let Some(key) = pending.session
                && let Some(session) = std::iter::once(&mut self.session)
                    .chain(&mut self.parked)
                    .find(|session| {
                        session.key == key && session.close_generation == Some(generation)
                    })
            {
                session.close_generation = None;
                session.history_requires_reload =
                    matches!(session.active_state, ActiveState::History(_));
            }
            self.finish_detached_reap(pending.detached_record)?;
        }
        outcome.into_result()
    }

    pub(crate) fn finish_reaps(&mut self) -> Vec<CloseReceipt> {
        let mut receipts = Vec::new();
        while let Some((generation, pending, outcome)) = self
            .execution_workers
            .reaper
            .as_mut()
            .and_then(Reaper::take)
        {
            let result = self
                .apply_close_receipt(generation, pending, outcome)
                .map_err(crate::Failure::from);
            if let Err(error) = &result {
                tracing::warn!(target: "velune_application", event = "runtime_reaping_failed", error_code = %error.code);
            }
            receipts.push((generation, result));
        }
        receipts
    }

    fn wait_for_reap_receipt(
        &mut self,
        deadline: Instant,
    ) -> Result<Option<(CloseGeneration, PendingClose, CloseOutcome)>, RuntimeError> {
        while let Some(reaper) = self
            .execution_workers
            .reaper
            .as_mut()
            .filter(|reaper| reaper.pending())
        {
            if let Some(receipt) = reaper.wait_until(deadline)? {
                return Ok(Some(receipt));
            }
        }
        Ok(None)
    }

    pub(crate) fn wait_for_reap(
        &mut self,
        deadline: Instant,
    ) -> Result<Option<CloseReceipt>, RuntimeError> {
        Ok(self
            .wait_for_reap_receipt(deadline)?
            .map(|(generation, pending, outcome)| {
                (
                    generation,
                    self.apply_close_receipt(generation, pending, outcome)
                        .map_err(crate::Failure::from),
                )
            }))
    }

    pub(super) fn wait_for_reaps(&mut self, deadline: Instant) -> Result<(), RuntimeError> {
        let mut result = Ok(());
        while let Some((generation, pending, outcome)) = self.wait_for_reap_receipt(deadline)? {
            // Protocol failures from a replaced local session stay in diagnostics.
            let replaced = matches!(outcome, CloseOutcome::Failed(_))
                && pending.session.is_some_and(|key| {
                    !std::iter::once(&self.session)
                        .chain(&self.parked)
                        .any(|session| {
                            session.key == key && session.close_generation == Some(generation)
                        })
                });
            match self.apply_close_receipt(generation, pending, outcome) {
                Err(error) if replaced => {
                    let error = crate::Failure::from(error);
                    tracing::warn!(target: "velune_application", event = "runtime_reaping_failed", error_code = %error.code);
                }
                settled => result = result.and(settled),
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_wait_timeout_keeps_the_effect_and_its_ownership() {
        let mut reaper = Reaper::start().unwrap();
        let key = CloseKey::new("fixture", "fixture:session", None);
        let (release, wait) = mpsc::channel();
        let oldest = reaper.submit(Some(key.clone()), None, None, move || {
            wait.recv().unwrap();
            CloseOutcome::Exited
        });
        assert!(reaper.wait_until(Instant::now()).is_err());
        assert!(reaper.blocks(&key).unwrap());

        let newer_key = CloseKey::new("fixture", "fixture:other", None);
        let newer = reaper.submit(Some(newer_key.clone()), None, None, || CloseOutcome::Exited);
        let (generation, _, outcome) = reaper
            .wait_until(Instant::now() + Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert!(generation == newer && matches!(outcome, CloseOutcome::Exited));
        assert!(!reaper.blocks(&newer_key).unwrap());
        assert!(reaper.blocks(&key).unwrap());

        release.send(()).unwrap();
        let (generation, _, outcome) = reaper
            .wait_until(Instant::now() + Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert!(generation == oldest && matches!(outcome, CloseOutcome::Exited));
        assert!(!reaper.blocks(&key).unwrap());
    }
}

#[cfg(test)]
mod control_tests {
    use super::*;
    use crate::conversation::InputAccess;
    use velune_agent_runtime::{
        control::{Probe, Target},
        execution::ExecutionTarget,
    };

    #[test]
    fn a_locally_closing_writer_is_not_an_external_controller() {
        let root = velune_test_support::TempRoot::new("reaping-control");
        let mut app = crate::Application::open(RuntimeOptions {
            home_directory: root.path().join("app"),
            resources_directory: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../agent-runtime/resources"),
        })
        .unwrap();
        let core = &mut app.runtime;
        let runtime = "synthetic";
        let id = "aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa";
        let target = Target {
            execution: ExecutionTarget::Local,
            os_home: None,
            agent_dir: root.dir("agent"),
            native_id: id.into(),
            probe: Probe::Codex,
        };
        core.control_observations.held_elsewhere(target.clone());
        assert_eq!(
            core.observe_control_target(runtime, id, Ok(Some(target.clone()))),
            InputAccess::ExternalController
        );

        let turn = crate::ComposedTurn {
            text: "synthetic input".into(),
            effort: None,
            permission_mode: None,
            attachments: Vec::new(),
            ignore_daily_limit: false,
        };
        let commands = [
            crate::Command::SendTurn {
                submission_id: None,
                source_runtime_id: runtime.into(),
                conversation_id: id.into(),
                target_runtime_id: runtime.into(),
                selection: None,
                turn: turn.clone(),
            },
            crate::Command::EditMessage {
                submission_id: None,
                runtime_id: runtime.into(),
                conversation_id: id.into(),
                message_id: "message".into(),
                placement: crate::conversation::EditPlacement::InPlace,
                target_runtime_id: None,
                expected_revision: None,
                selection: None,
                turn: turn.clone(),
            },
            crate::Command::EditSendQueue {
                submission_id: None,
                runtime_id: runtime.into(),
                conversation_id: id.into(),
                operation: crate::SendQueueOperation::Add {
                    source_runtime_id: runtime.into(),
                    target_runtime_id: runtime.into(),
                    selection: None,
                    turn,
                },
            },
        ];
        assert!(
            commands
                .iter()
                .all(|command| !core.user_intent_blocked(command))
        );

        let (release, closing) = mpsc::channel();
        core.execution_workers.reaper.as_mut().unwrap().submit(
            Some(CloseKey::new(runtime, id, None)),
            None,
            None,
            move || {
                closing.recv().unwrap();
                CloseOutcome::Exited
            },
        );
        // The writer still holds its lock during shutdown. Even an earlier
        // positive probe is invalid as evidence of another controller now.
        let during_close = core.observe_control_target(runtime, id, Ok(Some(target.clone())));
        let waiting = commands
            .iter()
            .all(|command| core.user_intent_blocked(command));
        release.send(()).unwrap();
        core.execution_workers
            .reaper
            .as_mut()
            .unwrap()
            .wait_until(Instant::now() + Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(during_close, InputAccess::CheckingControl);
        assert!(
            waiting,
            "all three intents wait for the local writer to close"
        );
        assert!(
            commands
                .iter()
                .all(|command| !core.user_intent_blocked(command))
        );
        assert_eq!(
            core.observe_control_target(runtime, id, Ok(Some(target))),
            InputAccess::CheckingControl
        );
    }
}
