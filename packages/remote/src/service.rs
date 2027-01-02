use crate::{
    identity::random_id,
    ledger::Ledger,
    protocol::{Reply, Request},
    *,
};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle};
use velune_application_api::{ApplicationReply, Command, DISPLAYED_ACTIVITY_CONFLICT, Failure};

mod agent_mcp;
mod lifecycle;
mod telemetry;
pub(crate) use lifecycle::NetworkChange;
use lifecycle::NetworkLifecycle;

struct PendingReply {
    id: RequestId,
    wait: Duration,
    completed: watch::Receiver<()>,
}

impl PendingReply {
    fn for_request(ledger: &mut Ledger, peer: &str, id: &RequestId, wait_ms: u16) -> Option<Self> {
        if wait_ms == 0 {
            return None;
        }
        Some(Self {
            completed: ledger.observe_running(peer, id)?,
            id: id.clone(),
            wait: Duration::from_millis(wait_ms.into()),
        })
    }
}

pub type HandlerFuture<'a> =
    Pin<Box<dyn Future<Output = std::result::Result<ApplicationReply, Failure>> + Send + 'a>>;
pub trait Handler: Send + Sync {
    fn execute(&self, context: RequestContext, command: Command) -> HandlerFuture<'_>;

    fn agent_mcp(
        &self,
        _peer: String,
        _caller: String,
        _operation: serde_json::Value,
    ) -> McpFuture<'_> {
        Box::pin(async { Err(crate::mcp::unsupported()) })
    }
}
pub(crate) struct Access {
    pub(crate) generation: Option<u64>,
    pub(crate) ingress: bool,
    pub(crate) closed: bool,
    pub(crate) pairing: crate::pairing::PairingRegistry,
    ledger: Ledger,
}
pub(crate) struct ServiceState {
    pub(crate) identity: DeviceIdentity,
    pub(crate) incarnation: String,
    pub(crate) store: Arc<DeviceStore>,
    pub(crate) outgoing: Mutex<std::collections::BTreeMap<String, crate::pairing::OutgoingPairing>>,
    handler: Option<Arc<dyn Handler>>,
    pub(crate) session_shares: crate::session_share::SessionShares,
    pub(crate) port_forwards: crate::port_forward::Registry,
    pub(crate) telemetry: Mutex<Option<Arc<velune_telemetry::ClientTelemetry>>>,
    pub(crate) network_facts: Mutex<Option<PlatformNetworkSnapshot>>,
    pub(crate) network_application: Mutex<crate::settings::NetworkApplication>,
    pub(crate) access: Mutex<Access>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl ServiceState {
    pub(crate) fn can_execute(&self) -> bool {
        self.handler.is_some()
    }

    pub(crate) fn record_observation_reply(&self, observation: Option<&'static str>, bytes: usize) {
        if let Some(observation) = observation
            && let Some(telemetry) = self.telemetry.lock().ok().and_then(|owner| owner.clone())
        {
            tracing::dispatcher::with_default(&telemetry.dispatch(), || {
                tracing::info!(target: "velune_remote", event = "observation_reply_written",
                    observation, bytes);
            });
        }
    }

    pub(crate) fn access(&self) -> Result<MutexGuard<'_, Access>> {
        self.access.lock().map_err(|_| RemoteError::Unavailable)
    }
    pub(crate) fn check_generation(access: &Access, generation: u64) -> Result<()> {
        if access.closed || access.generation != Some(generation) {
            return Err(RemoteError::Closed);
        }
        Ok(())
    }
    #[allow(
        clippy::too_many_arguments,
        reason = "Dispatch authorizes the peer and transport generation for the same identified request"
    )]
    pub(crate) async fn dispatch(
        self: &Arc<Self>,
        generation: u64,
        peer: String,
        descriptor: Option<EndpointDescriptor>,
        request: Request,
        timeout: Duration,
        admission: Option<tokio::sync::SemaphorePermit<'_>>,
    ) -> Reply {
        if let Request::AgentMcp { caller, operation } = request {
            let service = self.clone();
            let source = peer.clone();
            let handler = tokio::task::spawn_blocking(move || {
                let _admitted = service.admit_control(generation, &source)?;
                service.handler.clone().ok_or(RemoteError::NoHandler)
            })
            .await
            .unwrap_or(Err(RemoteError::Unavailable));
            drop(admission);
            return match handler {
                Ok(handler) => {
                    Reply::AgentMcp(handler.agent_mcp(peer, caller, operation).await.into())
                }
                Err(error) => Reply::Error(error),
            };
        }
        let updating = matches!(request, Request::UpdateTelemetrySettings { .. });
        let changes = self.store.subscribe_trust();
        let service = self.clone();
        let operator = peer.clone();
        let admitted = tokio::task::spawn_blocking(move || {
            let mut pending = None;
            let reply = service
                .try_dispatch(generation, operator, descriptor, request, &mut pending)
                .unwrap_or_else(Reply::Error);
            (reply, pending)
        })
        .await;
        let Ok((mut reply, pending)) = admitted else {
            return Reply::Error(RemoteError::Unavailable);
        };
        drop(admission);
        if updating && let Reply::TelemetrySettings(settings) = &mut reply {
            match self
                .confirm_remote_save(generation, &peer, settings.revision, timeout)
                .await
            {
                Ok(applied) => settings.applied = applied,
                Err(error) => return Reply::Error(error),
            }
        }
        if matches!(reply, Reply::Status(RequestStatus::Running))
            && let Some(pending) = pending
        {
            reply = self
                .wait_for_status(generation, peer, pending, changes, timeout)
                .await;
        }
        reply
    }

    async fn wait_for_status(
        self: &Arc<Self>,
        generation: u64,
        peer: String,
        mut pending: PendingReply,
        mut changes: watch::Receiver<u64>,
        timeout: Duration,
    ) -> Reply {
        let deadline = tokio::time::sleep(pending.wait.min(timeout / 2));
        tokio::pin!(deadline);
        loop {
            let finished = tokio::select! {
                _ = &mut deadline => true,
                _ = pending.completed.changed() => true,
                result = changes.changed() => result.is_err(),
            };
            let service = self.clone();
            let peer = peer.clone();
            let id = pending.id.clone();
            let result = tokio::task::spawn_blocking(move || {
                let access = service.access()?;
                Self::check_generation(&access, generation)?;
                if !access.ingress {
                    return Err(RemoteError::IngressDisabled);
                }
                if !service
                    .store
                    .allows_control(&service.identity.id(), &peer)?
                {
                    return Err(RemoteError::Unauthorized);
                }
                access.ledger.status(&peer, &id)
            })
            .await
            .unwrap_or(Err(RemoteError::Unavailable));
            if finished || !matches!(result, Ok(RequestStatus::Running)) {
                return result.map_or_else(Reply::Error, Reply::Status);
            }
        }
    }
    fn admit_control(&self, generation: u64, peer: &str) -> Result<MutexGuard<'_, Access>> {
        let access = self.access()?;
        Self::check_generation(&access, generation)?;
        if !self.store.allows_control(&self.identity.id(), peer)? {
            tracing::warn!(target: "velune_remote_debug", peer = %peer, "remote.dispatch.reject.no_grant");
            return Err(RemoteError::Unauthorized);
        }
        if !access.ingress {
            return Err(RemoteError::IngressDisabled);
        }
        Ok(access)
    }

    fn try_dispatch(
        self: &Arc<Self>,
        generation: u64,
        peer: String,
        descriptor: Option<EndpointDescriptor>,
        request: Request,
        pending: &mut Option<PendingReply>,
    ) -> Result<Reply> {
        let mut access = self.admit_control(generation, &peer)?;
        tracing::debug!(target: "velune_remote_debug", request = request_variant(&request), "remote.dispatch.enter");
        match request {
            Request::Hello => Ok(Reply::Hello(descriptor.ok_or(RemoteError::Unavailable)?)),
            Request::Query {
                id,
                trace_context,
                wait_ms,
            } => {
                crate::protocol::validate_request_id(&id, &self.incarnation)?;
                if let Some(context) = &trace_context {
                    context.validate().map_err(|_| RemoteError::Configuration)?;
                }
                let mut observation = self
                    .telemetry
                    .lock()
                    .map_err(|_| RemoteError::Unavailable)?
                    .as_ref()
                    .map(|owner| {
                        owner.operation_with_kind(
                            "remote.query",
                            velune_telemetry::SpanKind::Server,
                            velune_telemetry::TraceParent::Remote(trace_context.as_ref()),
                        )
                    });
                let result = access.ledger.status(&peer, &id).map(Reply::Status);
                let wait_ms = wait_ms
                    .unwrap_or_default()
                    .min(crate::protocol::MAX_QUERY_WAIT_MS);
                *pending = PendingReply::for_request(&mut access.ledger, &peer, &id, wait_ms);
                if let Some(observation) = &mut observation {
                    observation.request_identity(&id.incarnation, &id.client, id.sequence);
                    complete_remote_result(observation, &result);
                }
                result
            }
            Request::Submit {
                id,
                view,
                execution,
                command,
                trace_context,
                completion_wait_ms,
                ..
            } => {
                crate::protocol::validate_request_id(&id, &self.incarnation)?;
                if let Some(context) = &trace_context {
                    context.validate().map_err(|_| RemoteError::Configuration)?;
                }
                let telemetry = self
                    .telemetry
                    .lock()
                    .map_err(|_| RemoteError::Unavailable)?
                    .clone();
                let mut admission = telemetry.as_ref().map(|owner| {
                    owner.operation_with_kind(
                        "remote.submit",
                        velune_telemetry::SpanKind::Server,
                        velune_telemetry::TraceParent::Remote(trace_context.as_ref()),
                    )
                });
                if let Some(observation) = &mut admission {
                    observation.request_identity(&id.incarnation, &id.client, id.sequence);
                }
                let execution_parent = admission
                    .as_ref()
                    .and_then(|observation| observation.carrier());
                let result = (|| {
                    if view.0.is_empty()
                        || view.0.len() > 128
                        || view.0.chars().any(char::is_control)
                    {
                        return Err(RemoteError::Configuration);
                    }
                    let handler = self.handler.clone().ok_or(RemoteError::NoHandler)?;
                    let fingerprint: [u8; 32] = Sha256::digest(
                        serde_json::to_vec(&(&view, &execution, &command))
                            .map_err(|_| RemoteError::Protocol)?,
                    )
                    .into();
                    if access.ledger.accept(&peer, &id, fingerprint)? {
                        let telemetry = self
                            .telemetry
                            .lock()
                            .map_err(|_| RemoteError::Unavailable)?
                            .clone();
                        let service = self.clone();
                        let task_peer = peer.clone();
                        let task_id = id.clone();
                        let observed_id = id.clone();
                        let ledger_peer = peer.clone();
                        let task = tokio::spawn(async move {
                            let execution = tokio::spawn(async move {
                                let mut observation = telemetry.as_ref().map(|owner| {
                                    owner.operation("remote.execute", execution_parent.as_ref())
                                });
                                if let Some(observation) = &mut observation {
                                    observation.request_identity(
                                        &observed_id.incarnation,
                                        &observed_id.client,
                                        observed_id.sequence,
                                    );
                                }
                                let future = handler.execute(
                                    RequestContext {
                                        peer_id: task_peer.clone(),
                                        view,
                                        execution,
                                    },
                                    *command,
                                );
                                let result = if let Some(observation) = &observation {
                                    observation.instrument(future).await
                                } else {
                                    future.await
                                };
                                if let Some(observation) = &mut observation {
                                    if result.as_ref().err().is_some_and(|failure| {
                                        failure.code == DISPLAYED_ACTIVITY_CONFLICT
                                    }) {
                                        observation.complete_expected_conflict();
                                    } else if let Err(failure) = &result {
                                        observation.failure_class(failure.class());
                                        observation.complete(velune_telemetry::Outcome::Failure);
                                    } else {
                                        observation.complete(velune_telemetry::Outcome::Success);
                                    }
                                }
                                result
                            });
                            let status = match execution.await {
                                Ok(result) => RequestStatus::Completed(result.map(Box::new)),
                                Err(_) => RequestStatus::Failed(RemoteError::Unavailable),
                            };
                            if let Ok(mut access) = service.access.lock() {
                                access.ledger.complete(ledger_peer, task_id, status);
                            }
                        });
                        let mut tasks = self.tasks.lock().map_err(|_| RemoteError::Unavailable)?;
                        tasks.retain(|task| !task.is_finished());
                        tasks.push(task);
                    }
                    let wait_ms = completion_wait_ms
                        .unwrap_or_default()
                        .min(crate::protocol::MAX_SUBMIT_WAIT_MS);
                    *pending = PendingReply::for_request(&mut access.ledger, &peer, &id, wait_ms);
                    Ok(Reply::Status(access.ledger.status(&peer, &id)?))
                })();
                if let Some(observation) = &mut admission {
                    complete_remote_result(observation, &result);
                }
                result
            }
            Request::AgentMcp { .. }
            | Request::PairBegin { .. }
            | Request::PairReady { .. }
            | Request::PairStatus { .. }
            | Request::PairCancel { .. } => Err(RemoteError::Protocol),
            Request::ReadTelemetrySettings | Request::UpdateTelemetrySettings { .. } => {
                self.dispatch_telemetry(request)
            }
        }
    }
}

