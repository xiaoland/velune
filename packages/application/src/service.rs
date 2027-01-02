use crate::local::{
    Focus, Login,
    conversation_history::{ConversationHistoryRequest, LoadedConversationHistory},
    list_refresh::{ListRefresh, ListWant, ListWindowRead, LoadedHistoryIndex, LoadedListWindow},
};
use crate::{
    Application, ApplicationReply, ClientView, ClientViewId, Command, Error, ExecutionContext,
    Failure, FailureClass, Options, Response, Revision,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::Waker,
    time::{Duration, Instant},
};
use tokio::sync::broadcast;
use velune_agent_runtime::creation::Retained;
use velune_agent_runtime::probe::ProbeCancellation;
mod change_feed;
mod client_views;
mod cloudflare_provisioning;
mod command_dispatch;
mod conversation_history;
mod executable_health;
mod execution;
mod file_staging;
mod first_turn;
mod handoff;
mod history_dispatch;
mod history_workers;
mod saved_composer_send;
mod search_failure;
mod tracked_submission;
use search_failure::unsettled_search_failure;
use tracked_submission::SubmissionSettlement;
#[cfg(test)]
mod intent_tests;

#[cfg(test)]
fn test_list_every_origin(app: &ApplicationService, view: &ClientViewId) {
    app.execute(
        view.clone(),
        Command::SetConversationBrowserPreferences {
            preferences: crate::config::ConversationBrowserPreferences {
                // Fixtures here carry no origin evidence (cold rows are unparsed).
                initiator: Some(crate::config::ConversationInitiatorFilter::All),
                ..Default::default()
            },
        },
    )
    .unwrap();
}

