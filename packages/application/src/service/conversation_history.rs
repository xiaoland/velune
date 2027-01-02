use super::{
    CommandReply, Job,
    execution::{LiveExecution, StagedLiveCommand},
    history_workers::{HistoryJob, HistoryWork},
    owner::Owner,
};
use crate::{
    ApplicationReply, ClientViewId, Command, Error, ExecutionContext, Failure, Response,
    local::{
        CoreRuntime, Focus, Login,
        conversation_history::{ConversationRead, LoadedConversationHistory},
        live::SourceRefreshOutcome,
    },
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::mpsc,
    time::Instant,
};
use velune_agent_runtime::probe::ProbeCancellation;
use velune_application_api::FailureClass;

mod completion;
mod deferred;
mod fork;
mod read_backoff;

struct PendingHistory {
    view: ClientViewId,
    view_created: u64,
    runtime_id: String,
    conversation_id: String,
    affected_ids: Vec<String>,
    invalidated: bool,
    writer_closed_during_read: bool,
    context: Option<ExecutionContext>,
    purpose: HistoryPurpose,
    reply: HistoryReplies,
    refresh_read: bool,
    read_generation: Option<u64>,
    source_generation: Option<u64>,
    joined_refreshes: Vec<JoinedRefresh>,
    retry_identity: Option<crate::local::conversation_history::HistoryReadIdentity>,
}

struct JoinedRefresh {
    view_created: u64,
    request: StartHistoryRequest,
}

pub(super) struct StartHistoryRequest {
    pub(super) view: ClientViewId,
    pub(super) context: Option<ExecutionContext>,
    pub(super) runtime_id: String,
    pub(super) id: String,
    pub(super) purpose: HistoryPurpose,
    pub(super) reply: HistoryReplies,
    pub(super) completion: mpsc::Sender<Job>,
}

pub(super) struct HistoryReplies {
    primary: CommandReply,
    joined: Vec<CommandReply>,
}

impl From<CommandReply> for HistoryReplies {
    fn from(primary: CommandReply) -> Self {
        Self {
            primary,
            joined: Vec::new(),
        }
    }
}

impl HistoryReplies {
    fn join(&mut self, other: Self) {
        self.joined.push(other.primary);
        self.joined.extend(other.joined);
    }

    fn send(self, result: Result<ApplicationReply, Failure>) {
        for reply in self.joined {
            let _ = reply.send(result.clone());
        }
        let _ = self.primary.send(result);
    }
}

pub(super) enum HistoryPurpose {
    ReadConversation,
    BrowsePage {
        before: Option<String>,
        retain: bool,
    },
    Retry(Box<Command>),
    Refresh,
    FollowSource(u64),
    Submit(SubmissionContinuation),
}

pub(super) struct SubmissionContinuation {
    pub(super) command: Box<Command>,
    pub(super) execution: Option<LiveExecution>,
    pub(super) cancellation: Option<ProbeCancellation>,
}

#[derive(Default)]
pub(super) struct HistoryReads {
    pub(super) cohub_writes: std::collections::BTreeSet<String>,
    pending: BTreeMap<u64, PendingHistory>,
    backoff: read_backoff::ReadBackoff,
    forks: BTreeMap<u64, fork::PendingFork>,
    waiting_forks: BTreeMap<String, VecDeque<fork::WaitingFork>>,
    deferred: deferred::DeferredHistory,
    detached: Vec<(u64, StartHistoryRequest)>,
    reaping: Vec<(u64, StartHistoryRequest)>,
}

impl HistoryReads {
    pub(super) fn pending_forks(&self) -> impl Iterator<Item = (u64, &str, &str)> {
        self.forks
            .iter()
            .map(|(&id, fork)| (id, fork.runtime_id.as_str(), fork.conversation_id.as_str()))
    }

    pub(super) fn observe_writer_closures(&mut self, runtime: &CoreRuntime) {
        for pending in self.pending.values_mut() {
            pending.writer_closed_during_read |= !matches!(
                runtime.conversation_reaping(&pending.runtime_id, &pending.conversation_id),
                Ok(false)
            );
        }
    }

    pub(super) fn invalidate_affected(
        &mut self,
        traits: &velune_application_api::CommandTraits<'_>,
    ) {
        for pending in self.pending.values_mut() {
            pending.invalidated |= traits.affects_history(&pending.affected_ids);
        }
    }

