use super::conversations::{Prompt, TurnRequest};
use super::*;
use crate::conversation::{
    FollowUp, InputAccess, QueuePause, QueueSteerAvailability, QueueWait, QueuedMessage,
    QueuedMessageEditContext,
};
use crate::local::attachments::StagedAttachments;
use crate::{ComposedTurn, ModelSelection, SnapshotResult};
use execution_workers::ExecutionTicket;
use std::collections::VecDeque;
use velune_agent_runtime::native::ClaudeLaterState;
use velune_application_api::FailureClass;

mod native_later;
mod question_queue;
mod submission;
mod submission_evidence;

mod actions;
mod active_turn;
mod edits;
mod preparation;

pub(super) use preparation::ContextPreparationGate;
pub(crate) use preparation::PreparationState;
pub(crate) use submission_evidence::SubmissionEvidenceIds;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct QueuedTurn {
    pub(super) id: String,
    edit_revision: u64,
    request: TurnRequest,
    #[serde(default)]
    pub(super) delivery: QueueDelivery,
    #[serde(skip)]
    recovered: bool,
    #[serde(skip)]
    mcp: bool,
    #[serde(skip)]
    attachments: Option<QueuedAttachmentStage>,
    #[serde(skip)]
    steering: bool,
    #[serde(skip)]
    native_later_disabled: bool,
}

#[derive(Clone)]
enum QueuedAttachmentStage {
    Pending,
    Prepared(Result<super::attachments::StagedAttachments, crate::Failure>),
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(from = "PersistedDelivery", into = "PersistedDelivery")]
pub(super) enum QueueDelivery {
    #[default]
    Ready,
    Awaiting {
        operation_id: String,
        ticket: ExecutionTicket,
        preparation: Option<ContextPreparationGate>,
    },
    Native {
        operation_id: String,
        state: ClaudeLaterState,
    },
    NotAccepted {
        operation_id: String,
    },
    Unknown {
        operation_id: String,
    },
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum PersistedDelivery {
    Ready,
    Native { operation_id: String },
    NotAccepted { operation_id: String },
    Unknown { operation_id: String },
}

impl From<PersistedDelivery> for QueueDelivery {
    fn from(value: PersistedDelivery) -> Self {
        match value {
            PersistedDelivery::Ready => Self::Ready,
            PersistedDelivery::Native { operation_id } => Self::Native {
                operation_id,
                state: ClaudeLaterState::Unknown,
            },
            PersistedDelivery::NotAccepted { operation_id } => Self::NotAccepted { operation_id },
            PersistedDelivery::Unknown { operation_id } => Self::Unknown { operation_id },
        }
    }
}

impl From<QueueDelivery> for PersistedDelivery {
    fn from(value: QueueDelivery) -> Self {
        match value {
            QueueDelivery::Ready => Self::Ready,
            QueueDelivery::Native { operation_id, .. } => Self::Native { operation_id },
            QueueDelivery::NotAccepted { operation_id } => Self::NotAccepted { operation_id },
            QueueDelivery::Awaiting { operation_id, .. }
            | QueueDelivery::Unknown { operation_id } => Self::Unknown { operation_id },
        }
    }
}

impl QueueDelivery {
    fn operation_id(&self) -> Option<&str> {
        match self {
            Self::Ready => None,
            Self::Awaiting { operation_id, .. }
            | Self::Native { operation_id, .. }
            | Self::NotAccepted { operation_id }
            | Self::Unknown { operation_id } => Some(operation_id),
        }
    }

    fn blocking_class(&self) -> Option<FailureClass> {
        match self {
            Self::Awaiting { .. } => Some(FailureClass::Busy),
            Self::Unknown { .. }
            | Self::Native {
                state: ClaudeLaterState::Unknown,
                ..
            } => Some(FailureClass::OutcomeUnknown),
            _ => None,
        }
    }

    pub(super) fn native_id(&self) -> Option<&str> {
        match self {
            Self::Native { operation_id, .. } => Some(operation_id),
            _ => None,
        }
    }