pub struct RemoteAccessService {
    pub(crate) state: Arc<ServiceState>,
    network: NetworkLifecycle,
    pub(crate) pairing_begin: tokio::sync::Mutex<()>,
    pub(crate) controllers: Arc<Mutex<std::collections::BTreeMap<String, Arc<Controller>>>>,
}
impl RemoteAccessService {
    pub async fn bind(
        identity: DeviceIdentity,
        config: EndpointConfig,
        store: Arc<DeviceStore>,
        handler: Option<Arc<dyn Handler>>,
    ) -> Result<Self> {
        let service = Self::new(identity, store, handler)?;
        let config = service
            .state
            .store
            .network_settings
            .get()?
            .map(|stored| stored.config)
            .unwrap_or(config);
        service
            .configure_network(config, NetworkChange::Open, Vec::new())
            .await?;
        Ok(service)
    }
    pub fn new(
        identity: DeviceIdentity,
        store: Arc<DeviceStore>,
        handler: Option<Arc<dyn Handler>>,
    ) -> Result<Self> {
        if let Some(config) = store.mcp_gateway()?.0 {
            config
                .validated(Some(&identity.id()))
                .map_err(|_| RemoteError::StateStorage)?;
        }
        store.initialize_trust(&identity)?;
        store.set_local_execution_capability(handler.is_some())?;
        let ingress = store.control_ingress()?;
        Ok(Self {
            state: Arc::new(ServiceState {
                identity,
                incarnation: random_id()?,
                store,
                outgoing: Mutex::new(std::collections::BTreeMap::new()),
                handler,
                session_shares: Default::default(),
                port_forwards: Default::default(),
                telemetry: Mutex::new(None),
                network_facts: Mutex::new(None),
                network_application: Mutex::new(crate::settings::NetworkApplication::default()),
                access: Mutex::new(Access {
                    generation: None,
                    ingress,
                    closed: false,
                    pairing: crate::pairing::PairingRegistry::default(),
                    ledger: Ledger::default(),
                }),
                tasks: Mutex::new(Vec::new()),
            }),
            network: NetworkLifecycle::default(),
            pairing_begin: tokio::sync::Mutex::new(()),
            controllers: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
        })
    }
    pub fn set_control_ingress(&self, enabled: bool) -> Result<()> {
        let mut access = self.state.access()?;
        if access.closed {
            return Err(RemoteError::Closed);
        }
        self.state.store.set_control_ingress(enabled)?;
        access.ingress = enabled;
        self.state.store.touch();
        if !enabled {
            access.pairing.invalidate(PairingPhase::Disconnected);
            if let Ok(network) = self.network() {
                network.close_incoming();
            }
        }
        Ok(())
    }
    pub fn revoke_control(&self, id: &str) -> Result<()> {
        crate::store::parse_peer(id)?;
        let mut access = self.state.access()?;
        self.state.store.revoke_grant(id)?;
        access.pairing.revoke(id);
        self.state
            .outgoing
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .remove(id);
        if let Some(controller) = self
            .controllers
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .get(id)
        {
            controller.trust_revoked()?;
        }
        if let Ok(network) = self.network() {
            network.revoke_member(id);
        }
        self.state.store.touch();
        self.state.store.outbox.revoke(&self.state.store, id)
    }
    pub fn set_device_enabled(self: &Arc<Self>, id: &str, enabled: bool) -> Result<()> {
        crate::store::parse_peer(id)?;
        self.controller(id)?.set_enabled(enabled)
    }
    pub fn attach_telemetry(&self, owner: Arc<velune_telemetry::ClientTelemetry>) -> Result<()> {
        *self
            .state
            .telemetry
            .lock()
            .map_err(|_| RemoteError::Unavailable)? = Some(owner);
        Ok(())
    }
}

fn request_variant(request: &Request) -> &'static str {
    match request {
        Request::Hello => "hello",
        Request::PairBegin { .. } => "pair_begin",
        Request::PairReady { .. } => "pair_ready",
        Request::PairStatus { .. } => "pair_status",
        Request::PairCancel { .. } => "pair_cancel",
        Request::Submit { .. } => "submit",
        Request::AgentMcp { .. } => "agent_mcp",
        Request::Query { .. } => "query",
        Request::ReadTelemetrySettings => "read_telemetry_settings",
        Request::UpdateTelemetrySettings { .. } => "update_telemetry_settings",
    }
}

fn complete_remote_result<T>(observation: &mut velune_telemetry::Operation, result: &Result<T>) {
    if let Err(error) = result {
        observation.failure_class(error.class(false));
        observation.complete(velune_telemetry::Outcome::Failure);
    } else {
        observation.complete(velune_telemetry::Outcome::Success);
    }
}
