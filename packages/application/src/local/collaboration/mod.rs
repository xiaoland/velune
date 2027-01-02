use super::*;
use std::collections::BTreeSet;
use std::sync::Mutex;

mod bridge;
pub(super) use bridge::McpBridge;
mod ledger;
mod mcp;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use mcp::Handler as LocalHandler;
mod operations;
mod routing;
mod wake_diagnostics;
pub(crate) use routing::LocalCall;
mod xurl;

pub(super) use operations::BoundTurn;
pub use operations::McpCaller;
pub(crate) use operations::{
    McpMutation, McpMutationPlan, McpMutationReceipt, diagnostic, failure as mcp_failure, target_on,
};

type Reply = tokio::sync::oneshot::Sender<velune_mcp::Result>;

#[derive(Default)]
pub(crate) struct Inbox {
    envelopes: Mutex<Vec<Envelope>>,
    tickets: Mutex<BTreeSet<String>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Inbox {
    fn post(&self, envelope: Envelope) -> velune_mcp::Result<()> {
        let wake = {
            let mut queued = self.envelopes.lock().map_err(|_| {
                velune_mcp::Error::new(velune_mcp::Code::Unavailable, "协作收件箱不可用")
            })?;
            if queued.len() >= 128 {
                return Err(velune_mcp::Error::new(
                    velune_mcp::Code::Busy,
                    "协作请求过多",
                ));
            }
            let wake = queued.is_empty();
            queued.push(envelope);
            wake
        };
        if wake && let Some(wake) = &self.wake {
            wake();
        }
        Ok(())
    }

    fn take(&self) -> Vec<Envelope> {
        self.envelopes
            .lock()
            .map(|mut queued| std::mem::take(&mut *queued))
            .unwrap_or_default()
    }

    fn admits(&self, token: &str) -> bool {
        self.tickets
            .lock()
            .is_ok_and(|tickets| tickets.contains(token))
    }
}

enum Origin {
    Session(String),
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Stdio,
}

struct Envelope {
    origin: Origin,
    operation: Operation,
    reply: Reply,
}

pub(super) struct Ticket {
    token: String,
    inbox: Arc<Inbox>,
}

impl Ticket {
    fn issue(inbox: &Arc<Inbox>) -> Result<Self, RuntimeError> {
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|_| RuntimeError::invalid("无法生成协作票据"))?;
        let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        inbox
            .tickets
            .lock()
            .map_err(|_| RuntimeError::invalid("协作收件箱不可用"))?
            .insert(token.clone());
        Ok(Self {
            token,
            inbox: inbox.clone(),
        })
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if let Ok(mut tickets) = self.inbox.tickets.lock() {
            tickets.remove(&self.token);
        }
    }
}

#[derive(Default)]
pub(super) struct Broker {
    inbox: Arc<Inbox>,
    server: Option<mcp::Server>,
    mcp_bridges: BTreeMap<String, McpBridge>,
    ledger: Option<ledger::Ledger>,
    wake_diagnostics:
        BTreeMap<super::execution_workers::ExecutionTicket, wake_diagnostics::WakeDiagnostic>,
    controls: BTreeMap<super::execution_workers::ExecutionTicket, operations::Control>,
    submission_reads: Vec<operations::McpSubmissionRead>,
    resume_read: Option<operations::ResumeRead>,
    pub(in crate::local) device_id: Option<String>,
    events: tokio::sync::watch::Sender<()>,
}