    pub(super) fn invalidate_written(&mut self, includes: impl Fn(&str) -> bool) {
        for pending in self.pending.values_mut() {
            pending.invalidated |= pending.affected_ids.iter().any(|id| includes(id));
        }
    }
}

impl Owner {
    pub(super) fn start_edit_history(&mut self, staged: StagedLiveCommand) {
        let StagedLiveCommand {
            execution,
            view,
            context,
            command,
            ..
        } = &staged;
        if context.is_some()
            && command.traits().requires_revision()
            && let Err(error) = self.check_revision(context.as_ref())
        {
            let _ = staged.reply.send(Err(error));
            return;
        }
        let read = self.with_view(view, context.is_some(), |application| {
            application.runtime.serve(
                Focus::Conversation(execution.conversation_id.clone()),
                Login::Blocks,
                |core| match command {
                    Command::EditMessage {
                        runtime_id,
                        conversation_id,
                        message_id,
                        placement,
                        target_runtime_id,
                        expected_revision,
                        ..
                    } => core.prepare_edit_read(
                        runtime_id,
                        conversation_id,
                        message_id,
                        *placement,
                        target_runtime_id.as_deref(),
                        expected_revision.as_deref(),
                    ),
                    Command::DeleteUserMessage {
                        runtime_id,
                        conversation_id,
                        message_id,
                        expected_revision,
                        ..
                    } => core
                        .prepare_delete_source_read(
                            runtime_id,
                            conversation_id,
                            message_id,
                            expected_revision,
                        )
                        .map(|read| read.map(crate::local::editing::EditRead::Sources)),
                    _ => unreachable!("history mutation route"),
                },
            )
        });
        match read {
            Ok(Some(read)) => {
                let incarnation = self.views.incarnation(view).expect("edit view");
                self.schedule_history_task(Box::new(move |availability| {
                    let loaded = availability.and_then(|_| read.load().map_err(Failure::from));
                    Box::new(move |owner| {
                        let loaded = loaded.and_then(|loaded| {
                            if owner.views.is_current(&staged.view, incarnation) {
                                Ok(loaded)
                            } else {
                                Err(Failure::new(
                                    FailureClass::Stale,
                                    "编辑准备期间会话视图已改变，请重试",
                                ))
                            }
                        });
                        match loaded {
                            Ok(loaded) => {
                                owner.application.runtime.set_edit_read(Some(loaded));
                                owner.execute_live_command(staged);
                                owner.application.runtime.set_edit_read(None);
                            }
                            Err(error) => {
                                let _ = staged.reply.send(Err(error));
                            }
                        }
                    })
                }));
            }
            Ok(None) => self.execute_live_command(staged),
            Err(error) => {
                let _ = staged.reply.send(Err(Failure::from(error)));
            }
        }
    }

    pub(super) fn start_history(&mut self, mut request: StartHistoryRequest) {
        if !matches!(request.purpose, HistoryPurpose::Submit(_)) {
            match self
                .application
                .runtime
                .conversation_read_address(&request.runtime_id, &request.id)
            {
                Ok(address) => {
                    if request.id != address.logical_id {
                        request.id = address.logical_id;
                        request.runtime_id = address.source_runtime_id;
                    }
                }
                Err(error) => {
                    self.postpone_source_request(&request);
                    request.reply.send(Err(Failure::from(error)));
                    return;
                }
            }
        }
        match self
            .application
            .runtime
            .conversation_reaping(&request.runtime_id, &request.id)
        {
            Ok(true) => {
                self.ensure_view(&request.view, request.context.is_some());
                let created = self
                    .views
                    .incarnation(&request.view)
                    .expect("view was inserted");
                self.history_reads.reaping.push((created, request));
                return;
            }
            Err(error) => {
                self.postpone_source_request(&request);
                request.reply.send(Err(Failure::from(error)));
                return;
            }
            Ok(false) => {}
        }
        if matches!(
            request.purpose,
            HistoryPurpose::ReadConversation | HistoryPurpose::Refresh
        ) {
            self.application
                .runtime
                .request_detached_turn_connection(&request.id);
            match self
                .application
                .runtime
                .detached_turn_connection_pending(&request.id)
            {
                Ok(true) => {
                    self.ensure_view(&request.view, false);
                    let created = self
                        .views
                        .incarnation(&request.view)
                        .expect("view was inserted");
                    self.history_reads.detached.push((created, request));
                    return;
                }
                Ok(false) => {}
                Err(error) => {
                    request.reply.send(Err(Failure::from(error)));
                    return;
                }
            }
        }
        self.start_history_read(request);
    }

