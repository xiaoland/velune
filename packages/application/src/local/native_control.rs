use super::*;
use execution_workers::{ExecutionCommandKind, ExecutionSuccess, ExecutionTicket};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use velune_agent_runtime::creation::Retained;
use velune_agent_runtime::native::{
    CodexCollaborationMode, CodexCommand, CodexDelivery, CodexInterruptDelivery,
    CodexOperationTicket,
};
use velune_agent_runtime::probe::ProbeCancellation;
use velune_agent_runtime::send_plan::SendPlan;

mod creation;
mod submissions;

#[derive(Default)]
pub(super) struct NativeControls {
    operations: Vec<Operation>,
    accepted_settings: Option<AcceptedSettings>,
    created_draft: Option<CreatedDraft>,
    pub(super) enabled: bool,
    pub(super) cleanup_required: bool,
}

impl NativeControls {
    pub(super) fn cancellation_deadline(&self) -> Option<Instant> {
        self.operations
            .iter()
            .filter_map(|operation| {
                let Effect::Submission(submission) = &operation.effect else {
                    return None;
                };
                (submission.stop_ticket.is_none()
                    && submission
                        .cancellation
                        .as_ref()
                        .is_some_and(|flag| flag.is_cancelled())
                    && submission.delivery.as_ref().is_some_and(|receipt| {
                        matches!(receipt.as_ref().as_ref(), CodexDelivery::Accepted { .. })
                    }))
                .then_some(operation.deadline)
            })
            .min()
    }
}

struct Operation {
    application: ExecutionTicket,
    native: Arc<Retained<CodexOperationTicket>>,
    source: runtime_source::RuntimeSourceKey,
    deadline: Instant,
    effect: Effect,
}

enum Effect {
    CancelParent,
    CancelTurn,
    CancelBackground,
    StopBackground,
    StopChild,
    Reply,
    Submission(Box<NativeSubmission>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CreationToken(u64);

impl CreationToken {
    fn next() -> Option<Self> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
            value.checked_add(1)
        })
        .ok()
        .map(Self)
    }
}

struct CreatedDraft {
    token: CreationToken,
    session: session::SessionKey,
    source: runtime_source::RuntimeSourceKey,
    configuration: RuntimeInstance,
    selection: Option<crate::ModelSelection>,
    native_id: String,
    cwd: String,
    target: velune_agent_runtime::control::Target,
}

struct NativeSubmission {
    kind: ExecutionCommandKind,
    question: Option<(String, String)>,
    created_draft: Option<CreationToken>,
    message_boundary: SubmissionMessageBoundary,
    settings: Option<crate::conversation::TurnSettings>,
    cancellation: Option<ProbeCancellation>,
    delivery: Option<Arc<Retained<CodexDelivery>>>,
    stop_ticket: Option<Retained<CodexOperationTicket>>,
    stop_delivery: Option<Retained<CodexDelivery>>,
    stop_admission_error: Option<String>,
    effects_installed: bool,
    archive: Option<organization::ArchiveBasis>,
    unarchive_result: Result<(), String>,
    submitted_native_message_id: Option<String>,
    submitted_identity_unavailable: bool,
}

struct AcceptedSettings {
    session: session::SessionKey,
    source: runtime_source::RuntimeSourceKey,
    native: Arc<Retained<CodexOperationTicket>>,
    delivery: Arc<Retained<CodexDelivery>>,
    boundary: SubmissionMessageBoundary,
    settings: crate::conversation::TurnSettings,
}

#[derive(Clone)]
struct SubmissionMessageBoundary {
    after_message_id: Option<String>,
    user_messages: usize,
}

enum SubmittedUser {
    Echo(String),
    AwaitingEcho,
    BoundaryUnavailable,
}

impl SubmissionMessageBoundary {
    fn capture(snapshot: &crate::conversation::ConversationSnapshot) -> Self {
        Self {
            after_message_id: snapshot.messages.last().map(|message| message.id.clone()),
            user_messages: snapshot
                .messages
                .iter()
                .filter(|message| message.role == crate::conversation::MessageRole::User)
                .count(),
        }
    }