    pub(super) fn locked(&self) -> bool {
        self.blocking_class().is_some()
    }
}

impl QueuedTurn {
    fn new(id: String, request: TurnRequest) -> Self {
        Self {
            id,
            edit_revision: 1,
            request,
            delivery: QueueDelivery::Ready,
            recovered: false,
            mcp: false,
            attachments: None,
            steering: false,
            native_later_disabled: false,
        }
    }

    fn public(&self) -> QueuedMessage {
        QueuedMessage {
            id: self.id.clone(),
            submission_id: self.request.submission_id.clone(),
            text: velune_agent_runtime::native::codex_question_reply_text(&self.request.turn.text)
                .unwrap_or_else(|| self.request.turn.text.clone()),
            attachments: self.request.turn.attachments.clone(),
            operation_id: self.delivery.operation_id().map(str::to_owned),
            edit_context: (!self.delivery.locked()).then(|| QueuedMessageEditContext {
                revision: self.edit_revision,
                runtime_id: self.request.runtime_id.clone(),
                selection: self.request.selection.clone(),
                effort: self.request.turn.effort.clone(),
                permission_mode: self.request.turn.permission_mode.clone(),
            }),
            steer_availability: None,
            pending_steer: false,
            delivery_locked: self.delivery.locked(),
            actions: Default::default(),
        }
    }

    fn edit(&mut self) -> Result<&mut TurnRequest, RuntimeError> {
        self.edit_revision = self
            .edit_revision
            .checked_add(1)
            .ok_or_else(|| RuntimeError::invalid("此排队消息的编辑版本已达上限"))?;
        self.delivery = QueueDelivery::Ready;
        self.attachments = None;
        Ok(&mut self.request)
    }
}

#[derive(Default)]
pub(super) struct SendQueue {
    preparation: Option<ContextPreparationGate>,
    turns: VecDeque<QueuedTurn>,
    paused: Option<QueuePause>,
    dispatching: bool,
    interrupted: Option<QueuePause>,
    restart_gate: Option<RestartQueueGate>,
}

enum RestartQueueGate {
    Waiting,
    Pending(execution_workers::ExecutionTicket),
    Accepted(String),
}

impl SendQueue {
    pub(super) fn push_mcp(&mut self, id: String, request: TurnRequest) -> usize {
        let mut turn = QueuedTurn::new(id, request);
        turn.mcp = true;
        self.turns.push_back(turn);
        self.turns.len()
    }

    pub(super) fn mcp_position(&self, id: &str) -> Option<(usize, Option<QueuePause>)> {
        self.turns
            .iter()
            .position(|turn| turn.mcp && turn.id == id)
            .map(|index| (index + 1, self.paused.clone()))
    }

    pub(super) fn begin_dispatch(&mut self) -> bool {
        std::mem::replace(&mut self.dispatching, true)
    }

    pub(super) fn end_dispatch(&mut self, previous: bool) {
        self.dispatching = previous;
    }

    pub(super) fn restorable(&self) -> bool {
        self.paused.is_none()
            && self.preparation.is_none()
            && self
                .turns
                .iter()
                .all(|turn| !turn.mcp && turn.request.turn.attachments.is_empty())
    }

    pub(super) fn recovered_tail(&self) -> VecDeque<QueuedTurn> {
        self.turns
            .iter()
            .skip(1)
            .filter(|item| item.recovered)
            .cloned()
            .collect()
    }

    pub(super) fn restart_entries(&self) -> VecDeque<QueuedTurn> {
        if self.restorable() {
            self.turns
                .iter()
                .cloned()
                .map(|mut turn| {
                    if !turn.delivery.locked() && turn.delivery.native_id().is_none() {
                        turn.delivery = QueueDelivery::Ready;
                    }
                    turn
                })
                .collect()
        } else {
            VecDeque::new()
        }
    }

