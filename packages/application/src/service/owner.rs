use super::{
    CommandReply, Job, QueuedHandoffCancellation, change_feed,
    client_views::ClientViews,
    cloudflare_provisioning::CloudflareJobs,
    command_dispatch::{WaitingCohubWrite, WaitingIntent},
    conversation_history::HistoryReads,
    execution::ExecutionReplies,
    handoff,
    history_workers::HistoryWorkers,
    list_refresh::{ListWaiter, PendingListRefresh},
    mcp_configuration::{ConfigurationWorker, RemoteConfigBridge},
    runtime_catalog::CatalogWorker,
    shutdown_wait::ShutdownImpactWatch,
    tracked_submission::{SubmissionEvidenceScan, SubmissionSettlement},
    workspace_projection::WorkspaceJobs,
};
use crate::{
    Application, ApplicationReply, ClientViewId, Command, Error, ExecutionContext, Failure,
    Response, Revision,
    local::{
        OwnerEvent,
        attachments::StagedAttachments,
        reaping::{CloseGeneration, EXIT_REAP_WINDOW},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Wake, Waker},
    time::{Duration, Instant},
};

mod closing;

#[derive(Clone, Copy, Debug)]
enum ShutdownMode {
    Idle,
    Stop,
    Restart,
}

const SLOW_OWNER_STEP: Duration = Duration::from_millis(50);

struct OwnerStep {
    started: Instant,
    phase: &'static str,
    job: &'static str,
    command: Option<velune_application_api::CommandKind>,
    event: Option<OwnerEvent>,
    runtime_id: Option<String>,
    conversation_id_sha256: Option<String>,
    item_count: usize,
    wait_count: Option<usize>,
    #[cfg(all(test, unix))]
    eval_kind: Option<&'static str>,
}

impl OwnerStep {
    fn start(job: &Job, owner: &Owner) -> Self {
        #[cfg(all(test, unix))]
        let eval_kind = tests::eval_step_kind(job);
        let mut command = None;
        let mut event = None;
        let mut runtime_id = None;
        let mut conversation_id_sha256 = None;
        let mut item_count = 1;
        let mut wait_count = None;
        let (phase, job) = match job {
            Job::Execute(request) => {
                command = Some(request.command.kind());
                if let Some(target) = request.command.traits().diagnostic_target() {
                    runtime_id = Some(target.runtime_id.to_owned());
                    conversation_id_sha256 =
                        target.conversation_id.map(velune_telemetry::diagnostic_id);
                }
                ("owner_execute", "execute")
            }
            Job::SettleSubmission(_) => ("owner_execute", "settle_submission"),
            Job::Progress(progress) => {
                event = Some(*progress);
                if *progress == OwnerEvent::Changes {
                    let (count, single) = owner.watch_feed.diagnostic_work();
                    item_count = count;
                    wait_count = Some(owner.change_waits.len());
                    if let Some((runtime, id)) = single {
                        runtime_id = Some(runtime.to_owned());
                        conversation_id_sha256 = Some(velune_telemetry::diagnostic_id(id));
                    }
                }
                ("owner_event", "progress")
            }
            Job::CollaborationWake => ("owner_event", "collaboration_wake"),
            Job::Mcp { .. } => ("owner_execute", "mcp"),
            Job::McpContinuation(_) => ("owner_completion", "mcp"),
            Job::ExecutableContinuation(_) => ("owner_completion", "executable"),
            Job::ReaperContinuation(_) => ("owner_completion", "reaper"),
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            Job::StartLocalMcp { .. } => ("owner_execute", "start_local_mcp"),
            Job::AttachRemoteConfig { .. } => ("owner_execute", "attach_remote_config"),
            Job::BindMcpDevice { .. } => ("owner_execute", "bind_mcp_device"),
            Job::ListProjection(_) => ("owner_completion", "list_projection"),
            Job::HistoryFinished(history) => {
                if let super::history_workers::HistoryResult::Conversation(loaded) = &history.result
                {
                    runtime_id = Some(loaded.runtime_id().to_owned());
                    conversation_id_sha256 = Some(velune_telemetry::diagnostic_id(loaded.id()));
                }
                ("owner_completion", "history")
            }
            Job::StorageFinished(_) => ("owner_completion", "storage"),
            Job::CatalogFinished(_) => ("owner_completion", "catalog"),
            Job::CloudflareFinished(_) => ("owner_completion", "cloudflare"),
            Job::WorkspaceFinished(_) => ("owner_completion", "workspace"),
            Job::NativeConversationLaunch {
                runtime_id: runtime,
                conversation_id,
                ..
            } => {
                runtime_id = Some(runtime.clone());
                conversation_id_sha256 = Some(velune_telemetry::diagnostic_id(conversation_id));
                ("owner_execute", "native_conversation_launch")
            }
            Job::ShutdownImpact(_) => ("owner_execute", "shutdown_impact"),
            Job::WatchShutdownImpact(_) => ("owner_event", "watch_shutdown_impact"),
            Job::Close { .. } => ("owner_shutdown", "close"),
            Job::CloseForRestart(_) => ("owner_shutdown", "close_for_restart"),
        };
        Self {
            started: Instant::now(),
            phase,
            job,
            command,
            event,
            runtime_id,
            conversation_id_sha256,
            item_count,
            wait_count,
            #[cfg(all(test, unix))]
            eval_kind,
        }
    }
}

