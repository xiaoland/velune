use super::*;
use std::{
    collections::HashMap,
    sync::{Condvar, Mutex, mpsc},
    thread::JoinHandle,
    time::Instant,
};
use velune_agent_runtime::{
    LiveError,
    control::Target,
    creation::{DataRetention, Retained},
    execution::ExecutionTarget,
    work::{BackgroundTask, WorkStatus},
};
mod frozen;
mod operation;
mod owner;
use frozen::FrozenExecution;
pub(super) use operation::LiveOperation;
pub(crate) use velune_application_api::ExecutionCommandKind;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ExecutionTicket {
    command: u64,
    pub(super) session: session::SessionKey,
}

pub(super) struct ExecutionCommand {
    id: u64,
    dispatching: bool,
    kind: ExecutionCommandKind,
    operation_id: Option<String>,
    session: Option<session::SessionKey>,
    started: Option<ExecutionTicket>,
    continuation: Option<ExecutionTicket>,
}

#[derive(Default)]
pub(crate) enum ExecutionSuccess {
    #[default]
    Completed,
    Submitted(Option<String>),
    Continuation(Box<crate::SnapshotResult>),
    EditedFork {
        runtime_id: String,
        conversation_id: String,
        submitted: Option<String>,
    },
    Cohub {
        conversation_id: String,
        submitted: Option<String>,
        receipt: Option<crate::SubmissionReceipt>,
    },
    AcpConfig(Vec<crate::AcpConfigOption>),
}

impl ExecutionSuccess {
    pub(crate) fn submission_failure(&self) -> Option<RuntimeError> {
        match self {
            Self::Continuation(result) => result
                .continuation
                .as_ref()?
                .input_failure()
                .map(RuntimeError::from),
            _ => None,
        }
    }
}

pub(super) fn retired_submission() -> RuntimeError {
    RuntimeError::operation_indeterminate("原运行时连接已关闭，未取得输入回执")
}

pub(super) fn submission_id() -> Result<String, RuntimeError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| RuntimeError::invalid("无法生成发送操作标识"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let bytes = u128::from_be_bytes(bytes);
    Ok(format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        bytes >> 96,
        (bytes >> 80) & 0xffff,
        (bytes >> 64) & 0xffff,
        (bytes >> 48) & 0xffff,
        bytes & 0xffff_ffff_ffff,
    ))
}

impl ExecutionCommand {
    pub(super) fn started_ticket(&self) -> Option<ExecutionTicket> {
        self.started
    }
}

pub(crate) struct ExecutionReplyAddress {
    session: session::SessionKey,
    source: ReplySource,
}

enum ReplySource {
    Observed(runtime_source::RuntimeSourceKey),
    Starting(Box<runtime_source::ExecutionIdentity>),
}

impl ReplySource {
    fn is_current(&self, core: &CoreRuntime) -> bool {
        match self {
            Self::Observed(source) => source.is_current(core),
            Self::Starting(source) => source.is_current(core),
        }
    }

    fn runtime_id(&self) -> &str {
        match self {
            Self::Observed(source) => source.runtime_id(),
            Self::Starting(source) => &source.runtime.id,
        }
    }
}

impl ExecutionReplyAddress {
    pub(crate) fn belongs_to(&self, ticket: ExecutionTicket) -> bool {
        self.session == ticket.session
    }
}

const WORKERS: usize = 4;
const PER_LOCATION: usize = 2;

type Operation = Box<dyn FnOnce(&mut ActiveState) -> OperationOutcome + Send>;

/// Exactly one result is delivered. Cancellation acceptance and resource
/// retirement remain observable even when a subsequent step fails.
pub(super) struct OperationOutcome {
    pub(super) result: Result<OperationCompletion, RuntimeError>,
    cancellation_accepted: bool,
    pub(super) cleanup: bool,
    pub(super) reaped: Option<reaping::CloseOutcome>,
}

pub(super) enum OperationCompletion {
    Done,
    Created {
        prepared_resources: Option<runtime_execution::RemoteResourcesKey>,
        resolved_runtime: RuntimeInstance,
    },
    Edit(Box<editing::EditCompletion>),
    Delete(editing::DeletionCompletion),
    Handoff(Box<continuation_io::HandoffIoResult>),
    Claude(Box<claude_submission::ClaudeSubmission>),
    PiEdit(editing::PiEditIoValue),
}