    pub(super) fn install_restart_entries(
        &mut self,
        mut turns: VecDeque<QueuedTurn>,
        resume: bool,
    ) {
        for turn in &mut turns {
            turn.recovered = true;
        }
        let unknown = turns.iter().position(|turn| turn.delivery.locked());
        if let Some(index) = unknown {
            let unknown = turns.remove(index).expect("unknown queued turn");
            turns.push_front(unknown);
        }
        if !turns.is_empty() {
            turns.append(&mut self.turns);
            self.turns = turns;
            self.paused = Some(if unknown.is_some() {
                QueuePause::DeliveryUnknown
            } else {
                QueuePause::TurnStopped
            });
        }
        if resume && !self.delivery_locked() {
            self.restart_gate = Some(RestartQueueGate::Waiting);
        }
    }

    pub(super) fn prepares_context(&self) -> bool {
        self.preparation.is_some()
    }
    pub(super) fn preparation_cancellable(&self) -> bool {
        self.preparation.as_ref().is_some_and(|gate| {
            matches!(
                gate.state,
                PreparationState::Running | PreparationState::Cancelling | PreparationState::Ready
            )
        })
    }
    pub(super) fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    fn persist_edit(
        &self,
        home: &Path,
        id: &str,
        edit: impl FnOnce(&mut VecDeque<QueuedTurn>, usize) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        if self
            .turns
            .iter()
            .any(|turn| turn.id == id && turn.recovered)
        {
            restart_resume::edit_saved_queue(home, id, edit)?;
        }
        Ok(())
    }

    pub(super) fn belongs_to(&self, conversation_id: &str) -> bool {
        self.turns
            .iter()
            .any(|turn| turn.request.conversation_id == conversation_id)
    }

    pub(super) fn unsaved_count(&self) -> usize {
        self.turns.iter().filter(|turn| !turn.recovered).count()
    }

    pub(super) fn return_to_front(
        &mut self,
        request: TurnRequest,
        files: Option<super::attachments::StagedAttachments>,
    ) {
        let mut turn = QueuedTurn::new(queued_id(), request);
        turn.attachments = files.map(|files| QueuedAttachmentStage::Prepared(Ok(files)));
        self.turns.push_front(turn);
    }

    pub(super) fn pause_after_stop(&mut self) {
        self.interrupted = Some(QueuePause::TurnStopped);
        self.paused.get_or_insert(QueuePause::TurnStopped);
    }

    fn delivery_block(&self) -> Option<FailureClass> {
        self.turns
            .iter()
            .filter_map(|turn| turn.delivery.blocking_class())
            .max_by_key(|class| *class == FailureClass::OutcomeUnknown)
    }

    fn delivery_locked(&self) -> bool {
        self.delivery_block().is_some()
    }

    fn position(&self, id: &str) -> Result<usize, RuntimeError> {
        self.turns
            .iter()
            .position(|turn| turn.id == id)
            .ok_or_else(|| RuntimeError::invalid("此排队消息已经发出或删除"))
    }

    fn checked_editable_index(&self, index: usize) -> Result<(), RuntimeError> {
        if let Some(class) = self.turns[index].delivery.blocking_class() {
            return Err(RuntimeError::classified_invalid(
                "此排队消息正在确认或需要核对发送结果".into(),
                class,
            ));
        }
        if self.preparation.as_ref().is_some_and(|gate| {
            gate.queued_message_id == self.turns[index].id
                && (gate.dispatching || gate.request_bound)
        }) {
            return Err(RuntimeError::invalid(
                "此排队消息已进入派发流程，修改未保存",
            ));
        }
        Ok(())
    }

    fn editable_position(&self, id: &str) -> Result<usize, RuntimeError> {
        let index = self.position(id)?;
        self.checked_editable_index(index)?;
        Ok(index)
    }