    fn postpone_source_request(&mut self, request: &StartHistoryRequest) {
        if let HistoryPurpose::FollowSource(generation) = request.purpose {
            self.application.runtime.settle_source_refresh_for(
                &request.runtime_id,
                &request.id,
                generation,
                SourceRefreshOutcome::Postponed,
            );
        }
    }

    pub(super) fn finish_reaping_reads(&mut self) {
        for (created, request) in std::mem::take(&mut self.history_reads.reaping) {
            if self.views.is_current(&request.view, created) {
                self.start_history(request);
            } else {
                self.postpone_source_request(&request);
                request
                    .reply
                    .send(Err(Failure::new(FailureClass::Stale, "会话视图已经关闭")));
            }
        }
    }

    pub(super) fn finish_detached_reads(&mut self) {
        for (created, request) in std::mem::take(&mut self.history_reads.detached) {
            if !self.views.is_current(&request.view, created) {
                request.reply.send(Err(Failure::new(
                    FailureClass::Stale,
                    "已切换会话视图，远端轮次连接结果已过期",
                )));
                continue;
            }
            match self
                .application
                .runtime
                .detached_turn_connection_pending(&request.id)
            {
                Ok(true) => self.history_reads.detached.push((created, request)),
                Ok(false) => self.start_history_read(request),
                Err(error) => {
                    request.reply.send(Err(Failure::from(error)));
                }
            }
        }
    }

    /// Answers a retried composer read from the history page already on screen.
    fn history_page_retry(
        &mut self,
        view: &ClientViewId,
        remote: bool,
        id: &str,
        command: &Command,
    ) -> Option<Result<ApplicationReply, Failure>> {
        if !matches!(
            command,
            Command::ReadComposerTargetBasis { .. } | Command::ReadComposerTargetIdentity { .. }
        ) {
            return None;
        }
        let basis =
            self.with_view(view, remote, |application| {
                let owner = application.composer.owner_id();
                application.runtime.serve(
                    Focus::Conversation(id.to_owned()),
                    Login::Allows,
                    |core| match command {
                        Command::ReadComposerTargetBasis { request, choices } => core
                            .history_page_composer_basis(request.clone(), owner, choices.clone())
                            .map(|basis| basis.map(Response::ReadComposerTargetBasis)),
                        Command::ReadComposerTargetIdentity { request } => core
                            .history_page_composer_identity(request, owner)
                            .map(|identity| identity.map(Response::ReadComposerTargetIdentity)),
                        _ => unreachable!("this retry can use the history page"),
                    },
                )
            });
        match basis {
            Ok(None) => None,
            Ok(Some(response)) => Some(self.response_for(remote, response)),
            Err(error) => Some(Err(Failure::from(error))),
        }
    }