impl From<Result<(), RuntimeError>> for OperationOutcome {
    fn from(result: Result<(), RuntimeError>) -> Self {
        Self::completed(result.map(|()| OperationCompletion::Done))
    }
}

impl OperationOutcome {
    pub(super) fn completed(result: Result<OperationCompletion, RuntimeError>) -> Self {
        Self {
            result,
            cancellation_accepted: false,
            cleanup: false,
            reaped: None,
        }
    }

    pub(super) fn after_cancellation(result: Result<(), RuntimeError>) -> Self {
        Self {
            cancellation_accepted: true,
            ..result.into()
        }
    }

    pub(super) fn after_creation(
        prepared_resources: Option<runtime_execution::RemoteResourcesKey>,
        resolved_runtime: RuntimeInstance,
    ) -> Self {
        Self::completed(Ok(OperationCompletion::Created {
            prepared_resources,
            resolved_runtime,
        }))
    }

    pub(super) fn edited(result: Result<editing::EditCompletion, RuntimeError>) -> Self {
        Self::completed(result.map(|edit| OperationCompletion::Edit(Box::new(edit))))
    }
}

pub(super) struct ExecutionWorkers {
    waker: Option<std::task::Waker>,
    sender: Option<mpsc::SyncSender<Job>>,
    locations: Arc<Mutex<HashMap<String, usize>>>,
    workers: Vec<JoinHandle<()>>,
    pub(super) reaper: Option<reaping::Reaper>,
}

struct Lease {
    locations: Arc<Mutex<HashMap<String, usize>>>,
    target_key: String,
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut locations = self
            .locations
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(count) = locations.get_mut(&self.target_key) {
            *count -= 1;
            if *count == 0 {
                locations.remove(&self.target_key);
            }
        }
    }
}

struct Job {
    state: ActiveState,
    operation: Operation,
    completion: Arc<Completion>,
    lease: Option<Lease>,
    owned_control: Option<Target>,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
    queued: Instant,
    name: &'static str,
    close_generation: Option<reaping::CloseGeneration>,
    _completion_guard: CompletionGuard,
}

struct Completed {
    state: Option<ActiveState>,
    outcome: OperationOutcome,
    owned_control: Option<Target>,
    _lease: Option<Lease>,
    close_generation: Option<reaping::CloseGeneration>,
}

#[derive(Default)]
struct Completion {
    waker: Option<std::task::Waker>,
    state: Mutex<CompletionState>,
    changed: Condvar,
}

#[derive(Default)]
struct CompletionState {
    completed: Option<Completed>,
    abandoned: bool,
    failed: bool,
}

struct CompletionGuard(Arc<Completion>);
impl Drop for CompletionGuard {
    fn drop(&mut self) {
        let mut slot = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        slot.failed = true;
        self.0.changed.notify_one();
        drop(slot);
        if let Some(waker) = &self.0.waker {
            waker.wake_by_ref();
        }
    }
}

pub(super) struct PendingExecution {
    view: FrozenExecution,
    completion: Arc<Completion>,
    name: &'static str,
    ticket: ExecutionTicket,
    owned_control: Option<Target>,
    initialization: Option<runtime_source::ExecutionIdentity>,
    close_generation: Option<reaping::CloseGeneration>,
}

impl Job {
    fn run(mut self) {
        tracing::debug!(target: "velune_application", event = "runtime_operation", phase = "execution_queue", operation = self.name, elapsed_ms = self.queued.elapsed().as_millis() as u64);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (self.operation)(&mut self.state)
        }));
        let owned_control = self.owned_control.as_ref().filter(|target| {
            matches!(&self.state, ActiveState::Native(native) if native.owns_control(target))
        }).cloned();
        let (state, outcome) = match result {
            Ok(outcome) => (Some(self.state), outcome),
            Err(_) => {
                drop(self.state);
                (
                    None,
                    OperationOutcome::from(Err(RuntimeError::operation_indeterminate(
                        "运行时操作异常终止",
                    ))),
                )
            }
        };
        let completed = Completed {
            state,
            outcome,
            owned_control,
            _lease: self.lease,
            close_generation: self.close_generation,
        };
        let mut slot = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if slot.abandoned {
            drop(slot);
            drop(completed);
            return;
        }
        slot.completed = Some(completed);
        self.completion.changed.notify_all();
        if let Some(waker) = &self.completion.waker {
            waker.wake_by_ref();
        }
        if self.close_generation.is_some() {
            // A reaper job transfers only its final projection back. Keep the
            // worker available even while the owner is collecting exit receipts.
            return;
        }
        while !slot.abandoned && slot.completed.is_some() {
            slot = self
                .completion
                .changed
                .wait(slot)
                .unwrap_or_else(|error| error.into_inner());
        }
        let abandoned = slot.completed.take();
        drop(slot);
        drop(abandoned);
    }
}