    fn submitted_user(
        &self,
        snapshot: &crate::conversation::ConversationSnapshot,
        accepted_turn_id: Option<&str>,
    ) -> SubmittedUser {
        let Some(accepted_turn_id) = accepted_turn_id else {
            return SubmittedUser::BoundaryUnavailable;
        };
        let start = if let Some(mut anchor) = self.after_message_id.as_deref() {
            let mut steps = 0;
            while let Some(confirmation) = snapshot
                .message_identity_confirmations
                .iter()
                .find(|confirmation| confirmation.previous_id == anchor)
            {
                if confirmation.current_id == anchor {
                    break;
                }
                if steps == snapshot.message_identity_confirmations.len() {
                    return SubmittedUser::BoundaryUnavailable;
                }
                anchor = &confirmation.current_id;
                steps += 1;
            }
            let Some(index) = snapshot
                .messages
                .iter()
                .position(|message| message.id == anchor)
            else {
                return SubmittedUser::BoundaryUnavailable;
            };
            index + 1
        } else {
            0
        };
        if snapshot.messages[..start]
            .iter()
            .filter(|message| message.role == crate::conversation::MessageRole::User)
            .count()
            != self.user_messages
        {
            return SubmittedUser::BoundaryUnavailable;
        }
        match snapshot.messages[start..]
            .iter()
            .find(|message| message.role == crate::conversation::MessageRole::User)
        {
            Some(message) if message.branch_point.as_deref() == Some(accepted_turn_id) => {
                SubmittedUser::Echo(message.id.clone())
            }
            Some(_) => SubmittedUser::BoundaryUnavailable,
            None => SubmittedUser::AwaitingEcho,
        }
    }
}

impl NativeControls {
    fn observe_connection(&mut self, ticket: &CodexOperationTicket) {
        if self.accepted_settings.as_ref().is_some_and(|pending| {
            pending.native.session != ticket.session
                || pending.native.generation != ticket.generation
        }) {
            self.accepted_settings = None;
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.operations_pending() || self.cleanup_required
    }

    pub(super) fn operations_pending(&self) -> bool {
        !self.operations.is_empty()
    }

    pub(super) fn submission_pending(&self) -> bool {
        self.operations
            .iter()
            .any(|op| matches!(op.effect, Effect::Submission(_)))
    }

    pub(super) fn awaiting_turn_acceptance(&self) -> bool {
        self.operations.iter().any(|op| {
            matches!(&op.effect, Effect::Submission(submission)
            if submission.kind != ExecutionCommandKind::Steer && submission.delivery.is_none())
        })
    }
}

impl session::Session {
    pub(super) fn owns_native_control(&self) -> bool {
        self.side.is_none()
            && self.execution().is_some_and(|configuration| {
                configuration.runtime.type_id == RuntimeKind::Codex166
                    && configuration.gateway().is_none()
            })
            && matches!(self.active_state, ActiveState::Native(_))
    }
}

impl CoreRuntime {
    pub(super) fn start_native_control(
        &mut self,
        command: CodexCommand,
    ) -> Result<bool, RuntimeError> {
        self.start_native_control_for(command, false)
    }

    pub(super) fn start_mcp_turn_interrupt(&mut self) -> Result<bool, RuntimeError> {
        self.start_native_control_for(CodexCommand::Cancel, true)
    }