impl Drop for OwnerStep {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        #[cfg(all(test, unix))]
        if let Some(kind) = self.eval_kind {
            tests::record_eval_step(kind, elapsed);
        }
        if elapsed < SLOW_OWNER_STEP {
            return;
        }
        tracing::warn!(target: "velune_application", event = "slow_owner_step",
            phase = self.phase, job = self.job, command = ?self.command,
            owner_event = ?self.event, runtime_id = self.runtime_id.as_deref(), logical_conversation_id_sha256 = self.conversation_id_sha256.as_deref(),
            item_count = self.item_count as u64, wait_count = self.wait_count.map(|count| count as u64), elapsed_ms = elapsed.as_millis() as u64);
    }
}

struct OwnerWake {
    event: OwnerEvent,
    sender: mpsc::Sender<Job>,
    queued: AtomicBool,
}

type CloseContinuation = Box<dyn FnOnce(&mut Owner, Result<(), Failure>) + Send>;

struct ClosingReply {
    pending: BTreeSet<CloseGeneration>,
    result: Result<(), Failure>,
    complete: CloseContinuation,
}

impl Wake for OwnerWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.queued.swap(true, Ordering::AcqRel) {
            let _ = self.sender.send(Job::Progress(self.event));
        }
    }
}

pub(super) struct Owner {
    pub(super) application: Application,
    pub(super) owner_sender: mpsc::Sender<Job>,
    pub(super) queued_handoff_cancellations:
        Arc<Mutex<BTreeMap<String, QueuedHandoffCancellation>>>,
    pub(super) views: ClientViews,
    pub(super) sequence: u64,
    pub(super) revision: Revision,
    pub(super) history: HistoryWorkers,
    pub(super) catalogs: CatalogWorker,
    /// Clients waiting on each shared catalog read, by flight.
    pub(super) catalog_flights: BTreeMap<u64, Vec<super::runtime_catalog::RuntimeCatalogReply>>,
    pub(super) configuration_worker: ConfigurationWorker,
    pub(super) storage: super::storage::StorageWorker,
    pub(super) remote_config: Option<Arc<dyn RemoteConfigBridge>>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    local_mcp: Option<super::mcp_ipc::LocalMcp>,
    pub(super) cloudflare_jobs: CloudflareJobs,
    pub(super) workspace_jobs: WorkspaceJobs,
    pub(super) user_intents: VecDeque<WaitingIntent>,
    pub(super) cohub_write_waiters: VecDeque<WaitingCohubWrite>,
    pub(super) history_reads: HistoryReads,
    pub(super) executable_checks: Vec<super::executable_health::InFlightCheck>,
    pub(super) executable_check_id: u64,
    pub(super) pending_search_views: Vec<(ClientViewId, u64, bool)>,
    pub(super) pending_list_refresh: Option<PendingListRefresh>,
    /// List requests that need a scan the pending refresh does not cover.
    pub(super) deferred_list_waiters: Vec<ListWaiter>,
    pub(super) execution_replies: ExecutionReplies,
    pub(super) submission_evidence: SubmissionEvidenceScan,
    pub(super) submission_settlements: BTreeMap<String, SubmissionSettlement>,
    pub(super) handoff: handoff::HandoffState,
    pub(super) change_waits: Vec<change_feed::ChangeWait>,
    shutdown_watches: Vec<ShutdownImpactWatch>,
    pub(super) list_feed: change_feed::ListFeed,
    pub(super) watch_feed: change_feed::WatchFeed,
    pub(super) native_files: super::native_files::NativeFiles,
    wakes: BTreeMap<OwnerEvent, Arc<OwnerWake>>,
    deadlines: BTreeMap<OwnerEvent, Instant>,
    closing_replies: Vec<ClosingReply>,
    #[cfg(test)]
    receives: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    pub(super) on_list_projection: Option<super::storage::StorageCompletion>,
}