impl ExecutionWorkers {
    pub(super) fn set_waker(&mut self, waker: Option<std::task::Waker>) {
        if let Some(reaper) = &mut self.reaper {
            reaper.set_waker(waker.clone());
        }
        self.waker = waker;
    }

    pub(super) fn start() -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::sync_channel::<Job>(WORKERS);
        let receiver = Arc::new(Mutex::new(receiver));
        let mut pool = Self {
            waker: None,
            sender: Some(sender),
            locations: Arc::new(Mutex::new(HashMap::new())),
            workers: Vec::new(),
            reaper: Some(reaping::Reaper::start()?),
        };
        for index in 0..WORKERS {
            let receiver = receiver.clone();
            pool.workers.push(
                std::thread::Builder::new()
                    .name(format!("velune-execution-{index}"))
                    .spawn(move || {
                        loop {
                            let job = receiver
                                .lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .recv();
                            let Ok(job) = job else { break };
                            let dispatch = job.dispatch.clone();
                            let span = job.span.clone();
                            tracing::dispatcher::with_default(&dispatch, || {
                                let _entered = span.enter();
                                job.run();
                            });
                        }
                    })?,
            );
        }
        Ok(pool)
    }

    pub(super) fn shutdown(&mut self) {
        self.sender.take();
        for worker in self.workers.drain(..) {
            if worker.join().is_err() {
                tracing::error!(target: "velune_application", event = "execution_worker_panicked");
            }
        }
        self.reaper.take();
    }

    #[allow(
        clippy::result_large_err,
        reason = "Failed enqueue returns ownership of the original live state for recovery"
    )]
    pub(super) fn submit(
        &self,
        state: ActiveState,
        target: impl Into<Option<ExecutionTarget>>,
        ticket: ExecutionTicket,
        owned_control: Option<Target>,
        name: &'static str,
        operation: impl FnOnce(&mut ActiveState) -> OperationOutcome + Send + 'static,
    ) -> Result<PendingExecution, (ActiveState, RuntimeError)> {
        let Some(sender) = &self.sender else {
            return Err((
                state,
                RuntimeError::invalid("运行时执行端已关闭；操作尚未开始"),
            ));
        };
        let target = target.into();
        let cleanup = target.is_none();
        let close_generation = self
            .reaper
            .as_ref()
            .filter(|_| cleanup)
            .map(reaping::Reaper::next_generation);
        let lease = if let Some(target) = target {
            let target_key = target.target_identity_key();
            let mut locations = self
                .locations
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if locations.values().sum::<usize>() >= WORKERS
                || locations.get(&target_key).copied().unwrap_or_default() >= PER_LOCATION
            {
                return Err((
                    state,
                    RuntimeError::invalid("运行时执行名额繁忙；操作尚未开始"),
                ));
            }
            *locations.entry(target_key.clone()).or_default() += 1;
            drop(locations);
            Some(Lease {
                locations: self.locations.clone(),
                target_key,
            })
        } else {
            None
        };
        let view = match FrozenExecution::capture(&state, cleanup) {
            Ok(view) => view,
            Err(error) => return Err((state, error)),
        };
        let completion = Arc::new(Completion {
            waker: self.waker.clone(),
            ..Default::default()
        });
        let job = Job {
            state,
            operation: Box::new(operation),
            completion: completion.clone(),
            lease,
            owned_control: owned_control.clone(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::current(),
            queued: Instant::now(),
            name,
            close_generation,
            _completion_guard: CompletionGuard(completion.clone()),
        };
        if cleanup {
            let Some(reaper) = &self.reaper else {
                return Err((job.state, RuntimeError::invalid("运行时回收端已关闭")));
            };
            reaper.enqueue(Box::new(move || {
                let dispatch = job.dispatch.clone();
                let span = job.span.clone();
                tracing::dispatcher::with_default(&dispatch, || span.in_scope(|| job.run()));
            }));
            return Ok(PendingExecution {
                view,
                completion,
                name,
                ticket,
                owned_control,
                initialization: None,
                close_generation,
            });
        }
        match sender.try_send(job) {
            Ok(()) => Ok(PendingExecution {
                view,
                completion,
                name,
                ticket,
                owned_control,
                initialization: None,
                close_generation,
            }),
            Err(error) => {
                let job = match error {
                    mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job) => job,
                };
                Err((
                    job.state,
                    RuntimeError::invalid("运行时执行队列不可用；操作尚未开始"),
                ))
            }
        }
    }
}