    fn start_native_control_for(
        &mut self,
        command: CodexCommand,
        exact_turn: bool,
    ) -> Result<bool, RuntimeError> {
        let (kind, effect) = match &command {
            CodexCommand::Cancel if exact_turn => {
                (ExecutionCommandKind::Cancel, Effect::CancelTurn)
            }
            CodexCommand::Cancel => (ExecutionCommandKind::Cancel, Effect::CancelParent),
            CodexCommand::StopBackground => {
                (ExecutionCommandKind::StopBackground, Effect::StopBackground)
            }
            CodexCommand::StopChild { .. } => (ExecutionCommandKind::Cancel, Effect::StopChild),
            CodexCommand::Reply { .. } => (ExecutionCommandKind::Reply, Effect::Reply),
            _ => unreachable!("only the control seam is composed here"),
        };
        let Some(application) = self.execution_control_ticket(kind)? else {
            return Ok(false);
        };
        if !self.session.owns_native_control() {
            return Ok(false);
        }
        if self.session.native_controls.cleanup_required {
            return Err(RuntimeError::busy());
        }
        let pending = self.session.native_controls.pending();
        let source = self.active_execution_source()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let ActiveState::Native(native) = &mut self.session.active_state else {
            unreachable!()
        };
        let legacy_cancel = matches!(effect, Effect::CancelParent) && !native.can_steer();
        let ticket = match native.enqueue_codex_command(command, deadline) {
            Ok(ticket) => ticket,
            Err(velune_agent_runtime::native::CodexAdmissionError::Rejected(_))
                if legacy_cancel && !pending =>
            {
                return Ok(false);
            }
            Err(error) => {
                return Err(RuntimeError::invalid_message(format!(
                    "Codex 控制未派发：{error}"
                )));
            }
        };
        self.session.native_controls.observe_connection(&ticket);
        self.session.native_controls.enabled = true;
        self.session.native_controls.operations.push(Operation {
            application,
            native: Arc::new(ticket),
            source,
            deadline,
            effect,
        });
        self.mark_execution_started(application);
        if kind == ExecutionCommandKind::Cancel
            && self
                .session
                .native_controls
                .operations
                .last()
                .is_some_and(|op| matches!(op.effect, Effect::CancelParent | Effect::CancelTurn))
        {
            self.session.send_queue.pause_after_stop();
        }
        Ok(true)
    }

    pub(super) fn harvest_native_controls(&mut self, retiring: bool) {
        loop {
            let receipt = match &mut self.session.active_state {
                ActiveState::Native(native) => native.take_codex_receipt(),
                _ => None,
            };
            let Some(receipt) = receipt else { break };
            self.session
                .native_controls
                .observe_connection(&receipt.ticket);
            let Some(index) =
                self.session
                    .native_controls
                    .operations
                    .iter()
                    .position(|operation| {
                        operation.native.as_ref().as_ref() == &receipt.ticket
                            || matches!(&operation.effect, Effect::Submission(submission)
                        if submission.stop_ticket.as_deref() == Some(&receipt.ticket))
                    })
            else {
                continue;
            };
            let mut operation = self.session.native_controls.operations.remove(index);
            if let Effect::Submission(submission) = &mut operation.effect {
                let is_input = operation.native.as_ref().as_ref() == &receipt.ticket;
                let delivery = receipt.map(|receipt| receipt.delivery);
                if is_input {
                    submission.delivery = Some(Arc::new(delivery));
                } else {
                    submission.stop_delivery = Some(delivery);
                }
                self.session.native_controls.operations.push(operation);
                continue;
            }
            if !operation.source.is_current(self) {
                let parent_accepted = matches!(operation.effect, Effect::CancelBackground);
                let accepted = parent_accepted
                    || matches!(
                        &receipt.delivery,
                        CodexDelivery::Accepted { .. } | CodexDelivery::Written
                    )
                    || matches!(&receipt.delivery, CodexDelivery::Interrupts { children }
                        if children.iter().any(|child| matches!(child.delivery, CodexInterruptDelivery::Accepted)));
                let evidence = control_delivery(&receipt.delivery)
                    .err()
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "原生控制已受理或回复已写入".into());
                let evidence = if parent_accepted {
                    format!("父 turn 停止已受理；{evidence}")
                } else {
                    evidence
                };
                let detail = format!("运行时来源已改变；未刷新或继续派发；{evidence}");
                let error = if accepted {
                    RuntimeError::operation_completed(detail)
                } else {
                    RuntimeError::operation_indeterminate(detail)
                };
                self.execution_results
                    .insert(operation.application, Err(error));
                continue;
            }
            if !retiring
                && matches!(operation.effect, Effect::CancelParent)
                && matches!(receipt.delivery, CodexDelivery::Accepted { .. })
            {
                self.session.cancel_requested = self.session.turn_running();
                let ActiveState::Native(native) = &mut self.session.active_state else {
                    unreachable!()
                };
                match native.enqueue_codex_command(CodexCommand::StopBackground, operation.deadline)
                {
                    Ok(ticket) => {
                        operation.native = Arc::new(ticket);
                        operation.effect = Effect::CancelBackground;
                        self.session.native_controls.operations.push(operation);
                        continue;
                    }
                    Err(velune_agent_runtime::native::CodexAdmissionError::NoInterruptTargets) => {}
                    Err(error) => {
                        self.execution_results.insert(
                            operation.application,
                            Err(RuntimeError::operation_completed(format!(
                                "父 turn 停止已受理；后台停止未派发：{error}"
                            ))),
                        );
                        continue;
                    }
                }
            }
            let result = control_delivery(&receipt.delivery);
            let result = if matches!(operation.effect, Effect::CancelBackground) {
                result.map_err(|error| {
                    RuntimeError::operation_completed(format!("父 turn 停止已受理；{error}",))
                })
            } else {
                result
            };
            self.execution_results.insert(
                operation.application,
                result.map(|()| ExecutionSuccess::default()),
            );
        }
    }

