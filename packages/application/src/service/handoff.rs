use super::*;
use sha2::{Digest, Sha256};
use velune_agent_runtime::creation::DataRetention;
use velune_application_api::FailureClass;

mod summary_start;

mod prepared_sends;
mod queued;
mod requirements;

use prepared_sends::PreparedSends;
use requirements::RequirementReads;
pub(super) use requirements::{
    HandoffRequirementFacts, HandoffRequirementsRequest, read_handoff_requirement_facts,
};
#[cfg(test)]
mod tests;

pub(super) struct BeginHandoffSummaryRequest {
    pub(super) source_runtime_id: String,
    pub(super) conversation_id: String,
    pub(super) target_runtime_id: String,
    pub(super) summary_model: Option<velune_application_api::ModelSelection>,
    pub(super) effort: Option<String>,
    pub(super) remote: bool,
    pub(super) reply: CommandReply,
    pub(super) completion: mpsc::Sender<Job>,
}

pub(super) struct PreparedHandoffSummary {
    pub(super) text: String,
    pub(super) source_fingerprint: String,
    pub(super) source_turn_id: String,
}

struct HandoffSummaryWork {
    started_at: Instant,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
    queued: Option<QueuedHandoffBinding>,
    source_anchor: Option<Option<String>>,
    requirement_id: String,
    source_runtime_id: String,
    conversation_id: String,
    target_runtime_id: String,
    status: velune_application_api::HandoffSummaryStatus,
    session: Option<velune_agent_runtime::native::NativeSession>,
    summary: Option<Arc<Retained<PreparedHandoffSummary>>>,
    prepared_token: Option<String>,
    bound_request_digest: Option<String>,
    delivery_accepted: bool,
    send_pending: bool,
    source: crate::local::handoff_summary::HandoffRequirementSource,
    facts: Arc<Retained<HandoffRequirementFacts>>,
    summary_model: Option<velune_application_api::ModelSelection>,
    effort: Option<String>,
    cancel_requested: bool,
    expires: Option<Instant>,
}

impl HandoffSummaryWork {
    fn is_retained(&self, now: Instant) -> bool {
        self.expires.is_none_or(|expires| now < expires)
            || self.send_pending
            || (self.queued.is_some() && !self.delivery_accepted)
    }

    fn fail(&mut self, work_id: &str, phase: &str, code: String, detail: String) {
        tracing::dispatcher::with_default(&self.dispatch, || {
            self.span.in_scope(|| {
                tracing::warn!(
                    target: "velune_application",
                    event = "handoff_summary_failed",
                    work_id,
                    conversation_id = %self.conversation_id,
                    native_id = %self.source.native_id,
                    phase,
                    error_code = %code,
                    detail = %detail,
                    elapsed_ms = self.started_at.elapsed().as_millis() as u64
                );
            });
        });
        self.status = velune_application_api::HandoffSummaryStatus::Failed { code, detail };
        self.expires = Some(Instant::now() + HANDOFF_RESULT_RETENTION);
    }
}

const HANDOFF_RESULT_RETENTION: Duration = Duration::from_secs(600);
const HANDOFF_CANCELLED_RETENTION: Duration = Duration::from_secs(30);

struct QueuedHandoffBinding {
    queued_message_id: String,
    view: ClientViewId,
    cancellation: ProbeCancellation,
    accepted_execution_id: Option<String>,
}

fn revoke_prepared_handoff(work: &mut HandoffSummaryWork, now: Instant) -> bool {
    if work.delivery_accepted
        || work.send_pending
        || !matches!(
            work.status,
            velune_application_api::HandoffSummaryStatus::Ready { .. }
        )
    {
        return false;
    }
    work.summary = None;
    work.prepared_token = None;
    work.status = velune_application_api::HandoffSummaryStatus::Cancelled;
    work.expires = Some(now + HANDOFF_CANCELLED_RETENTION);
    true
}

fn cancel_late_handoff_result(work: &mut HandoffSummaryWork, now: Instant) -> bool {
    if !work.cancel_requested || work.delivery_accepted {
        return false;
    }
    work.cancel_requested = false;
    work.summary = None;
    work.prepared_token = None;
    work.status = velune_application_api::HandoffSummaryStatus::Cancelled;
    work.expires = Some(now + HANDOFF_CANCELLED_RETENTION);
    true
}