    fn start_history_read(&mut self, request: StartHistoryRequest) {
        let StartHistoryRequest {
            view,
            context,
            runtime_id,
            id,
            purpose,
            reply,
            completion,
        } = request;
        let remote = context.is_some();
        let source_generation = match &purpose {
            HistoryPurpose::FollowSource(generation) => Some(*generation),
            _ => None,
        };
        let is_refresh = matches!(
            purpose,
            HistoryPurpose::Refresh | HistoryPurpose::FollowSource(_)
        );
        let is_retry = matches!(purpose, HistoryPurpose::Retry(_));
        if let HistoryPurpose::Submit(submission) = &purpose
            && let Err(error) = crate::local::CoreRuntime::verify_submission_cancellation(
                submission.cancellation.as_ref(),
            )
        {
            reply.send(Err(Failure::from(error)));
            return;
        }
        if let HistoryPurpose::Retry(command) = &purpose
            && let Some(result) = self.history_page_retry(&view, remote, &id, command)
        {
            reply.send(result);
            return;
        }
        let mut read_generation = None;
        let prepared = self.with_view(&view, remote, |application| {
            application
                .runtime
                .serve(Focus::Conversation(id.clone()), Login::Allows, |core| {
                    read_generation = core.source_refresh_generation(&id);
                    if matches!(purpose, HistoryPurpose::Submit(_)) {
                        core.prepare_submission_history(&runtime_id, &id)
                    } else if let HistoryPurpose::BrowsePage { before, retain } = &purpose {
                        core.prepare_conversation_history_page(
                            &runtime_id,
                            &id,
                            before.as_deref(),
                            *retain,
                        )
                    } else if source_generation.is_some() {
                        core.prepare_source_refresh(&runtime_id, &id)
                    } else if is_refresh {
                        core.prepare_conversation_refresh(&runtime_id, &id)
                    } else if is_retry {
                        core.prepare_conversation_present(&runtime_id, &id)
                    } else {
                        core.prepare_conversation_read(&runtime_id, &id)
                    }
                })
        });
        let sequence = self.sequence;
        let view_created = self
            .views
            .incarnation(&view)
            .expect("history read has a client view");
        match prepared {
            Ok(ConversationRead::PageUnavailable) => {
                reply.send(self.response_for(remote, Response::ReadConversationHistoryPage(None)));
            }
            Ok(ConversationRead::Load(request)) => {
                if let Some(in_flight) = self
                    .history_reads
                    .pending
                    .values_mut()
                    .find(|pending| pending.conversation_id == id)
                {
                    if in_flight.refresh_read
                        && in_flight.runtime_id == runtime_id
                        && !in_flight.invalidated
                        && let Some(generation) = source_generation
                    {
                        // A refresh already validating this generation can also
                        // satisfy the watch. A newer event needs its own read.
                        if in_flight.read_generation == Some(generation) {
                            in_flight.source_generation = Some(generation);
                        } else {
                            self.application.runtime.settle_source_refresh_for(
                                &runtime_id,
                                &id,
                                generation,
                                SourceRefreshOutcome::Postponed,
                            );
                        }
                        return;
                    }
                    self.history_reads.deferred.wait(
                        in_flight,
                        view_created,
                        StartHistoryRequest {
                            view,
                            context,
                            runtime_id,
                            id,
                            purpose,
                            reply,
                            completion,
                        },
                    );
                    return;
                }
                let retry_identity = purpose.read_backoff_identity(&request);
                if let Some(failure) = self.history_reads.backoff.blocked(
                    &purpose,
                    &runtime_id,
                    &id,
                    retry_identity.as_ref(),
                    Instant::now(),
                ) {
                    if let Some(generation) = source_generation {
                        self.application.runtime.settle_source_refresh_for(
                            &runtime_id,
                            &id,
                            generation,
                            SourceRefreshOutcome::Postponed,
                        );
                    }
                    reply.send(Err(failure));
                    return;
                }
                let affected_ids = request.affected_ids();
                let refresh_read =
                    is_refresh || matches!(purpose, HistoryPurpose::ReadConversation);
                let job = HistoryJob {
                    completion,
                    id: sequence,
                    work: HistoryWork::Conversation(*request),
                    queued_at: Instant::now(),
                    dispatch: tracing::dispatcher::get_default(Clone::clone),
                    span: tracing::Span::current(),
                };
                let accepted = if source_generation.is_some() {
                    self.history.maintenance.try_send(job).is_ok()
                } else {
                    self.history.foreground.send(job).is_ok()
                };
                if !accepted {
                    if let Some(generation) = source_generation {
                        self.application.runtime.settle_source_refresh_for(
                            &runtime_id,
                            &id,
                            generation,
                            SourceRefreshOutcome::Postponed,
                        );
                    }
                    reply.send(Err(Failure::new(
                        FailureClass::Unavailable,
                        "会话历史读取服务不可用，请重新连接应用执行端",
                    )
                    .with_code("history_worker_unavailable")));
                    return;
                }
                self.application.runtime.begin_history_read(&id);
                self.history_reads.pending.insert(
                    sequence,
                    PendingHistory {
                        view,
                        view_created,
                        runtime_id,
                        conversation_id: id,
                        affected_ids,
                        invalidated: false,
                        writer_closed_during_read: false,
                        context,
                        purpose,
                        reply,
                        refresh_read,
                        read_generation,
                        source_generation,
                        joined_refreshes: Vec::new(),
                        retry_identity,
                    },
                );
            }
            Ok(ConversationRead::Ready(snapshot)) => {
                if let Some(generation) = source_generation {
                    self.application.runtime.settle_source_refresh_for(
                        &runtime_id,
                        &id,
                        generation,
                        SourceRefreshOutcome::Postponed,
                    );
                }
                let result = match purpose {
                    HistoryPurpose::ReadConversation => {
                        self.history_response(*snapshot, remote, true)
                    }
                    HistoryPurpose::Submit(_) => {
                        unreachable!("submission does not deliver a browse snapshot")
                    }
                    HistoryPurpose::BrowsePage { .. } => {
                        let page =
                            snapshot
                                .snapshot
                                .map(|snapshot| crate::ConversationHistoryPage {
                                    older_cursor: snapshot.older_cursor.clone(),
                                    composer_target_basis: None,
                                    snapshot,
                                });
                        self.history_page_response(&view, remote, page, true)
                    }
                    HistoryPurpose::Retry(command) => self.execute(view, context, *command),
                    HistoryPurpose::Refresh => {
                        self.response_for(remote, Response::OpenConversation(*snapshot))
                    }
                    HistoryPurpose::FollowSource(_) => Ok(ApplicationReply {
                        revision: self.revision,
                        response: Response::ReleaseView,
                        host_clock_unix_ms: None,
                    }),
                };
                reply.send(result);
            }
            Ok(ConversationRead::Present) => {
                let purpose = match purpose {
                    HistoryPurpose::Submit(submission) => {
                        self.continue_submission(view, context, id, submission, reply.primary);
                        return;
                    }
                    purpose => purpose,
                };
                if let Some(generation) = source_generation {
                    self.application.runtime.settle_source_refresh_for(
                        &runtime_id,
                        &id,
                        generation,
                        SourceRefreshOutcome::Postponed,
                    );
                }
                let result = match purpose {
                    HistoryPurpose::Retry(command) => self.execute(view, context, *command),
                    HistoryPurpose::Refresh => unreachable!("refresh returns Ready or Load"),
                    HistoryPurpose::FollowSource(_) => Ok(ApplicationReply {
                        revision: self.revision,
                        response: Response::ReleaseView,
                        host_clock_unix_ms: None,
                    }),
                    HistoryPurpose::ReadConversation => {
                        unreachable!("ReadConversation requests Ready, not Present")
                    }
                    HistoryPurpose::Submit(_) => unreachable!("submission handled above"),
                    HistoryPurpose::BrowsePage { .. } => {
                        unreachable!("history page has separate delivery")
                    }
                };
                reply.send(result);
            }
            Err(error) => {
                if let Some(generation) = source_generation {
                    self.application.runtime.settle_source_refresh_for(
                        &runtime_id,
                        &id,
                        generation,
                        SourceRefreshOutcome::Postponed,
                    );
                }
                reply.send(Err(Failure::from(error)));
            }
        }
    }