    fn reviewed_position(
        &self,
        id: &str,
        expected_revision: Option<u64>,
    ) -> Result<usize, RuntimeError> {
        let index = self.position(id)?;
        if let Some(expected) = expected_revision
            && self.turns[index].edit_revision != expected
        {
            let failure =
                crate::Failure::new(crate::FailureClass::Stale, "此排队消息已变化，请刷新后重试")
                    .with_code("queued_message_changed");
            return Err(RuntimeError::from(failure));
        }
        Ok(index)
    }

    fn position_at_revision(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> Result<usize, RuntimeError> {
        let index = self.reviewed_position(id, Some(expected_revision))?;
        self.checked_editable_index(index)?;
        Ok(index)
    }

    fn operation_position(
        &self,
        id: &str,
        expected_revision: Option<u64>,
    ) -> Result<usize, RuntimeError> {
        match expected_revision {
            Some(revision) => self.position_at_revision(id, revision),
            None => self.position(id),
        }
    }
}

fn queued_id() -> String {
    format!("queued-{}", crate::new_record_key())
}

fn same_turn(left: &TurnRequest, right: &TurnRequest) -> bool {
    serde_json::to_vec(&(
        &left.source_runtime_id,
        &left.conversation_id,
        &left.runtime_id,
        &left.selection,
        &left.turn,
    ))
    .ok()
        == serde_json::to_vec(&(
            &right.source_runtime_id,
            &right.conversation_id,
            &right.runtime_id,
            &right.selection,
            &right.turn,
        ))
        .ok()
}

impl CoreRuntime {
    fn persist_recovered_queue_edit(
        &self,
        id: &str,
        edit: impl FnOnce(&mut VecDeque<QueuedTurn>, usize) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.session
            .send_queue
            .persist_edit(&self.options.home_directory, id, edit)
    }

    fn record_recovered_dispatch(&self, id: &str) -> Result<(), RuntimeError> {
        self.persist_recovered_queue_edit(id, |turns, index| {
            turns[index].delivery = QueueDelivery::Unknown {
                operation_id: self
                    .send_operation_id()
                    .expect("queued send has an operation ID")
                    .to_owned(),
            };
            Ok(())
        })
    }

    pub(super) fn restart_submission_started(&mut self) {
        let ticket = self
            .execution_command
            .as_ref()
            .and_then(execution_workers::ExecutionCommand::started_ticket);
        if let Some(ticket) = ticket {
            self.session.send_queue.restart_gate = Some(RestartQueueGate::Pending(ticket));
        } else {
            self.accept_restart_submission();
        }
    }

    fn accept_restart_submission(&mut self) {
        self.session.send_queue.restart_gate = self
            .session
            .projected()
            .and_then(|view| view.executions.current.as_ref())
            .map(|activity| RestartQueueGate::Accepted(activity.id.clone()));
    }

    pub(super) fn settle_restart_submission(
        &mut self,
        ticket: execution_workers::ExecutionTicket,
        result: &Result<execution_workers::ExecutionSuccess, RuntimeError>,
    ) -> bool {
        if !matches!(self.session.send_queue.restart_gate, Some(RestartQueueGate::Pending(expected)) if expected == ticket)
        {
            return false;
        }
        match result {
            Ok(_) => self.accept_restart_submission(),
            Err(error) if error.delivery_accepted() => self.accept_restart_submission(),
            Err(error) => {
                tracing::warn!(target: "velune_application", event = "restart_resume_submission_failed", detail = %error);
                self.abandon_restart_submission();
            }
        }
        true
    }

    pub(super) fn abandon_restart_submission(&mut self) {
        self.session.send_queue.restart_gate = None;
        self.session.send_queue.pause_after_stop();
    }

    pub(super) fn restart_submission_pending(&self) -> bool {
        matches!(
            self.session.send_queue.restart_gate,
            Some(RestartQueueGate::Pending(_))
        )
    }