fn active_handoff_summary_ids(
    pending_starts: &BTreeMap<u64, String>,
    works: &BTreeMap<String, HandoffSummaryWork>,
) -> std::collections::BTreeSet<String> {
    let mut active = pending_starts
        .values()
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    active.extend(
        works
            .iter()
            .filter(|(_, work)| {
                work.send_pending
                    || matches!(
                        work.status,
                        velune_application_api::HandoffSummaryStatus::Running
                            | velune_application_api::HandoffSummaryStatus::Cancelling
                    )
            })
            .map(|(work_id, _)| work_id.clone()),
    );
    active
}

fn settle_terminal_handoff_artifact(
    registry: &mut crate::local::handoff_summary::ForkRegistry,
    session: &velune_agent_runtime::native::NativeSession,
    work_id: &str,
    expected_source_native_id: &str,
) -> Result<(), String> {
    let Some(artifact) = session
        .handoff_summary_artifact(work_id)
        .map_err(|error| error.to_string())?
    else {
        return Err("terminal summary work has no artifact receipt".into());
    };
    if artifact.source_native_id != expected_source_native_id
        || artifact.marker != format!("velune_handoff_summary:{work_id}")
    {
        return Err("terminal summary artifact identity does not match its registry record".into());
    }
    match artifact.state {
        velune_agent_runtime::native::HandoffSummaryArtifactState::NotCreated
        | velune_agent_runtime::native::HandoffSummaryArtifactState::Archived => {
            registry.finish(work_id).map_err(|error| error.to_string())
        }
        velune_agent_runtime::native::HandoffSummaryArtifactState::MayExist => registry
            .observe_temporary_artifact(
                work_id,
                artifact.temporary_thread_id.as_deref(),
                artifact.temporary_fingerprint.as_deref(),
            )
            .map_err(|error| error.to_string()),
    }
}

pub(super) struct HandoffState {
    requirements: RequirementReads,
    summary_works: BTreeMap<String, HandoffSummaryWork>,
    waiting_summary_starts: std::collections::VecDeque<(String, HistoryJob)>,
    pending_summary_starts: BTreeMap<u64, String>,
    prepared_sends: PreparedSends,
    pending_recoveries: BTreeMap<u64, String>,
    attempted_recoveries: std::collections::BTreeSet<String>,
}

impl HandoffState {
    pub(super) fn new() -> Self {
        Self {
            requirements: RequirementReads::default(),
            summary_works: BTreeMap::new(),
            waiting_summary_starts: Default::default(),
            pending_summary_starts: BTreeMap::new(),
            prepared_sends: PreparedSends::default(),
            pending_recoveries: BTreeMap::new(),
            attempted_recoveries: Default::default(),
        }
    }
}

impl Owner {
    pub(super) fn active_handoff_ids(&self) -> std::collections::BTreeSet<String> {
        active_handoff_summary_ids(
            &self.handoff.pending_summary_starts,
            &self.handoff.summary_works,
        )
    }

    pub(super) fn shutdown_handoff_title(&self, id: &str) -> Option<String> {
        let work = self.handoff.summary_works.get(id)?;
        self.application
            .runtime
            .shutdown_history_title(&work.source_runtime_id, &work.conversation_id)
    }

    fn active_handoff_count(&self) -> usize {
        self.active_handoff_ids().len()
    }

