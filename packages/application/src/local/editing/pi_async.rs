use super::*;
use crate::local::execution_workers::{
    ExecutionCommandKind, ExecutionSuccess, ExecutionTicket, PendingExecution,
};
use std::time::{Duration, Instant};
use velune_agent_runtime::probe::ProbeCancellation;

mod control;
mod deletion;
mod fallback;
mod launch;
mod replacement;
mod sources;

pub(super) enum PiMutation<'a> {
    Replace {
        turn: &'a crate::ComposedTurn,
        options: &'a TurnOptions,
        staged: Option<&'a crate::local::attachments::StagedAttachments>,
    },
    Delete {
        truncate: bool,
    },
}

#[derive(Clone, Copy)]
enum EditAction {
    Replace,
    Delete { truncate: bool },
}

impl EditAction {
    fn is_deletion(self) -> bool {
        matches!(self, Self::Delete { .. })
    }
}

struct RetainedPrefix {
    count: usize,
    native_digest: String,
    content_digest: String,
}

struct VerifiedFork {
    target: browsing::HistorySnapshot,
    projection: crate::local::continuation::LogicalProjection,
    source: browsing::HistorySnapshot,
}

pub(in crate::local) struct PiControl {
    application: ExecutionTicket,
    native: pi::PiTicket,
    source: runtime_source::RuntimeSourceKey,
    cancel: bool,
}

impl PiControl {
    pub(in crate::local) fn is_cancel(&self) -> bool {
        self.cancel
    }
}

pub(in crate::local) struct PiSubmission {
    pub(in crate::local) application: ExecutionTicket,
    pub(in crate::local) native: pi::PiTicket,
    pub(in crate::local) is_steer: bool,
    pub(in crate::local) archive: Option<organization::ArchiveBasis>,
}

pub(in crate::local) struct PiEdit {
    application: ExecutionTicket,
    session: session::SessionKey,
    runtime: RuntimeInstance,
    gateway: Option<GatewayConfig>,
    sources: Vec<runtime_source::RuntimeSourceKey>,
    link: Option<crate::config::ConversationLink>,
    revision: EditRevision,
    conversation_id: String,
    message_id: String,
    native_id: String,
    entry: String,
    selection: Option<crate::ModelSelection>,
    input: Option<pi::TurnInput>,
    source_version: Option<SourceVersion>,
    authorized_source_digest: Option<String>,
    prefix: Option<RetainedPrefix>,
    recovery_target: Option<PathBuf>,
    fallback_install: Option<Box<VerifiedFork>>,
    fallback_committed: bool,
    fallback_closed: bool,
    action: EditAction,
    delete_install_error: Option<RuntimeError>,
    source_to_prepare: Option<browsing::HistorySnapshot>,
    phase: Phase,
    branched: bool,
    cancelled: ProbeCancellation,
    preparation_deadline: Instant,
}

enum Phase {
    Io(Io),
    PrepareSource,
    Stop,
    Retire,
    Source(pi::PiTicket),
    SourceVerified,
    DeleteRetire,
    DeleteComplete(Io),
    DeleteReady(Result<Box<browsing::LoadedHistory>, RuntimeError>),
    Branch(pi::PiTicket),
    History(pi::PiTicket),
    FallbackRetire,
    Model(pi::PiTicket),
    Prompt(pi::PiTicket, Option<organization::ArchiveBasis>),
}

#[derive(Debug, PartialEq, Eq)]
enum EditProgress {
    ContinuationPending(velune_application_api::ContinuationReceipt),
    Waiting,
    Ready,
    Complete(Result<(), String>),
}

impl PiEdit {
    pub(in crate::local) fn deadline(&self) -> Option<Instant> {
        (!matches!(self.phase, Phase::Prompt(..)) && self.delete_install_error.is_none())
            .then_some(self.preparation_deadline)
    }
}

struct Io {
    pending: Box<PendingExecution>,
}
pub(in crate::local) enum PiEditIoValue {
    Sources(Vec<browsing::LoadedHistory>, Option<pi::TurnInput>),
    Fork(PathBuf),
    ForkSources(Vec<browsing::LoadedHistory>),
    DeleteSources(Vec<browsing::LoadedHistory>, String),
    VerifiedSources(Vec<browsing::LoadedHistory>, String),
    Deleted(Result<Box<browsing::LoadedHistory>, RuntimeError>),
    Launch(Box<PiEditLaunch>),
}