impl Drop for ExecutionWorkers {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl PendingExecution {
    pub(super) fn is_cancel(&self) -> bool {
        self.name == LiveOperation::Cancel.diagnostic_name()
    }

    pub(super) fn is_reaping(&self) -> bool {
        self.close_generation.is_some()
    }

    pub(super) fn wait_for_reap(&self, deadline: Instant) -> Result<(), RuntimeError> {
        let slot = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let (_slot, timeout) = self
            .completion
            .changed
            .wait_timeout_while(
                slot,
                deadline.saturating_duration_since(Instant::now()),
                |slot| slot.completed.is_none() && !slot.failed,
            )
            .unwrap_or_else(|error| error.into_inner());
        if timeout.timed_out() {
            return Err(RuntimeError::operation_indeterminate(
                "关闭窗口已到，运行时仍在收尾",
            ));
        }
        Ok(())
    }

    pub(super) fn mark_initialization(&mut self, source: runtime_source::ExecutionIdentity) {
        self.initialization = Some(source);
    }
    pub(super) fn initialization_source(&self) -> Option<&runtime_source::ExecutionIdentity> {
        self.initialization.as_ref()
    }
    pub(super) fn discard_changed_initialization(&self) -> (ExecutionTicket, RuntimeError) {
        let completed = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let created = completed.completed.as_ref().is_some_and(|result| {
            matches!(
                result.outcome.result,
                Ok(OperationCompletion::Created { .. })
            )
        });
        drop(completed);
        self.abandon();
        let error = if created {
            RuntimeError::operation_completed("会话已创建，但原请求的运行时来源已改变")
        } else {
            RuntimeError::operation_indeterminate(
                "创建期间运行时来源已改变；请先查看原运行时，不要重复创建",
            )
        };
        (self.ticket, error)
    }

    pub(super) fn live(&self) -> &dyn LiveConversation {
        &self.view
    }

    pub(super) fn owns_control(&self, target: &Target) -> bool {
        let slot = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(completed) = &slot.completed {
            completed.owned_control.as_ref() == Some(target)
        } else {
            !slot.failed && !slot.abandoned && self.owned_control.as_ref() == Some(target)
        }
    }

    pub(super) fn abandon(&self) {
        let mut slot = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        slot.abandoned = true;
        self.completion.changed.notify_one();
    }

    pub(super) fn abandoned_cleanup_complete(&self) -> bool {
        let slot = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        slot.abandoned && slot.failed
    }

    pub(super) fn complete(&mut self) -> Option<(ExecutionTicket, ActiveState, OperationOutcome)> {
        let mut slot = self
            .completion
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let completed = slot.completed.take();
        let failed = slot.failed;
        drop(slot);
        let Some(completed) = completed else {
            return failed.then(|| {
                (
                    self.ticket,
                    self.view.take_failed_history(),
                    OperationOutcome {
                        cleanup: true,
                        ..OperationOutcome::from(Err(RuntimeError::operation_indeterminate(
                            "运行时执行者未返回确认",
                        )))
                    },
                )
            });
        };
        self.completion.changed.notify_one();
        if completed.close_generation != self.close_generation {
            return None;
        }
        tracing::debug!(target: "velune_application", event = "runtime_operation", phase = "execution_complete", operation = self.name);
        let mut outcome = completed.outcome;
        outcome.cleanup |= self.is_reaping() || completed.state.is_none();
        let state = match completed.state {
            Some(ActiveState::Empty) if outcome.cleanup => self.view.take_history(),
            Some(state) => state,
            None => self.view.take_failed_history(),
        };
        Some((self.ticket, state, outcome))
    }
}

impl Drop for PendingExecution {
    fn drop(&mut self) {
        self.abandon();
    }
}

#[cfg(test)]
mod tests;