    pub(super) fn sync_handoff_compaction_events(&mut self) {
        use crate::local::handoff_events::{HandoffCompactionEvent, HandoffCompactionState};
        use velune_application_api::HandoffSummaryStatus as Status;
        let mut works: Vec<_> = self.handoff.summary_works.iter().collect();
        works.sort_by_key(|(_, work)| work.started_at);
        self.application.runtime.replace_handoff_compaction_events(
            works
                .into_iter()
                .filter(|(_, work)| !work.delivery_accepted)
                .map(|(id, work)| HandoffCompactionEvent {
                    work_id: id.clone(),
                    conversation_id: work.conversation_id.clone(),
                    physical_runtime_id: work.source.physical_runtime_id.clone(),
                    physical_native_id: work.source.native_id.clone(),
                    source_anchor: work.source_anchor.clone(),
                    state: match &work.status {
                        Status::Running => HandoffCompactionState::Running,
                        Status::Cancelling => HandoffCompactionState::Cancelling,
                        Status::Ready { .. } => HandoffCompactionState::Ready,
                        Status::Failed { code, detail } => HandoffCompactionState::Failed {
                            code: code.clone(),
                            detail: detail.clone(),
                        },
                        Status::Cancelled => HandoffCompactionState::Cancelled,
                    },
                })
                .collect(),
        );
    }

    pub(super) fn read_handoff_summary(
        &mut self,
        work_id: String,
        remote: bool,
        reply: CommandReply,
    ) {
        if remote {
            let failure = Failure::new(
                FailureClass::Unsupported,
                "当前远程控制连接尚不支持摘要接续",
            )
            .with_code("portable_summary_unsupported_remote");
            let _ = reply.send(Err(failure));
            return;
        }
        let status = self
            .handoff
            .summary_works
            .get(&work_id)
            .filter(|work| work.is_retained(Instant::now()))
            .map(|work| work.status.clone())
            .unwrap_or_else(|| velune_application_api::HandoffSummaryStatus::Failed {
                code: "summary_expired".into(),
                detail: "摘要准备已过期，请重新检查来源并再次准备".into(),
            });
        let _ = reply.send(self.response_for(remote, Response::ReadHandoffSummary(status)));
    }

    pub(super) fn cancel_handoff_summary(
        &mut self,
        work_id: String,
        remote: bool,
        reply: CommandReply,
    ) {
        use velune_application_api::HandoffSummaryStatus;
        if remote {
            let failure = Failure::new(
                FailureClass::Unsupported,
                "当前远程控制连接尚不支持摘要接续",
            )
            .with_code("portable_summary_unsupported_remote");
            let _ = reply.send(Err(failure));
            return;
        }
        let accepted = self
            .handoff
            .summary_works
            .get(&work_id)
            .filter(|work| work.delivery_accepted)
            .and_then(|work| {
                work.queued.as_ref().map(|binding| {
                    (
                        work.conversation_id.clone(),
                        work.target_runtime_id.clone(),
                        binding.view.clone(),
                        binding.accepted_execution_id.clone(),
                    )
                })
            });
        if let Some((conversation_id, target_runtime_id, view, execution_id)) = accepted {
            use crate::local::execution_workers::ExecutionCommandKind;
            if let Err(error) = self
                .application
                .runtime
                .begin_execution_command(ExecutionCommandKind::Cancel)
            {
                let _ = reply.send(Err(Failure::from(error)));
                return;
            }
            self.application
                .runtime
                .pause_queued_conversation(&conversation_id);
            let result = self
                .with_view(&view, false, |application| {
                    application.runtime.serve_live_control(
                        Focus::Conversation(conversation_id.clone()),
                        |core| {
                            core.cancel_accepted_queued_handoff(
                                &conversation_id,
                                &target_runtime_id,
                                execution_id.as_deref(),
                            )
                        },
                    )
                })
                .map_err(Failure::from);
            if let Some(ticket) = self.application.runtime.finish_execution_command() {
                self.execution_replies
                    .register_handoff_cancellation(ticket, result.err(), reply);
            } else {
                let _ = reply.send(result.and_then(|()| self.handoff_cancelled_response()));
            }
            return;
        }
        let Some(work) = self.handoff.summary_works.get_mut(&work_id) else {
            let _ = reply.send(self.response_for(
                remote,
                Response::CancelHandoffSummary(HandoffSummaryStatus::Cancelled),
            ));
            return;
        };
        if work.delivery_accepted {
            let failure = Failure::new(
                FailureClass::Unavailable,
                "接续请求已提交；请使用普通会话停止操作管理目标执行",
            )
            .with_code("handoff_already_delivered");
            let _ = reply.send(Err(failure));
            return;
        }
        match work.status {
            HandoffSummaryStatus::Running | HandoffSummaryStatus::Cancelling => {
                work.cancel_requested = true;
                if let Some(mut session) = work.session.take() {
                    if let Err(error) = settle_terminal_handoff_artifact(
                        &mut self.application.runtime.handoff_forks,
                        &session,
                        &work_id,
                        &work.source.native_id,
                    ) {
                        tracing::warn!(target:"velune_application",event="handoff_cancel_receipt_pending",work_id=%work_id,detail=%error);
                    }
                    work.status = match session.shutdown() {
                        Ok(()) => HandoffSummaryStatus::Cancelled,
                        Err(error) => HandoffSummaryStatus::Failed {
                            code: error.code().to_owned(),
                            detail: error.to_string(),
                        },
                    };
                } else {
                    self.handoff
                        .waiting_summary_starts
                        .retain(|(id, _)| id != &work_id);
                    work.status = HandoffSummaryStatus::Cancelled;
                }
                work.expires = Some(Instant::now() + HANDOFF_CANCELLED_RETENTION);
            }
            HandoffSummaryStatus::Ready { .. } if work.send_pending => {
                work.cancel_requested = true;
                if work.queued.is_some() {
                    self.application
                        .runtime
                        .pause_queued_conversation(&work.conversation_id);
                }
            }
            HandoffSummaryStatus::Ready { .. } => {
                let _ = revoke_prepared_handoff(work, Instant::now());
            }
            HandoffSummaryStatus::Cancelled => {
                work.expires = Some(Instant::now() + HANDOFF_CANCELLED_RETENTION);
            }
            HandoffSummaryStatus::Failed { .. } => {}
        }
        let status = work.status.clone();
        self.dispatch_handoff_summary_starts();
        let _ = reply.send(self.response_for(remote, Response::CancelHandoffSummary(status)));
    }