pub(in crate::local) struct PiEditLaunch {
    execution: execution::SessionExecution,
    prepared_resources: Option<runtime_execution::RemoteResourcesKey>,
}

type Launch = Box<dyn FnOnce(&mut ActiveState) -> Result<PiEditIoValue, RuntimeError> + Send>;

fn digest(messages: &[Message]) -> Result<String, RuntimeError> {
    use sha2::{Digest, Sha256};
    let native: Vec<_> = messages
        .iter()
        .filter(native_edit_message)
        .map(|message| {
            (
                &message.id,
                &message.role,
                &message.blocks,
                &message.branch_point,
            )
        })
        .collect();
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&native)?)
    ))
}

enum SourceVersion {
    Native(String),
    Users(Vec<super::baseline::UserVersion>),
}

impl PiEdit {
    fn capture_source_version(&mut self, messages: &[Message]) -> Result<(), RuntimeError> {
        self.source_version = Some(if self.action.is_deletion() {
            SourceVersion::Native(digest(messages)?)
        } else {
            SourceVersion::Users(super::baseline::user_versions(messages))
        });
        Ok(())
    }

    fn source_matches(
        &self,
        messages: &[Message],
        confirmations: &[crate::conversation::MessageIdentityConfirmation],
    ) -> bool {
        match &self.source_version {
            Some(SourceVersion::Native(version)) => {
                digest(messages).is_ok_and(|actual| &actual == version)
            }
            Some(SourceVersion::Users(users)) => super::baseline::same_user_versions(
                users,
                &super::baseline::user_versions(messages),
                confirmations,
            ),
            None => false,
        }
    }
}

fn dependency_error(phase: &str, error: pi::Error) -> RuntimeError {
    match error {
        pi::Error::StopTargetChanged => CoreRuntime::stale_stop_target(),
        pi::Error::CommandFailed(_) => RuntimeError::context(phase, error),
        pi::Error::Sdk(ref detail) if detail.contains("尚未发送") => {
            RuntimeError::context(&format!("{phase}：未发送"), error)
        }
        _ => RuntimeError::operation_indeterminate(format!("{phase}：{error}")),
    }
}

impl Io {
    fn take(&mut self) -> Option<Result<(ActiveState, PiEditIoValue), RuntimeError>> {
        let (_, state, outcome) = self.pending.complete()?;
        Some(outcome.result.and_then(|completed| match completed {
            OperationCompletion::PiEdit(value) => Ok((state, value)),
            _ => Err(RuntimeError::operation_indeterminate(
                "Pi 编辑 IO 没有返回结果",
            )),
        }))
    }
}