    pub(super) fn follow_finished_turn(&mut self, outcome: crate::TurnOutcome) {
        let withdrawn = self
            .submission_cancellation
            .as_ref()
            .is_some_and(|(id, flag)| {
                self.session.conversation_id() == Some(id.as_str()) && flag.is_cancelled()
            });
        let queue = &mut self.session.send_queue;
        if let Some(gate) = queue.restart_gate.take() {
            let accepted = match gate {
                RestartQueueGate::Accepted(ref id) => {
                    self.session.finished_activity.as_ref() == Some(id)
                }
                _ => false,
            };
            if accepted && outcome == crate::TurnOutcome::Completed && !withdrawn {
                queue.paused = None;
            } else {
                queue.pause_after_stop();
            }
        }
        if withdrawn {
            queue.pause_after_stop();
            return;
        }
        let pause = match outcome {
            crate::TurnOutcome::Completed => None,
            crate::TurnOutcome::Cancelled => Some(QueuePause::TurnStopped),
            crate::TurnOutcome::Failed => Some(QueuePause::TurnFailed),
        };
        queue.interrupted = pause.clone();
        if queue.turns.is_empty() {
            return;
        }
        if let Some(pause) = pause {
            queue.paused.get_or_insert(pause);
        }
    }

    pub(super) fn queue_after_work(
        &mut self,
        request: TurnRequest,
        files: Option<&StagedAttachments>,
    ) -> String {
        let id = queued_id();
        let mut turn = QueuedTurn::new(id.clone(), request);
        turn.attachments = files
            .cloned()
            .map(|files| QueuedAttachmentStage::Prepared(Ok(files)));
        let queue = &mut self.session.send_queue;
        queue.turns.push_back(turn);
        id
    }

    pub(super) fn follow_ended_work(&mut self) {
        if self.restart_shutdown.is_some() {
            return;
        }
        if matches!(
            self.session.send_queue.restart_gate,
            Some(RestartQueueGate::Accepted(_))
        ) {
            self.abandon_restart_submission();
        }
        if let Err(error) = self.advance_conversation_handoff() {
            tracing::warn!(target: "velune_application", event = "conversation_handoff_progress_failed", detail = %error);
        }
    }

    pub(super) fn follow_finished_compaction(&mut self, failed: bool) {
        let outcome = self.session.projected().and_then(|snapshot| {
            let activity = snapshot.executions.current.as_ref()?;
            snapshot
                .executions
                .records
                .iter()
                .find(|record| {
                    record.id == activity.execution_id
                        && record.kind == velune_conversation::ExecutionKind::ContextMaintenance
                })
                .and_then(|record| record.outcome)
        });
        let queue = &mut self.session.send_queue;
        if self.session.cancel_requested || outcome == Some(crate::TurnOutcome::Cancelled) {
            queue.pause_after_stop();
        } else if failed || outcome != Some(crate::TurnOutcome::Completed) {
            queue.interrupted = Some(QueuePause::TurnFailed);
            queue.paused.get_or_insert(QueuePause::TurnFailed);
        }
    }

    pub(super) fn follow_started_turn(&mut self) {
        self.session.send_queue.interrupted = None;
    }