impl Owner {
    pub(super) fn new(
        mut application: Application,
        owner_sender: mpsc::Sender<Job>,
        queued_handoff_cancellations: Arc<Mutex<BTreeMap<String, QueuedHandoffCancellation>>>,
        history: HistoryWorkers,
        catalogs: CatalogWorker,
    ) -> Self {
        let configuration_worker = ConfigurationWorker::start()
            .expect("configuration worker must start with the application owner");
        let storage = super::storage::StorageWorker::start(owner_sender.clone())
            .expect("storage worker must start with the application owner");
        let revision = Revision(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64,
        );
        let wakes: BTreeMap<_, _> = OwnerEvent::ALL
            .into_iter()
            .map(|event| {
                (
                    event,
                    Arc::new(OwnerWake {
                        event,
                        sender: owner_sender.clone(),
                        queued: AtomicBool::new(false),
                    }),
                )
            })
            .collect();
        application.runtime.set_owner_wakers(
            wakes
                .iter()
                .map(|(&event, wake)| (event, Waker::from(wake.clone())))
                .collect(),
        );
        let native_files =
            super::native_files::NativeFiles::new(Waker::from(wakes[&OwnerEvent::Changes].clone()));
        Self {
            application,
            wakes,
            deadlines: BTreeMap::new(),
            closing_replies: Vec::new(),
            #[cfg(test)]
            receives: Default::default(),
            #[cfg(test)]
            on_list_projection: None,
            owner_sender,
            queued_handoff_cancellations,
            views: ClientViews::default(),
            sequence: 0,
            revision,
            history,
            catalogs,
            catalog_flights: BTreeMap::new(),
            configuration_worker,
            storage,
            remote_config: None,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            local_mcp: None,
            cloudflare_jobs: CloudflareJobs::default(),
            workspace_jobs: WorkspaceJobs::default(),
            user_intents: VecDeque::new(),
            cohub_write_waiters: VecDeque::new(),
            history_reads: HistoryReads::default(),
            pending_list_refresh: None,
            deferred_list_waiters: Vec::new(),
            executable_checks: Vec::new(),
            executable_check_id: 0,
            pending_search_views: Vec::new(),
            execution_replies: ExecutionReplies::default(),
            submission_evidence: SubmissionEvidenceScan::default(),
            submission_settlements: BTreeMap::new(),
            handoff: handoff::HandoffState::new(),
            change_waits: Vec::new(),
            shutdown_watches: Vec::new(),
            list_feed: change_feed::ListFeed::new(revision),
            watch_feed: change_feed::WatchFeed::default(),
            native_files,
        }
    }

    pub(super) fn execute(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: Command,
    ) -> Result<ApplicationReply, Failure> {
        self.execute_inner(view, context, command, false, None)
    }

    pub(super) fn execute_with_files(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: Command,
        files: Option<StagedAttachments>,
    ) -> Result<ApplicationReply, Failure> {
        self.execute_inner(view, context, command, false, files)
    }