impl CoreRuntime {
    pub(super) fn try_start_pi_mutation(
        &mut self,
        current: &ConversationSnapshot,
        message_id: &str,
        runtime: &RuntimeInstance,
        revision: &EditRevision,
        mutation: PiMutation<'_>,
    ) -> Result<Option<crate::SnapshotResult>, RuntimeError> {
        let action = match mutation {
            PiMutation::Replace { .. } => EditAction::Replace,
            PiMutation::Delete { truncate } => EditAction::Delete { truncate },
        };
        let kind = if action.is_deletion() {
            ExecutionCommandKind::Delete
        } else {
            ExecutionCommandKind::Edit
        };
        let Some(application) = self.execution_control_ticket(kind)? else {
            return Ok(None);
        };
        if runtime.type_id != RuntimeKind::Pi || self.session.side.is_some() {
            return Ok(None);
        }
        if self.session.pi_io_cleanup.is_some()
            || self.session.pi_edit.is_some()
            || self.session.pi_control.is_some()
            || self.session.pi_cleanup_required
        {
            return Err(RuntimeError::busy());
        }
        let link = self.link_of(&current.conversation.id).cloned();
        let native_id = if let Some(link) = &link {
            let tail = link
                .segments
                .last()
                .ok_or_else(|| RuntimeError::invalid("会话缺少来源"))?;
            if tail.runtime_instance_id != runtime.id
                || tail.handoff.is_some()
                || tail.cutoff.is_some()
            {
                return Ok(None);
            }
            let Some(id) =
                message_id.strip_prefix(&format!("segment-{}:", link.segments.len() - 1))
            else {
                return Ok(None);
            };
            id
        } else {
            message_id
        };
        let Some(entry) = pi_entry(native_id).map(str::to_owned) else {
            return Ok(None);
        };
        let native_message_id = native_id.to_owned();

        let (selection, turn, staged) = match mutation {
            PiMutation::Replace {
                turn,
                options,
                staged,
            } => {
                let mut turn = turn.clone();
                turn.effort = options.effort().map(str::to_owned);
                turn.permission_mode = options.permission_mode().map(str::to_owned);
                (options.selection().cloned(), Some(turn), staged)
            }
            PiMutation::Delete { .. } => {
                let selection = self.session.model_selection.clone().flatten();
                self.validate_model_selection(runtime, selection.as_ref())?;
                (selection, None, None)
            }
        };
        let reads = self.capture_pi_edit_sources(current)?;
        let sources = reads.identities();
        let input = turn
            .map(|turn| {
                let message = self.capture_pi_edit_message(
                    runtime,
                    &current.conversation.id,
                    turn.clone(),
                    staged,
                )?;
                Ok::<_, RuntimeError>((turn, message))
            })
            .transpose()?;
        let io = self.pi_edit_io(application, move |_| {
            let input = if let Some((turn, message)) = input {
                let message = message()?;
                message.require_content()?;
                Some(pi::TurnInput {
                    text: message.text,
                    images: message.images,
                    effort: turn.effort,
                    permission_mode: turn.permission_mode,
                })
            } else {
                None
            };
            let loaded = reads.load()?;
            Ok(PiEditIoValue::Sources(loaded, input))
        })?;
        let cancelled = self
            .submission_cancellation
            .as_ref()
            .filter(|(id, _)| id == &current.conversation.id)
            .map(|(_, flag)| flag.clone())
            .unwrap_or_default();
        self.session.pi_edit = Some(PiEdit {
            application,
            session: self.session.key,
            runtime: runtime.clone(),
            gateway: if matches!(selection, Some(crate::ModelSelection::Managed { .. })) {
                self.gateways
                    .iter()
                    .find(|gateway| gateway.id == runtime.gateway_id)
                    .cloned()
            } else {
                None
            },
            sources,
            link,
            revision: revision.clone(),
            conversation_id: current.conversation.id.clone(),
            message_id: native_message_id,
            native_id: self
                .session
                .projected()
                .expect("source projection retained")
                .conversation
                .id
                .clone(),
            entry,
            selection,
            input: None,
            source_version: None,
            authorized_source_digest: None,
            prefix: None,
            recovery_target: None,
            fallback_install: None,
            fallback_committed: false,
            fallback_closed: false,
            action,
            delete_install_error: None,
            source_to_prepare: None,
            phase: Phase::Io(io),
            branched: false,
            cancelled,
            preparation_deadline: Instant::now() + Duration::from_secs(30),
        });
        self.mark_execution_started(application);
        self.snapshot_result().map(Some)
    }

    fn pi_edit_io(
        &self,
        ticket: ExecutionTicket,
        work: impl FnOnce(&mut ActiveState) -> Result<PiEditIoValue, RuntimeError> + Send + 'static,
    ) -> Result<Io, RuntimeError> {
        let (target, _) = self.runtime_location(
            self.resolve_runtime_address(
                self.session
                    .projected()
                    .ok_or_else(|| RuntimeError::invalid("会话未打开"))?
                    .context_runtime_id
                    .as_str(),
            )
            .configured_instance()?,
        )?;
        let pending = self
            .execution_workers
            .submit(
                ActiveState::Empty,
                target,
                ticket,
                None,
                "pi_edit_io",
                move |state| {
                    execution_workers::OperationOutcome::completed(
                        work(state).map(OperationCompletion::PiEdit),
                    )
                },
            )
            .map_err(|(_, error)| error)?;
        Ok(Io {
            pending: Box::new(pending),
        })
    }