    pub(super) fn schedule_native_cleanup(&mut self) -> Result<(), RuntimeError> {
        if !self.session.native_controls.cleanup_required
            || !matches!(self.session.active_state, ActiveState::Native(_))
        {
            return Ok(());
        }
        self.start_native_cleanup_worker()
    }
}

fn accepted_turn_id(delivery: &CodexDelivery) -> Option<&str> {
    match delivery {
        CodexDelivery::Accepted { turn_id, .. } => turn_id.as_deref(),
        _ => None,
    }
}

pub(super) fn control_delivery(delivery: &CodexDelivery) -> Result<(), RuntimeError> {
    match delivery {
        CodexDelivery::Accepted { .. } | CodexDelivery::Written => Ok(()),
        CodexDelivery::Rejected { error } => Err(RuntimeError::invalid_message(format!(
            "Codex 明确拒绝控制：{error}"
        ))),
        CodexDelivery::Indeterminate { detail } => {
            Err(RuntimeError::operation_indeterminate(detail.clone()))
        }
        CodexDelivery::Interrupts { children } => {
            if children.is_empty() {
                return Err(RuntimeError::invalid_message(
                    "Codex 当前没有可停止的子 Agent 轮次".into(),
                ));
            }
            let accepted = children
                .iter()
                .filter(|child| matches!(child.delivery, CodexInterruptDelivery::Accepted))
                .count();
            let uncertain = children.iter().any(|child| {
                matches!(child.delivery, CodexInterruptDelivery::Indeterminate { .. })
            });
            if children
                .iter()
                .all(|child| matches!(child.delivery, CodexInterruptDelivery::Accepted))
            {
                return Ok(());
            }
            let deliveries: Vec<_> = children
                .iter()
                .map(|child| {
                    let detail = match &child.delivery {
                        CodexInterruptDelivery::Accepted => "Accepted".into(),
                        CodexInterruptDelivery::Rejected { error } => format!("Rejected({error})"),
                        CodexInterruptDelivery::Indeterminate { detail } => {
                            format!("Indeterminate({detail})")
                        }
                        CodexInterruptDelivery::NotDispatched => "NotDispatched".into(),
                    };
                    format!(
                        "{} / {} / {:?}: {detail}",
                        child.thread_id, child.turn_id, child.request_id
                    )
                })
                .collect();
            let detail = format!(
                "后台停止：{accepted}/{} 已受理；{}",
                children.len(),
                deliveries.join("；")
            );
            if uncertain {
                Err(RuntimeError::operation_indeterminate(detail))
            } else if accepted > 0 {
                Err(RuntimeError::operation_completed(detail))
            } else {
                Err(RuntimeError::invalid_message(detail))
            }
        }
    }
}

#[cfg(test)]
mod submission_boundary_tests;