    fn history_page_response(
        &mut self,
        view: &ClientViewId,
        remote: bool,
        mut page: Option<crate::ConversationHistoryPage>,
        first: bool,
    ) -> Result<ApplicationReply, Failure> {
        if first && let Some(page) = &mut page {
            let snapshot = &page.snapshot;
            page.composer_target_basis = self.with_view(view, remote, |application| {
                let id = snapshot.conversation.id.clone();
                let owner = application.composer.owner_id();
                let choices = application
                    .composer
                    .target(&velune_application_api::ComposerContextKey::Conversation {
                        owner_id: owner.clone(),
                        conversation_id: id.clone(),
                    })
                    .map(|target| target.choices);
                application
                    .runtime
                    .serve(Focus::Conversation(id), Login::Allows, |core| {
                        core.first_window_composer_basis(snapshot, owner, choices)
                    })
                    .ok()
                    .flatten()
            });
        }
        self.response_for(remote, Response::ReadConversationHistoryPage(page))
    }

    pub(super) fn schedule_source_refresh(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        completion: mpsc::Sender<Job>,
    ) {
        let remote = context.is_some();
        let request = self.with_view(&view, remote, |application| {
            application.runtime.take_source_refresh()
        });
        self.submit_source_refresh(view, context, completion, request);
    }

    pub(super) fn submit_source_refresh(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        completion: mpsc::Sender<Job>,
        request: Option<(String, String, u64)>,
    ) {
        let Some((id, runtime_id, generation)) = request else {
            return;
        };
        let (reply, receiver) = mpsc::channel();
        drop(receiver);
        self.start_history(StartHistoryRequest {
            view,
            context,
            runtime_id,
            id,
            purpose: HistoryPurpose::FollowSource(generation),
            reply: CommandReply::from(reply).into(),
            completion,
        });
    }
}