    pub(in crate::local) fn cancel_pi_edit(
        &mut self,
        runtime_id: &str,
        scoped: bool,
    ) -> Result<bool, RuntimeError> {
        let Some(edit) = &self.session.pi_edit else {
            return Ok(false);
        };
        if edit.runtime.id != runtime_id {
            return Err(RuntimeError::invalid("编辑运行时身份不匹配"));
        }
        let cancelled = edit.cancelled.clone();
        if self.session.pi_control.is_some() {
            return Err(RuntimeError::busy());
        }
        cancelled.cancel();
        self.session.cancel_requested = true;
        self.session.send_queue.pause_after_stop();
        if matches!(self.session.active_state, ActiveState::Pi(_))
            && !self.try_start_pi_control(None, scoped)?
        {
            self.session
                .pi()?
                .cancel()
                .map_err(|error| RuntimeError::context("停止消息编辑", error))?;
        }
        self.advance_pi_edit();
        Ok(true)
    }

    pub(in crate::local) fn advance_pi_edit(&mut self) {
        let Some(mut edit) = self.session.pi_edit.take() else {
            return;
        };
        self.session.pi_edit_advancing = true;
        let result = loop {
            match self.advance_pi_edit_phase(&mut edit) {
                Ok(EditProgress::Ready) => continue,
                result => break result,
            }
        };
        self.session.pi_edit_advancing = false;
        match result {
            Ok(EditProgress::Waiting) => self.session.pi_edit = Some(edit),
            Ok(EditProgress::ContinuationPending(receipt)) => {
                self.session.send_queue.pause_after_stop();
                let result = self.continuation_result(receipt);
                self.execution_results.insert(
                    edit.application,
                    Ok(ExecutionSuccess::Continuation(Box::new(result))),
                );
            }
            Ok(EditProgress::Complete(archive)) => {
                self.execution_results.insert(
                    edit.application,
                    Self::with_unarchive_result(Ok(ExecutionSuccess::default()), archive),
                );
            }
            Ok(EditProgress::Ready) => unreachable!("ready phases advance immediately"),
            Err(error) => {
                if let Phase::Source(ticket)
                | Phase::Branch(ticket)
                | Phase::History(ticket)
                | Phase::Model(ticket)
                | Phase::Prompt(ticket, _) = &edit.phase
                    && let ActiveState::Pi(pi) = &mut self.session.active_state
                {
                    pi.cancel_confirmation(*ticket);
                }
                self.session.send_queue.pause_after_stop();
                if !error.delivery_accepted() {
                    self.session.transcript_projection.withdraw_request();
                }
                let error = if let Some(target) = &edit.recovery_target {
                    if !edit.fallback_committed {
                        RuntimeError::operation_completed(format!(
                            "原生副本 {} 已创建、替换未发送；原关联保留，请核对恢复副本：{error}",
                            target.display()
                        ))
                    } else {
                        error
                    }
                } else if edit.branched && edit.action.is_deletion() {
                    RuntimeError::operation_completed(format!(
                        "消息删除已执行，但新历史未确认；请重新读取核对：{error}"
                    ))
                } else if edit.branched && !matches!(edit.phase, Phase::Prompt(..)) {
                    RuntimeError::operation_completed(format!(
                        "消息编辑已执行回退，但尚未发送替换内容；请重新读取会话并核对：{error}"
                    ))
                } else {
                    error
                };
                if edit.action.is_deletion()
                    && (edit.branched || matches!(edit.phase, Phase::DeleteComplete(_)))
                    && self.session.key == edit.session
                    && matches!(&self.session.active_state, ActiveState::History(snapshot) if snapshot.conversation.id == edit.native_id)
                {
                    self.session.active_state = ActiveState::Empty;
                    self.session.logical_projection = None;
                    self.session.source = None;
                }
                if matches!(self.session.active_state, ActiveState::Pi(_)) {
                    self.session.pi_cleanup_required = true;
                    if !error.delivery_accepted()
                        && (edit.branched || matches!(edit.phase, Phase::Branch(_)))
                    {
                        self.session
                            .pi()
                            .expect("Pi owner retained")
                            .clear_edit_projection();
                        self.session.logical_projection = None;
                        self.session.source = None;
                    }
                    let _ = self.start_native_cleanup_worker();
                }
                if let Phase::Io(io) | Phase::DeleteComplete(io) = edit.phase {
                    io.pending.abandon();
                    self.session.pi_io_cleanup = Some(io.pending);
                }
                self.execution_results.insert(edit.application, Err(error));
            }
        }
    }