/// Adds a Cohub Space to the project library the way the user does, and returns the
/// project id its sessions are listed under.
#[cfg(test)]
fn test_adopt_cohub_space(
    app: &ApplicationService,
    view: &ClientViewId,
    runtime_id: &str,
    space_id: &str,
    name: &str,
) -> String {
    use velune_application_api::{
        ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult, ProjectLocationInput,
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let manage = |operation| {
        let Response::ManageProjectLibrary(result) = app
            .execute(view.clone(), Command::ManageProjectLibrary { operation })
            .unwrap()
        else {
            panic!("expected a project library result");
        };
        result
    };
    let location = loop {
        // The account's Spaces arrive with the first read of the list.
        app.execute(view.clone(), Command::ReadConfiguration)
            .unwrap();
        let confirm = app.execute(
            view.clone(),
            Command::ManageProjectLibrary {
                operation: ProjectLibraryOperation::ConfirmLocation {
                    input: ProjectLocationInput::CohubSpace {
                        runtime_id: runtime_id.into(),
                        space_id: space_id.into(),
                    },
                },
            },
        );
        match confirm {
            Ok(Response::ManageProjectLibrary(ProjectLibraryResult::ConfirmedLocation {
                location,
            })) => break location,
            Ok(_) => panic!("expected a confirmed Space"),
            Err(error) => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the Space was never confirmed: {error}"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    };
    let ProjectLibraryResult::Library {
        library: snapshot, ..
    } = manage(ProjectLibraryOperation::Read)
    else {
        panic!("expected the library");
    };
    let ProjectLibraryResult::Library {
        selected_project_id: Some(project_id),
        ..
    } = manage(ProjectLibraryOperation::Edit {
        revision: snapshot.revision,
        edit: ProjectLibraryEdit::Create {
            name: name.into(),
            location: Some(location),
            match_clues: false,
        },
    })
    else {
        panic!("expected the created project");
    };
    project_id
}

mod list_refresh;
mod mcp_configuration;
mod native_files;
pub use mcp_configuration::RemoteConfigBridge;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod mcp_ipc;
mod owner;
mod runtime_catalog;
mod shutdown_wait;
mod storage;
mod workspace_projection;

use cloudflare_provisioning::FinishedCloudflare;
use handoff::{HandoffRequirementFacts, PreparedHandoffSummary};
pub(crate) use history_workers::WorkerContext;
use history_workers::{FinishedHistory, HistoryJob, HistoryWork, HistoryWorkers};
use owner::Owner;
use runtime_catalog::{CatalogWorker, FinishedCatalog};
pub use shutdown_wait::ShutdownImpactWait;
use shutdown_wait::ShutdownImpactWatch;
use velune_application_api::{RuntimeCatalogTarget, ShutdownImpact};

#[derive(Clone)]
pub struct ApplicationService {
    sender: mpsc::Sender<Job>,
    session_waker: Waker,
    native_user_messages: broadcast::WeakSender<String>,
    mcp_events: tokio::sync::watch::Receiver<()>,
    queued_handoff_cancellations: Arc<Mutex<BTreeMap<String, QueuedHandoffCancellation>>>,
}

pub struct NativeUserMessageWake {
    pub conversation_id: Option<String>,
}

pub struct NativeUserMessageEvents(tokio::sync::Mutex<broadcast::Receiver<String>>);

impl NativeUserMessageEvents {
    pub async fn next(&self) -> Option<NativeUserMessageWake> {
        let mut receiver = self.0.lock().await;
        let conversation_id = match receiver.recv().await {
            Ok(id) => Some(id),
            Err(broadcast::error::RecvError::Lagged(_)) => {
                *receiver = receiver.resubscribe();
                None
            }
            Err(broadcast::error::RecvError::Closed) => return None,
        };
        Some(NativeUserMessageWake { conversation_id })
    }
}

struct QueuedHandoffCancellation {
    conversation_id: String,
    queued_message_id: String,
    flag: ProbeCancellation,
}

#[derive(Clone, Default)]
pub struct SubmissionCancellation {
    flag: ProbeCancellation,
    wakers: Arc<Mutex<Vec<Waker>>>,
}

impl SubmissionCancellation {
    pub fn cancel(&self) {
        self.flag.cancel();
        let wakers = std::mem::take(&mut *self.wakers.lock().unwrap());
        for waker in wakers {
            waker.wake();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.is_cancelled()
    }

    fn register(&self, waker: &Waker) -> ProbeCancellation {
        let mut wakers = self.wakers.lock().unwrap();
        if self.is_cancelled() {
            drop(wakers);
            waker.wake_by_ref();
        } else if !wakers.iter().any(|current| current.will_wake(waker)) {
            wakers.push(waker.clone());
        }
        self.flag.clone()
    }
}

struct CommandRequest {
    view: ClientView,
    context: Option<ExecutionContext>,
    command: Box<Command>,
    cancellation: Option<ProbeCancellation>,
    queued_at: Instant,
    history_completion: mpsc::Sender<Job>,
    dispatch: tracing::Dispatch,
    span: tracing::Span,
    reply: CommandReply,
}

enum Job {
    Execute(CommandRequest),
    SettleSubmission(SubmissionSettlement),
    Progress(crate::local::OwnerEvent),
    CollaborationWake,
    Mcp {
        caller: crate::local::McpCaller,
        operation: Box<crate::local::collaboration::Operation>,
        reply: tokio::sync::oneshot::Sender<velune_mcp::Result>,
    },
    McpContinuation(Box<dyn FnOnce(&mut Owner) + Send>),
    ExecutableContinuation(Box<dyn FnOnce(&mut Owner) + Send>),
    ReaperContinuation(Box<dyn FnOnce(&mut Owner) + Send>),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    StartLocalMcp {
        path: std::path::PathBuf,
        helper: Option<String>,
        reply: mpsc::Sender<std::io::Result<()>>,
    },
    AttachRemoteConfig {
        bridge: Arc<dyn RemoteConfigBridge>,
        reply: mpsc::Sender<()>,
    },
    BindMcpDevice {
        device: String,
        reply: mpsc::Sender<()>,
    },
    HistoryFinished(Box<FinishedHistory>),
    StorageFinished(storage::StorageCompletion),
    ListProjection(Box<dyn FnOnce(&mut Owner) + Send>),
    CatalogFinished(Box<FinishedCatalog>),
    CloudflareFinished(Box<FinishedCloudflare>),
    WorkspaceFinished(Box<workspace_projection::FinishedWorkspace>),
    ShutdownImpact(mpsc::Sender<ShutdownImpact>),
    WatchShutdownImpact(ShutdownImpactWatch),
    NativeConversationLaunch {
        runtime_id: String,
        conversation_id: String,
        reply: mpsc::Sender<Result<crate::local::NativeConversationLaunch, Failure>>,
    },
    Close {
        stop_work: bool,
        reply: mpsc::Sender<Result<(), Failure>>,
    },
    CloseForRestart(mpsc::Sender<Result<(), Failure>>),
}

type CommandResult = Result<ApplicationReply, Failure>;
type CommandTap = Arc<dyn Fn(&CommandResult) + Send + Sync>;

#[derive(Debug, Clone, Copy)]
struct CommandReplyClosed;

#[derive(Clone)]
struct CommandReply {
    sender: mpsc::Sender<CommandResult>,
    taps: Vec<CommandTap>,
}

impl CommandReply {
    fn send(&self, result: CommandResult) -> Result<(), CommandReplyClosed> {
        for tap in &self.taps {
            tap(&result);
        }
        self.sender.send(result).map_err(|_| CommandReplyClosed)
    }

    fn with_tap(&self, tap: impl Fn(&CommandResult) + Send + Sync + 'static) -> Self {
        let mut tapped = self.clone();
        tapped.taps.push(Arc::new(tap));
        tapped
    }
}

impl From<mpsc::Sender<CommandResult>> for CommandReply {
    fn from(sender: mpsc::Sender<CommandResult>) -> Self {
        Self {
            sender,
            taps: Vec::new(),
        }
    }
}

impl ApplicationService {
    pub fn open(options: Options) -> Result<Self, Error> {
        Self::open_owner(options, None)
    }

    pub fn open_with_telemetry(
        options: Options,
        telemetry: std::sync::Arc<velune_telemetry::ClientTelemetry>,
    ) -> Result<Self, Error> {
        Self::open_owner(options, Some(telemetry))
    }

    fn open_owner(
        options: Options,
        telemetry: Option<std::sync::Arc<velune_telemetry::ClientTelemetry>>,
    ) -> Result<Self, Error> {
        let (sender, receiver) = mpsc::channel();
        let owner_sender = sender.clone();
        let (native_user_messages, _) = broadcast::channel(64);
        let subscription = native_user_messages.downgrade();
        let (event_changes, mcp_events) = tokio::sync::watch::channel(());
        let queued_handoff_cancellations = Arc::new(Mutex::new(BTreeMap::new()));
        let owner_cancellations = queued_handoff_cancellations.clone();
        let (initialized, initialization) = mpsc::sync_channel(1);
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        std::thread::Builder::new()
            .name("velune-application".into())
            .spawn(move || {
                tracing::dispatcher::with_default(&dispatch, || {
                    let mut application = match Application::open(options) {
                        Ok(application) => application,
                        Err(error) => {
                            let _ = initialized.send(Err(Failure::from(error)));
                            return;
                        }
                    };
                    application.runtime.native_user_messages = Some(native_user_messages);
                    application.runtime.set_mcp_event_changes(event_changes);
                    let collaboration_owner = owner_sender.clone();
                    application.runtime.set_collaboration_wake(move || {
                        let _ = collaboration_owner.send(Job::CollaborationWake);
                    });
                    if let Some(owner) = &telemetry {
                        application.runtime.set_telemetry(owner.clone());
                    }
                    let history = match HistoryWorkers::start() {
                        Ok(history) => history,
                        Err(error) => {
                            let _ = initialized.send(Err(Failure::from(Error::from(error))));
                            return;
                        }
                    };
                    let catalogs = match CatalogWorker::start() {
                        Ok(catalogs) => catalogs,
                        Err(error) => {
                            let _ = initialized.send(Err(Failure::from(Error::from(error))));
                            return;
                        }
                    };
                    let mut owner = Owner::new(
                        application,
                        owner_sender,
                        owner_cancellations,
                        history,
                        catalogs,
                    );
                    let _ = initialized.send(Ok(owner.waker(crate::local::OwnerEvent::Sessions)));
                    owner.run(receiver, telemetry);
                });
            })?;
        let session_waker = initialization
            .recv()
            .map_err(|_| Error::invalid("application owner initialization failed"))??;
        Ok(Self {
            sender,
            session_waker,
            native_user_messages: subscription,
            mcp_events,
            queued_handoff_cancellations,
        })
    }

    pub fn mcp_event_changes(&self) -> tokio::sync::watch::Receiver<()> {
        self.mcp_events.clone()
    }

    pub async fn call_mcp(
        &self,
        caller: crate::local::McpCaller,
        request: velune_mcp::Request,
    ) -> velune_mcp::Result {
        self.call_operation(
            caller,
            crate::local::collaboration::Operation::Core(Box::new(request)),
        )
        .await
    }

    pub async fn call_peer_mcp(
        &self,
        peer: String,
        caller: String,
        payload: serde_json::Value,
    ) -> velune_mcp::Result {
        let op = serde_json::from_value(payload).map_err(|_| {
            velune_mcp::Error::new(velune_mcp::Code::InvalidArgument, "无法读取设备 MCP 请求")
        })?;
        self.call_operation(crate::local::McpCaller::peer(&peer, &caller), op)
            .await
    }

    async fn call_operation(
        &self,
        caller: crate::local::McpCaller,
        operation: crate::local::collaboration::Operation,
    ) -> velune_mcp::Result {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.sender
            .send(Job::Mcp {
                caller,
                operation: Box::new(operation),
                reply,
            })
            .map_err(|_| {
                velune_mcp::Error::new(velune_mcp::Code::Unavailable, "应用执行端不可用")
            })?;
        answer.await.map_err(|_| {
            velune_mcp::Error::new(velune_mcp::Code::OutcomeUnknown, "应用执行端未返回回执")
        })?
    }

    pub fn attach_remote_config(
        &self,
        bridge: Arc<dyn RemoteConfigBridge>,
    ) -> velune_mcp::Result<()> {
        let (reply, answer) = mpsc::channel();
        self.sender
            .send(Job::AttachRemoteConfig { bridge, reply })
            .map_err(|_| crate::local::mcp_configuration::remote_unavailable())?;
        answer
            .recv()
            .map_err(|_| crate::local::mcp_configuration::remote_unavailable())
    }

    pub fn bind_mcp_device(&self, device: String) -> velune_mcp::Result<()> {
        let (reply, answer) = mpsc::channel();
        self.sender
            .send(Job::BindMcpDevice { device, reply })
            .map_err(|_| {
                velune_mcp::Error::new(velune_mcp::Code::Unavailable, "应用执行端不可用")
            })?;
        answer
            .recv()
            .map_err(|_| velune_mcp::Error::new(velune_mcp::Code::Unavailable, "设备身份绑定失败"))
    }

    pub fn native_user_message_events(&self) -> Option<NativeUserMessageEvents> {
        let receiver = self.native_user_messages.upgrade()?.subscribe();
        Some(NativeUserMessageEvents(tokio::sync::Mutex::new(receiver)))
    }

    /// Run an ordinary command on the primary client.
    pub fn execute(&self, view: ClientViewId, command: Command) -> Result<Response, Failure> {
        self.submit(ClientView::Primary(view), command, None)
    }

    /// Cancellation belongs to this submission, independently of the client's presentation.
    pub fn submit(
        &self,
        view: ClientView,
        command: Command,
        cancellation: Option<SubmissionCancellation>,
    ) -> Result<Response, Failure> {
        let cancellation = cancellation.map(|flag| flag.register(&self.session_waker));
        self.request(view, command, cancellation, None)
            .map(|reply| reply.response)
    }

    pub fn execute_checked(
        &self,
        view: ClientViewId,
        context: ExecutionContext,
        command: Command,
    ) -> Result<ApplicationReply, Failure> {
        self.request(ClientView::Isolated(view), command, None, Some(context))
    }

    fn request(
        &self,
        view: ClientView,
        command: Command,
        cancellation: Option<ProbeCancellation>,
        context: Option<ExecutionContext>,
    ) -> Result<ApplicationReply, Failure> {
        let id = &view.id().0;
        if id.is_empty() || id.len() > 512 || id.chars().any(char::is_control) {
            return Err(Failure::invalid("客户端视图标识无效"));
        }
        if context.is_none()
            && let Ok(cancellations) = self.queued_handoff_cancellations.lock()
        {
            for (work_id, entry) in cancellations.iter() {
                let stop = match &command {
                    Command::CancelHandoffSummary { work_id: id } => id == work_id,
                    Command::Cancel {
                        conversation_id, ..
                    } => conversation_id == &entry.conversation_id,
                    Command::EditSendQueue {
                        conversation_id,
                        operation:
                            velune_application_api::SendQueueOperation::Remove {
                                id,
                                expected_revision: None,
                            },
                        ..
                    } => {
                        conversation_id == &entry.conversation_id && id == &entry.queued_message_id
                    }
                    _ => false,
                };
                if stop {
                    entry.flag.cancel();
                }
            }
        }
        let (reply, result) = mpsc::channel();
        self.sender
            .send(Job::Execute(CommandRequest {
                view,
                context,
                history_completion: self.sender.clone(),
                command: Box::new(command),
                cancellation,
                queued_at: Instant::now(),
                dispatch: tracing::dispatcher::get_default(Clone::clone),
                span: tracing::Span::current(),
                reply: reply.into(),
            }))
            .map_err(|_| closed())?;
        result.recv().map_err(|_| closed())?
    }

    pub fn open_native_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<Option<String>, Failure> {
        let (reply, result) = mpsc::channel();
        self.sender
            .send(Job::NativeConversationLaunch {
                runtime_id,
                conversation_id,
                reply,
            })
            .map_err(|_| closed())?;
        result
            .recv()
            .map_err(|_| closed())??
            .open()
            .map_err(Failure::from)
    }

    pub fn shutdown_impact(&self) -> Result<ShutdownImpact, Failure> {
        let (reply, result) = mpsc::channel();
        self.sender
            .send(Job::ShutdownImpact(reply))
            .map_err(|_| closed())?;
        result.recv().map_err(|_| closed())
    }

    pub fn wait_for_shutdown_impact_change(
        &self,
        previous: ShutdownImpact,
    ) -> Result<ShutdownImpactWait, Failure> {
        let (reply, result) = tokio::sync::oneshot::channel();
        self.sender
            .send(Job::WatchShutdownImpact(ShutdownImpactWatch {
                previous,
                reply,
            }))
            .map_err(|_| closed())?;
        Ok(ShutdownImpactWait::new(result))
    }

    pub fn close(&self, stop_work: bool) -> Result<(), Failure> {
        let (reply, result) = mpsc::channel();
        self.sender
            .send(Job::Close { stop_work, reply })
            .map_err(|_| closed())?;
        result.recv().map_err(|_| closed())?
    }

    pub fn close_stopping_work_for_restart(&self) -> Result<(), Failure> {
        let (reply, result) = mpsc::channel();
        self.sender
            .send(Job::CloseForRestart(reply))
            .map_err(|_| closed())?;
        result.recv().map_err(|_| closed())?
    }
}

fn closed() -> Failure {
    Failure::new(
        velune_application_api::FailureClass::Closed,
        "应用执行端已关闭",
    )
}

#[cfg(all(test, unix))]
mod cohub_tests;

#[cfg(all(test, unix))]
mod execution_tests;

#[cfg(all(test, any(target_os = "macos", target_os = "linux", windows)))]
#[path = "service/change_feed_tests.rs"]
mod change_feed_tests;

#[cfg(test)]
mod usage_tests;

#[cfg(all(test, unix))]
mod pi_edit_tests;