impl Broker {
    pub(super) fn shutdown(&mut self) {
        self.mcp_bridges.clear();
        self.server = None;
        self.inbox.take();
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum TrackTarget {
    Turns(Vec<velune_mcp::Reference>),
    Key { device: Option<String>, key: String },
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) enum Operation {
    Core(Box<velune_mcp::Request>),
    EnvironmentPaths { device: String },
    Turns(velune_mcp::server::local::Turns),
    Track(Arc<TrackTarget>),
    Tracking(operations::Tracking),
    FollowUp(velune_mcp::server::local::FollowUp),
}

struct Caller {
    conversation_id: String,
    title: String,
    runtime_id: String,
    cwd: Option<String>,
    namespace: Option<String>,
}

impl CoreRuntime {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn stdio_handler(&mut self) -> LocalHandler {
        LocalHandler::stdio(
            self.collaboration.inbox.clone(),
            self.collaboration.events.subscribe(),
            self.mcp_recorder(velune_mcp::recording::McpEntrypoint::LocalIpc),
        )
    }

    pub(crate) fn set_mcp_event_changes(&mut self, events: tokio::sync::watch::Sender<()>) {
        self.collaboration.events = events;
    }

    pub(crate) fn set_collaboration_wake(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        let inbox = Arc::get_mut(&mut self.collaboration.inbox)
            .expect("owner installs the wake before opening collaboration ingress");
        inbox.wake = Some(Arc::new(wake));
    }

    pub(super) fn serve_direct_collaboration(&mut self) {
        if self.collaboration.inbox.wake.is_none() {
            self.serve_collaboration();
        }
    }

    fn collaboration_endpoint(&mut self) -> Result<&str, RuntimeError> {
        if self.collaboration.server.is_none() {
            self.collaboration.server = Some(mcp::Server::start(
                self.collaboration.inbox.clone(),
                self.collaboration.events.subscribe(),
                self.mcp_recorder(velune_mcp::recording::McpEntrypoint::Collaboration),
            )?);
        }
        Ok(self
            .collaboration
            .server
            .as_ref()
            .expect("started")
            .endpoint())
    }

    pub(super) fn collaboration_servers(
        &mut self,
        target: &velune_agent_runtime::execution::ExecutionTarget,
    ) -> Vec<velune_agent_runtime::mcp::Server> {
        if self.session.side.is_some() || !runtime_execution::allows_host_loopback(target) {
            return Vec::new();
        }
        let endpoint = match self.collaboration_endpoint() {
            Ok(endpoint) => endpoint.to_owned(),
            Err(error) => {
                tracing::warn!(target: "velune_application", event = "collaboration_service_failed", detail = %error);
                return Vec::new();
            }
        };
        if self.session.collaboration_ticket.is_none() {
            match Ticket::issue(&self.collaboration.inbox) {
                Ok(ticket) => self.session.collaboration_ticket = Some(ticket),
                Err(error) => {
                    tracing::warn!(target: "velune_application", event = "collaboration_ticket_failed", detail = %error);
                    return Vec::new();
                }
            }
        }
        let ticket = self.session.collaboration_ticket.as_ref().expect("issued");
        vec![velune_agent_runtime::mcp::Server {
            name: "velune".into(),
            endpoint,
            token: ticket.token.clone(),
        }]
    }

    pub(crate) fn take_collaboration_calls(&mut self) -> Vec<(McpCaller, Operation, Reply)> {
        let mut calls = Vec::new();
        for Envelope {
            origin,
            operation,
            reply,
        } in self.collaboration.inbox.take()
        {
            let caller = match origin {
                Origin::Session(ticket) => match self.ticket_caller(&ticket) {
                    Ok(caller) => caller,
                    Err(_) => {
                        let _ = reply.send(Err(velune_mcp::Error::new(
                            velune_mcp::Code::Unauthorized,
                            "调用会话已关闭",
                        )));
                        continue;
                    }
                },
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                Origin::Stdio => McpCaller::external(),
            };
            calls.push((caller, operation, reply));
        }
        calls
    }

    fn serve_collaboration(&mut self) {
        for (caller, operation, reply) in self.take_collaboration_calls() {
            let Some((caller, request, reply)) = self.route_mcp(caller, operation, reply, None)
            else {
                continue;
            };
            let request = match request {
                LocalCall::Core(request) => *request,
                LocalCall::EnvironmentPaths(read) => {
                    let _ = reply.send(read());
                    continue;
                }
            };
            match request {
                velune_mcp::Request::Submit(submit) => self.submit_mcp(caller, submit, reply),
                request => {
                    let _ = reply.send(self.run_mcp(caller, request, None, None));
                }
            }
        }
    }

    fn ticket_caller(&self, ticket: &str) -> Result<McpCaller, RuntimeError> {
        if let Some(caller) = self.collaboration.bridge_caller(ticket) {
            return Ok(caller);
        }
        self.caller(ticket).map(McpCaller::local)
    }

    fn caller(&self, ticket: &str) -> Result<Caller, RuntimeError> {
        let session = std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| {
                session
                    .collaboration_ticket
                    .as_ref()
                    .is_some_and(|issued| issued.token == ticket)
            })
            .ok_or_else(|| RuntimeError::invalid("调用方会话已关闭"))?;
        let view = session
            .projected()
            .ok_or_else(|| RuntimeError::invalid("调用方会话尚未载入"))?;
        let runtime_id = &view.context_runtime_id;
        let namespace = session
            .execution()
            .filter(|execution| &execution.runtime.id == runtime_id)
            .and_then(|execution| {
                let captured = execution.captured.as_ref()?;
                self.agent_files_for_execution(&execution.runtime, captured.execution.clone())
                    .ok()
            })
            .or_else(|| {
                self.agent_files_for_runtime(
                    self.resolve_runtime_address(runtime_id)
                        .configured_instance()
                        .ok()?,
                )
                .ok()
            })
            .and_then(|files| files.machine());
        Ok(Caller {
            conversation_id: session.conversation_id().unwrap_or_default().into(),
            title: view.conversation.title.display_text().into(),
            runtime_id: view.context_runtime_id.clone(),
            cwd: view.conversation.cwd.clone(),
            namespace,
        })
    }

    fn same_access_path(&self, caller: &McpCaller, runtime: &RuntimeInstance) -> bool {
        caller.namespace().is_some_and(|namespace| {
            self.agent_files_for_runtime(runtime)
                .ok()
                .and_then(|files| files.machine())
                .as_deref()
                == Some(namespace)
        })
    }

    fn collaboration_location(&self, runtime: &RuntimeInstance) -> String {
        match self.agent_files_for_runtime(runtime) {
            Ok(super::agent_files::AgentFiles::CohubSpace { .. }) => "cohub-space".into(),
            Ok(super::agent_files::AgentFiles::Native(files)) => files.location_label(),
            Err(_) => "unknown".into(),
        }
    }
}