    fn advance_pi_edit_phase(&mut self, edit: &mut PiEdit) -> Result<EditProgress, RuntimeError> {
        // Harvest irreversible effects before checking whether this session
        // can still install them. A late cancellation cannot undo a write.
        if !matches!(
            edit.phase,
            Phase::DeleteComplete(_) | Phase::DeleteReady(_) | Phase::Prompt(..)
        ) {
            self.check_pi_edit_install_fence(edit)?;
        }
        match &mut edit.phase {
            Phase::Io(io) => {
                let Some(completed) = io.take() else {
                    return Ok(EditProgress::Waiting);
                };
                let (state, value) = completed?;
                match value {
                    PiEditIoValue::Sources(loaded, input) => {
                        self.accept_pi_sources(edit, loaded, input)
                    }
                    PiEditIoValue::Launch(launch) => {
                        self.install_pi_edit_launch(edit, state, *launch)
                    }
                    PiEditIoValue::VerifiedSources(loaded, digest) => {
                        self.authorize_pi_edit(edit, loaded, digest)
                    }
                    PiEditIoValue::DeleteSources(loaded, digest) => {
                        self.delete_pi_source(edit, loaded, digest)
                    }
                    PiEditIoValue::Fork(target) => self.read_pi_fork(edit, target),
                    PiEditIoValue::ForkSources(loaded) => self.validate_pi_fork(edit, loaded),
                    PiEditIoValue::Deleted(_) => Err(RuntimeError::operation_indeterminate(
                        "Pi 删除结果未交给对应的删除操作",
                    )),
                }
            }
            Phase::PrepareSource => self.prepare_pi_source(edit),
            Phase::Stop | Phase::Retire => self.reload_pi_sources(edit),
            Phase::Source(ticket) => {
                let ticket = *ticket;
                self.confirm_pi_source(edit, ticket)
            }
            Phase::SourceVerified => self.verify_pi_sources(edit),
            Phase::Branch(ticket) => {
                let ticket = *ticket;
                self.confirm_pi_branch(edit, ticket)
            }
            Phase::DeleteRetire => self.prepare_pi_deletion(edit),
            Phase::FallbackRetire => self.install_pi_fork(edit),
            Phase::History(ticket) => {
                let ticket = *ticket;
                self.confirm_pi_prefix(edit, ticket)
            }
            Phase::Model(ticket) => {
                let ticket = *ticket;
                self.confirm_pi_model(edit, ticket)
            }
            Phase::DeleteComplete(_) | Phase::DeleteReady(_) => self.settle_pi_deletion(edit),
            Phase::Prompt(..) => self.settle_pi_replacement(edit),
        }
    }

    fn check_pi_edit_install_fence(&self, edit: &PiEdit) -> Result<(), RuntimeError> {
        if edit.session != self.session.key
            || !edit.sources.iter().all(|source| source.is_current(self))
            || self
                .resolve_runtime_address(&edit.runtime.id)
                .configured_instance()?
                != &edit.runtime
            || edit.gateway.as_ref().is_some_and(|captured| {
                self.gateways
                    .iter()
                    .find(|gateway| gateway.id == captured.id)
                    != Some(captured)
            })
            || self.link_of(&edit.conversation_id) != edit.link.as_ref()
            || (self.session.configuration_changed
                && matches!(self.session.active_state, ActiveState::Pi(_)))
        {
            return Err(RuntimeError::operation_indeterminate(
                "编辑期间会话来源或执行配置已改变；替换未重放",
            ));
        }
        if self
            .session
            .projected()
            .is_some_and(|snapshot| snapshot.conversation.id != edit.native_id)
        {
            return Err(RuntimeError::operation_indeterminate(
                "Pi 原生会话身份已改变；替换未重放",
            ));
        }
        if !matches!(edit.phase, Phase::Prompt(..))
            && (edit.cancelled.is_cancelled() || self.session.cancel_requested)
        {
            return Err(RuntimeError::invalid("消息编辑已取消；替换未重放"));
        }
        if !matches!(edit.phase, Phase::Prompt(..)) && Instant::now() >= edit.preparation_deadline {
            return Err(RuntimeError::operation_indeterminate(
                "Pi 消息编辑准备等待超时；请核对原生结果，不要重复发送",
            ));
        }
        Ok(())
    }
}
#[cfg(all(test, unix))]
mod tests;