    pub(super) fn execute_configuration(
        &mut self,
        expected_revision: Revision,
        command: Command,
    ) -> Result<ApplicationReply, Failure> {
        let view = ClientViewId("mcp-device-configuration".into());
        self.release_view(&view);
        let result = self.execute_inner(
            view.clone(),
            Some(ExecutionContext {
                expected_revision: Some(expected_revision),
            }),
            command,
            true,
            None,
        );
        self.release_view(&view);
        result
    }

    fn execute_inner(
        &mut self,
        view: ClientViewId,
        context: Option<ExecutionContext>,
        command: Command,
        device_configuration: bool,
        files: Option<StagedAttachments>,
    ) -> Result<ApplicationReply, Failure> {
        if let Command::ExportConversationTrajectory {
            runtime_id,
            conversation_id,
            options,
        } = &command
        {
            let response = self
                .application
                .export_conversation_trajectory(runtime_id, conversation_id, options)
                .map_err(Failure::from)?;
            return Ok(ApplicationReply {
                revision: self.revision,
                response,
                host_clock_unix_ms: None,
            });
        }
        let traits = command.traits();
        if context.is_some() && (traits.requires_revision() || device_configuration) {
            self.check_revision(context.as_ref())?;
        }
        if matches!(command, Command::ReleaseView) {
            self.release_view(&view);
            return Ok(ApplicationReply {
                revision: self.revision,
                response: Response::ReleaseView,
                host_clock_unix_ms: None,
            });
        }
        if let Command::SetObservedConversations { conversations } = command {
            self.set_observed_conversations(
                &view,
                context.is_some(),
                conversations
                    .into_iter()
                    .map(|conversation| (conversation.runtime_id, conversation.conversation_id))
                    .collect(),
            );
            return self.response_for(context.is_some(), Response::SetObservedConversations);
        }
        self.history_reads.invalidate_affected(&traits);
        let changes = traits.changes_shared_state();
        let workspace_generation = self.application.runtime.runtime_workspace_generation();
        let remote = context.is_some() && !device_configuration;
        let result = self.with_view(&view, remote, |application| {
            application.execute_command_with_files(command, remote, &view, files)
        });
        let unchanged_projects = matches!(
            &result,
            Ok(Response::ManageProjectLibrary(
                velune_application_api::ProjectLibraryResult::Changes { changed: false, .. }
            ))
        );
        if (changes && !unchanged_projects)
            || self.application.runtime.runtime_workspace_generation() != workspace_generation
        {
            self.revision.0 = self.revision.0.wrapping_add(1);
        }
        result.map(|response| ApplicationReply {
            revision: self.revision,
            response,
            host_clock_unix_ms: None,
        })
    }