    pub(super) fn handoff_cancelled_response(&mut self) -> Result<ApplicationReply, Failure> {
        self.response_for(
            false,
            Response::CancelHandoffSummary(velune_application_api::HandoffSummaryStatus::Cancelled),
        )
    }

    pub(super) fn handoff_deadline(&self) -> Option<Instant> {
        self.handoff
            .summary_works
            .values()
            .flat_map(|work| {
                let expires = (!work.send_pending
                    && (work.queued.is_none() || work.delivery_accepted))
                    .then_some(work.expires)
                    .flatten();
                expires.into_iter().chain(
                    work.session
                        .as_ref()
                        .and_then(|session| session.next_poll_deadline()),
                )
            })
            .min()
    }

    pub(super) fn advance_handoff_summaries(&mut self) {
        use velune_application_api::HandoffSummaryStatus as Status;
        let now = Instant::now();
        let active = self.active_handoff_count();
        let waker = self.waker(crate::local::OwnerEvent::Handoff);
        self.handoff
            .summary_works
            .retain(|_, work| work.is_retained(now));
        for (work_id, work) in &mut self.handoff.summary_works {
            let Some(session) = &mut work.session else {
                continue;
            };
            if !matches!(work.status, Status::Running | Status::Cancelling) {
                continue;
            }
            session.register_waker(&waker);
            let poll_error = session.poll().err();
            let native_status = session.handoff_summary_status(work_id);
            let status = match (poll_error, native_status) {
                (None, Ok(status)) => status,
                (Some(_), Ok(status))
                    if matches!(
                        status.as_deref(),
                        Some(
                            velune_agent_runtime::native::HandoffSummaryStatus::Ready { .. }
                                | velune_agent_runtime::native::HandoffSummaryStatus::Failed { .. }
                        )
                    ) =>
                {
                    status
                }
                (Some(error), _) | (None, Err(error)) => {
                    if let Err(receipt_error) = settle_terminal_handoff_artifact(
                        &mut self.application.runtime.handoff_forks,
                        session,
                        work_id,
                        &work.source.native_id,
                    ) {
                        tracing::warn!(target: "velune_application", event = "handoff_fork_terminal_receipt_failed", work_id = %work_id, detail = %receipt_error);
                    }
                    let _ = session.shutdown();
                    work.session = None;
                    work.fail(
                        work_id,
                        "poll_native_session",
                        error.code().to_owned(),
                        error.to_string(),
                    );
                    continue;
                }
            };
            let Some(status) = status else {
                let _ = session.shutdown();
                work.session = None;
                work.fail(
                    work_id,
                    "poll_native_session",
                    "summary_status_missing".into(),
                    "摘要任务状态已失效，请重新准备".into(),
                );
                continue;
            };
            let (status, retention) = status.into_parts();
            match status {
                velune_agent_runtime::native::HandoffSummaryStatus::Running {
                    phase,
                    temporary_thread_id,
                    temporary_fingerprint,
                    ..
                } => {
                    if let Some(temporary_thread_id) = temporary_thread_id
                        && let Err(error) =
                            self.application.runtime.handoff_forks.observe_temporary(
                                work_id,
                                &temporary_thread_id,
                                temporary_fingerprint.as_deref(),
                            )
                    {
                        tracing::warn!(target: "velune_application", event = "handoff_fork_registry_update_failed", work_id = %work_id, detail = %error);
                    }
                    work.status =
                        if phase == velune_agent_runtime::native::HandoffSummaryPhase::Cancelling {
                            Status::Cancelling
                        } else {
                            Status::Running
                        };
                }
                velune_agent_runtime::native::HandoffSummaryStatus::Ready {
                    summary,
                    source_fingerprint,
                    source_turn_id,
                    cleanup_state,
                    temporary_thread_id,
                    temporary_fingerprint,
                    ..
                } => {
                    if cleanup_state
                        == velune_agent_runtime::native::HandoffSummaryCleanupState::Archived
                    {
                        if let Err(error) = self.application.runtime.handoff_forks.finish(work_id) {
                            tracing::warn!(target: "velune_application", event = "handoff_fork_registry_finish_failed", work_id = %work_id, detail = %error);
                        }
                    } else if let Err(error) =
                        self.application.runtime.handoff_forks.observe_temporary(
                            work_id,
                            &temporary_thread_id,
                            Some(&temporary_fingerprint),
                        )
                    {
                        tracing::warn!(target: "velune_application", event = "handoff_fork_registry_update_failed", work_id = %work_id, detail = %error);
                    }
                    if work.cancel_requested && !work.delivery_accepted {
                        work.cancel_requested = false;
                        work.summary = None;
                        work.prepared_token = None;
                        work.status = Status::Cancelled;
                        work.expires = Some(now + HANDOFF_CANCELLED_RETENTION);
                        let _ = session.shutdown();
                        work.session = None;
                        continue;
                    }
                    let token = crate::new_record_key();
                    work.summary = Some(Arc::new(Retained::from_parts(
                        PreparedHandoffSummary {
                            text: summary,
                            source_fingerprint,
                            source_turn_id,
                        },
                        retention,
                    )));
                    work.prepared_token = Some(token.clone());
                    work.bound_request_digest = None;
                    work.delivery_accepted = false;
                    work.status = Status::Ready {
                        prepared_token: token,
                    };
                    work.expires = Some(now + HANDOFF_RESULT_RETENTION);
                    let _ = session.shutdown();
                    work.session = None;
                }
                velune_agent_runtime::native::HandoffSummaryStatus::Failed { code, detail } => {
                    if let Err(error) = settle_terminal_handoff_artifact(
                        &mut self.application.runtime.handoff_forks,
                        session,
                        work_id,
                        &work.source.native_id,
                    ) {
                        tracing::warn!(target: "velune_application", event = "handoff_fork_terminal_receipt_failed", work_id = %work_id, detail = %error);
                    }
                    let _ = session.shutdown();
                    work.session = None;
                    work.fail(work_id, "native_summary", code, detail);
                }
                velune_agent_runtime::native::HandoffSummaryStatus::Cancelled => {
                    if let Err(error) = settle_terminal_handoff_artifact(
                        &mut self.application.runtime.handoff_forks,
                        session,
                        work_id,
                        &work.source.native_id,
                    ) {
                        tracing::warn!(target: "velune_application", event = "handoff_fork_terminal_receipt_failed", work_id = %work_id, detail = %error);
                    }
                    work.status = Status::Cancelled;
                    work.expires = Some(now + HANDOFF_CANCELLED_RETENTION);
                    let _ = session.shutdown();
                    work.session = None;
                }
            }
        }
        if self.active_handoff_count() < active {
            self.signal(crate::local::OwnerEvent::ForkRecovery);
        }
        self.dispatch_handoff_summary_starts();
    }