    pub(super) fn follow_up(
        &self,
        snapshot: &crate::conversation::ConversationSnapshot,
    ) -> FollowUp {
        let queue = &self.session.send_queue;
        let head = ConversationHead::from_native_state(snapshot);
        let admission = Self::submission_admission(&self.session, &head);
        let native_count = snapshot.follow_up.queue.len();
        let local_count = queue.turns.len();
        let editable = self.editable_messages(snapshot);
        let edit_in_place_unavailable_reason = if editable.is_empty() {
            None
        } else {
            Self::input_access_reason(snapshot.actions.input_access).map(str::to_owned)
        };
        FollowUp {
            interaction_replies: Vec::new(),
            failure_notice: None,
            context_preparation: queue.preparation.as_ref().map(|gate| {
                crate::conversation::ContextPreparation {
                    queued_message_id: gate.queued_message_id.clone(),
                    work_id: gate.work_id.clone(),
                    target_runtime_id: gate.target_runtime_id.clone(),
                    is_preparing: matches!(
                        gate.state,
                        PreparationState::Running | PreparationState::Cancelling
                    ),
                    is_dispatching: gate.dispatching,
                    can_edit_message: !gate.dispatching && !gate.request_bound,
                    can_retry_summary: matches!(
                        gate.state,
                        PreparationState::Failed | PreparationState::Cancelled
                    ),
                    failure: gate.failure.clone(),
                }
            }),
            control_handoff: snapshot.follow_up.control_handoff,
            external_controller: snapshot.follow_up.external_controller.clone(),
            guest_connection_lost: self
                .detached_turns
                .connection_lost(&snapshot.conversation.id),
            queue: snapshot
                .follow_up
                .queue
                .iter()
                .map(|item| {
                    let mut item = item.clone();
                    item.delivery_locked =
                        item.edit_context.is_none() && item.operation_id.is_some();
                    item.actions = self.native_queue_actions(&item, &head, &admission);
                    item.steer_availability = None;
                    item
                })
                .chain(queue.turns.iter().enumerate().map(|(local_index, turn)| {
                    let mut item = turn.public();
                    item.actions = self.local_queue_actions(
                        turn,
                        local_index,
                        native_count,
                        local_count,
                        &head,
                        &admission,
                    );
                    item
                }))
                .collect(),
            paused: if queue.turns.front().is_some_and(|head| {
                head.delivery.blocking_class() == Some(FailureClass::OutcomeUnknown)
            }) {
                Some(QueuePause::DeliveryUnknown)
            } else {
                queue.paused.clone()
            },
            waiting: if snapshot.actions.input_access == InputAccess::ExternalQueue
                && !snapshot.follow_up.queue.is_empty()
            {
                Some(QueueWait::ExternalController)
            } else {
                self.queue_waiting(
                    snapshot.actions.input_access,
                    super::model_selection::TurnPurpose::QueuePreview,
                )
            },
            can_stop_sub_agents: self
                .session
                .active_state
                .live()
                .is_some_and(BackgroundWork::can_stop_background),
            can_queue: admission.offer_queue,
            can_steer: admission.can_steer,
            can_resume: self.resumable(&self.session, &ConversationHead::from_snapshot(snapshot)),
            is_compacting: self.session.compacting,
            can_compact: admission.accept_queue.is_ok()
                && (snapshot.actions.can_send || self.compaction_blocked(&self.session))
                && self
                    .resolve_runtime_address(&snapshot.context_runtime_id)
                    .configured_instance()
                    .is_ok_and(|runtime| {
                        self.runtime_execution_enabled(runtime)
                            && velune_agent_runtime::version::variant(runtime.type_id).can_compact
                    })
                && !snapshot.messages.is_empty(),
            editable,
            edit_unavailable_reason: None,
            edit_in_place_unavailable_reason,
            can_fork: self.forkable(snapshot),
        }
    }

    fn queued_steer_availability(
        &self,
        turn: &QueuedTurn,
        admission: QueueSteerAvailability,
    ) -> QueueSteerAvailability {
        if admission != QueueSteerAvailability::Available {
            return admission;
        }
        let Ok(runtime) = self.active_instance() else {
            return QueueSteerAvailability::InputUnavailable;
        };
        if turn.request.runtime_id != runtime.id {
            return QueueSteerAvailability::DifferentRuntime;
        }
        if turn
            .request
            .turn
            .permission_mode
            .as_deref()
            .is_some_and(|mode| {
                self.validate_permission_mode(runtime, mode).is_err()
                    || self
                        .session
                        .active_state
                        .live()
                        .is_some_and(|live| !live.accepts_steer_permission(mode))
            })
        {
            return QueueSteerAvailability::PermissionUnavailable;
        }
        QueueSteerAvailability::Available
    }
}

#[cfg(all(test, unix))]
mod maintenance_queue_tests;

#[cfg(test)]
mod preparation_tests;
#[cfg(test)]
mod returned_tests;