    pub(super) fn check_revision(&self, context: Option<&ExecutionContext>) -> Result<(), Failure> {
        if context.and_then(|context| context.expected_revision) != Some(self.revision) {
            let mut error = Failure::new(
                velune_application_api::FailureClass::Stale,
                "配置或编辑依据已改变，请刷新后重试",
            );
            error.current_revision = Some(self.revision);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn response_for(
        &mut self,
        remote: bool,
        response: Response,
    ) -> Result<ApplicationReply, Failure> {
        let response = if remote {
            self.application.remote_response(response)?
        } else {
            response
        };
        Ok(ApplicationReply {
            revision: self.revision,
            response,
            host_clock_unix_ms: None,
        })
    }

    pub(super) fn run(
        &mut self,
        receiver: mpsc::Receiver<Job>,
        telemetry: Option<std::sync::Arc<velune_telemetry::ClientTelemetry>>,
    ) {
        self.schedule_codex_index_warmup();
        self.start_executable_refresh();
        for event in [
            OwnerEvent::Detached,
            OwnerEvent::Scheduled,
            OwnerEvent::Mcp,
            OwnerEvent::Restart,
            OwnerEvent::ForkRecovery,
        ] {
            self.signal(event);
        }
        loop {
            let now = Instant::now();
            self.deadlines.retain(|event, deadline| {
                if *deadline <= now {
                    self.wakes[event].wake_by_ref();
                    false
                } else {
                    true
                }
            });
            let job = match self.deadlines.values().copied().min() {
                Some(deadline) => {
                    receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                }
                None => receiver
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            #[cfg(test)]
            self.receives.fetch_add(1, Ordering::Relaxed);
            let handled_job = job.is_ok();
            let _step = job.as_ref().ok().map(|job| OwnerStep::start(job, self));
            let shutdown = matches!(job, Ok(Job::Close { .. } | Job::CloseForRestart(_)));
            let capture = (!shutdown).then(velune_agent_runtime::reaping::Capture::start);
            let mut exit = false;
            let updates_transcripts = match &job {
                Ok(Job::Execute(request)) => {
                    !matches!(*request.command, Command::AwaitChanges { .. })
                }
                Ok(Job::Progress(event)) => *event != OwnerEvent::Changes,
                Ok(
                    Job::ShutdownImpact(_)
                    | Job::WatchShutdownImpact(_)
                    | Job::AttachRemoteConfig { .. }
                    | Job::Close { .. }
                    | Job::CloseForRestart(_),
                )
                | Err(_) => false,
                _ => true,
            };
            match job {
                Ok(Job::Execute(request)) => {
                    let waiting = matches!(*request.command, Command::AwaitChanges { .. });
                    self.dispatch_command(request);
                    if waiting {
                        self.signal(OwnerEvent::Changes);
                    }
                }
                Ok(Job::SettleSubmission(settlement)) => {
                    self.settle_submission(settlement);
                }
                Ok(Job::Progress(event)) => {
                    self.wakes[&event].queued.swap(false, Ordering::AcqRel);
                    if let Some(telemetry) = &telemetry {
                        tracing::dispatcher::with_default(&telemetry.dispatch(), || {
                            self.advance_event(event)
                        });
                    } else {
                        self.advance_event(event);
                    }
                }
                Ok(Job::CollaborationWake) => {
                    for (caller, operation, reply) in
                        self.application.runtime.take_collaboration_calls()
                    {
                        self.handle_operation(caller, operation, reply);
                    }
                    self.signal(OwnerEvent::Mcp);
                }
                Ok(Job::Mcp {
                    caller,
                    operation,
                    reply,
                }) => {
                    self.handle_operation(caller, *operation, reply);
                    self.signal(OwnerEvent::Mcp);
                }
                Ok(Job::ExecutableContinuation(complete)) => complete(self),
                Ok(Job::ReaperContinuation(complete)) => {
                    complete(self);
                    self.signal(OwnerEvent::Sessions);
                }
                Ok(Job::McpContinuation(complete)) => {
                    complete(self);
                    self.signal(OwnerEvent::Mcp);
                }
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                Ok(Job::StartLocalMcp {
                    path,
                    helper,
                    reply,
                }) => {
                    let result = if self.local_mcp.is_some() {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::AlreadyExists,
                            "此宿主已启用本机 MCP",
                        ))
                    } else {
                        super::mcp_ipc::LocalMcp::start(
                            path.clone(),
                            self.application.runtime.stdio_handler(),
                        )
                        .map(|server| {
                            self.local_mcp = Some(server);
                            if let Some(helper) = helper {
                                self.application
                                    .runtime
                                    .register_local_mcp_resource(helper, path);
                            }
                        })
                    };
                    let _ = reply.send(result);
                }
                Ok(Job::AttachRemoteConfig { bridge, reply }) => {
                    self.remote_config = Some(bridge);
                    let _ = reply.send(());
                }
                Ok(Job::BindMcpDevice { device, reply }) => {
                    self.application.runtime.bind_mcp_device(device);
                    self.signal(OwnerEvent::Mcp);
                    let _ = reply.send(());
                }
                Ok(Job::ListProjection(complete)) => complete(self),
                Ok(Job::StorageFinished(complete)) => complete(self),
                Ok(Job::HistoryFinished(history)) => self.finish_history(*history),
                Ok(Job::CatalogFinished(catalog)) => self.finish_runtime_catalog(*catalog),
                Ok(Job::CloudflareFinished(finished)) => self.finish_cloudflare(*finished),
                Ok(Job::WorkspaceFinished(finished)) => self.finish_workspace_work(*finished),
                Ok(Job::NativeConversationLaunch {
                    runtime_id,
                    conversation_id,
                    reply,
                }) => {
                    let launch = self
                        .application
                        .runtime
                        .native_conversation_launch(&runtime_id, &conversation_id)
                        .map_err(Failure::from);
                    let _ = reply.send(launch);
                }
                Ok(Job::ShutdownImpact(reply)) => {
                    let _ = reply.send(self.assess_shutdown());
                }
                Ok(Job::WatchShutdownImpact(watch)) => {
                    self.shutdown_watches.push(watch);
                }
                Ok(Job::Close { stop_work, reply }) => {
                    let mode = if stop_work {
                        ShutdownMode::Stop
                    } else {
                        ShutdownMode::Idle
                    };
                    exit = self.close_application(mode, reply);
                }
                Ok(Job::CloseForRestart(reply)) => {
                    exit = self.close_application(ShutdownMode::Restart, reply);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => exit = true,
            }
            if !exit {
                self.resume_user_intents();
                self.resume_cohub_writes();
            }
            if updates_transcripts {
                self.transcript_state_changed();
            }
            if let Some(capture) = capture {
                self.application.runtime.reap_resources(capture.finish());
            }
            if exit {
                break;
            }
            self.schedule_turn_failures();
            if handled_job {
                self.publish_shutdown_impact();
            }
        }
    }

    pub(super) fn signal(&self, event: OwnerEvent) {
        self.wakes[&event].wake_by_ref();
    }

    fn advance_event(&mut self, event: OwnerEvent) {
        let deadline = match event {
            OwnerEvent::Sessions => {
                self.history_reads
                    .observe_writer_closures(&self.application.runtime);
                self.finish_close_replies();
                let deadline = self.application.runtime.advance_session_events();
                self.finish_reaping_reads();
                self.schedule_queued_attachment_work();
                self.finish_execution_commands();
                self.observe_submission_queue(false);
                if self.has_queued_handoffs() {
                    self.signal(OwnerEvent::Handoff);
                }
                if self.application.runtime.detached_work_waiting() {
                    self.signal(OwnerEvent::Detached);
                }
                deadline
            }
            OwnerEvent::Detached => {
                let deadline = self.application.runtime.advance_detached_events();
                self.finish_detached_reads();
                deadline
            }
            OwnerEvent::Cohub => {
                self.application.runtime.advance_cohub_observations();
                self.observe_submission_queue(false);
                self.schedule_cohub_observation();
                if self.application.runtime.observes_cohub_history() {
                    self.schedule_cohub_liveness(self.owner_sender.clone());
                }
                self.application
                    .runtime
                    .cohub_observation_deadline()
                    .into_iter()
                    .chain(self.application.runtime.cohub_liveness_deadline())
                    .min()
            }
            OwnerEvent::Mcp => {
                self.application.runtime.advance_mcp_events();
                let deadline = self.application.runtime.advance_mcp_resumes();
                self.finish_execution_commands();
                deadline
            }
            OwnerEvent::Resources => {
                self.application.runtime.advance_resource_events();
                None
            }
            OwnerEvent::Scheduled => self.application.runtime.advance_scheduled_events(),
            OwnerEvent::Restart => {
                self.application.runtime.advance_restart_resume();
                self.observe_submission_queue(true);
                None
            }
            OwnerEvent::Handoff => {
                self.advance_handoff_summaries();
                self.advance_queued_handoffs();
                self.handoff_deadline()
            }
            OwnerEvent::ForkRecovery => self.schedule_handoff_fork_recovery(),
            OwnerEvent::ExternalData => self.application.runtime.advance_external_data(),
            OwnerEvent::ExecutableHealth => {
                self.list_feed.advance();
                None
            }
            OwnerEvent::Changes => {
                if self.application.runtime.take_project_origin_changes() {
                    self.list_feed.advance();
                }
                self.advance_change_waits();
                self.change_deadline()
            }
            OwnerEvent::Leases => {
                self.expire_observation_leases(Instant::now());
                self.observation_deadline()
            }
            OwnerEvent::SubmissionSettlement => self.advance_submission_settlements(),
        };
        self.arm(event, deadline);
    }
}

#[cfg(test)]
mod tests;