    pub(super) fn schedule_handoff_fork_recovery(&mut self) -> Option<Instant> {
        if self.handoff.pending_recoveries.len() >= 2 {
            return None;
        }
        let now = Instant::now();
        let plans = match self.application.runtime.handoff_forks.recovery_plans() {
            Ok(plans) => plans,
            Err(error) => {
                tracing::warn!(target: "velune_application", event = "handoff_fork_recovery_unavailable", detail = %error);
                return None;
            }
        };
        let active_work_ids = active_handoff_summary_ids(
            &self.handoff.pending_summary_starts,
            &self.handoff.summary_works,
        );
        for plan in plans {
            if self
                .handoff
                .pending_recoveries
                .values()
                .any(|id| id == &plan.work_id)
                || self.handoff.attempted_recoveries.contains(&plan.work_id)
                || active_work_ids.contains(&plan.work_id)
            {
                continue;
            }
            let history = self
                .application
                .runtime
                .serve(Focus::None, Login::Allows, |core| {
                    core.handoff_recovery_history(&plan.source_runtime_id, &plan.source_home)
                });
            let history = match history {
                Ok(Some(history)) => history,
                Ok(None) => {
                    self.handoff.attempted_recoveries.insert(plan.work_id);
                    continue;
                }
                Err(error) => {
                    tracing::warn!(target: "velune_application", event = "handoff_fork_recovery_config_unavailable", work_id = %plan.work_id, detail = %error);
                    self.handoff.attempted_recoveries.insert(plan.work_id);
                    continue;
                }
            };
            let mut id = self.sequence.wrapping_add(1);
            if id == 0 {
                id = 1;
            }
            self.sequence = id;
            let job = HistoryJob {
                completion: self.owner_sender.clone(),
                id,
                work: HistoryWork::RecoverHandoffFork {
                    history,
                    source_native_id: plan.source_native_id,
                    work_id: plan.work_id.clone(),
                    temporary_thread_id: plan.temporary_thread_id,
                    temporary_fingerprint: plan.temporary_fingerprint,
                },
                queued_at: now,
                dispatch: tracing::dispatcher::get_default(Clone::clone),
                span: tracing::Span::current(),
            };
            if self.history.maintenance.try_send(job).is_err() {
                return Some(now + Duration::from_secs(5));
            }
            self.handoff.pending_recoveries.insert(id, plan.work_id);
            if self.handoff.pending_recoveries.len() >= 2 {
                break;
            }
        }
        None
    }

    pub(super) fn finish_handoff_fork_recovery(
        &mut self,
        id: u64,
        work_id: String,
        result: Result<velune_agent_runtime::native::HandoffSummaryRecovery, (String, String)>,
    ) {
        self.handoff.pending_recoveries.remove(&id);
        self.handoff.attempted_recoveries.insert(work_id.clone());
        match result {
            Ok(
                velune_agent_runtime::native::HandoffSummaryRecovery::Archived
                | velune_agent_runtime::native::HandoffSummaryRecovery::NotFound,
            ) => {
                if let Err(error) = self.application.runtime.handoff_forks.finish(&work_id) {
                    tracing::warn!(target: "velune_application", event = "handoff_fork_registry_finish_failed", work_id = %work_id, detail = %error);
                }
            }
            Ok(
                velune_agent_runtime::native::HandoffSummaryRecovery::RetainedChanged
                | velune_agent_runtime::native::HandoffSummaryRecovery::RetainedUnverified,
            ) => {
                tracing::warn!(target: "velune_application", event = "handoff_fork_retained", work_id = %work_id);
            }
            Err((code, detail)) => {
                tracing::warn!(target: "velune_application", event = "handoff_fork_recovery_failed", work_id = %work_id, code, detail);
            }
        }
    }
}
