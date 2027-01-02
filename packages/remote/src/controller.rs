use crate::*;
mod outbox;
mod recovery;
pub(crate) use outbox::Outbox;
pub use outbox::{OutboxItem, OutboxKind, OutboxPhase};
pub use recovery::{ControllerPhase, ControllerStatus};
use serde::Serialize;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use velune_application_api::{
    ApplicationReply, ClientViewId, Command, DeliveryClass, ExecutionContext,
};

pub struct Controller {
    service: Weak<RemoteAccessService>,
    peer: String,
    session: ClientSession,
    connection: Mutex<ControllerConnection>,
    dial: tokio::sync::Mutex<()>,
    recovery: recovery::Recovery,
    outbox_lanes: Mutex<std::collections::HashSet<(String, bool)>>,
}
struct ControllerConnection {
    client: Option<Arc<RemoteClient>>,
    epoch: u64,
    next_route_probe: Instant,
}
#[derive(Clone)]
pub struct ControllerConnectionInfo {
    pub descriptor: EndpointDescriptor,
    pub epoch: u64,
}
impl Controller {
    fn owner(&self) -> Result<Arc<RemoteAccessService>> {
        self.service.upgrade().ok_or(RemoteError::Closed)
    }
    pub fn peer_id(&self) -> &str {
        &self.peer
    }
    pub(crate) fn client(&self) -> Result<Arc<RemoteClient>> {
        self.connected_client().map(|(client, _)| client)
    }
    pub fn connection_info(&self) -> Result<ControllerConnectionInfo> {
        let (client, epoch) = self.connected_client()?;
        Ok(ControllerConnectionInfo {
            descriptor: client.descriptor().clone(),
            epoch,
        })
    }
    fn connected_client(&self) -> Result<(Arc<RemoteClient>, u64)> {
        let contact = self.owner()?.state.store.contact(&self.peer)?;
        if !contact.hosts_sessions {
            return Err(RemoteError::Unauthorized);
        }
        if contact.paused {
            return Err(RemoteError::Closed);
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        let client = connection
            .client
            .as_ref()
            .filter(|client| !client.is_closed())
            .ok_or(RemoteError::Unavailable)?;
        Ok((client.clone(), connection.epoch))
    }
    pub fn descriptor(&self) -> Result<EndpointDescriptor> {
        Ok(self.client()?.descriptor().clone())
    }
    pub fn connection_status(&self) -> Result<ConnectionStatus> {
        Ok(self.client()?.connection_status())
    }
    pub fn observe_paths(&self) -> Result<PathObserver> {
        Ok(self.client()?.observe_paths())
    }
    pub fn next_request_id(&self) -> Result<RequestId> {
        self.client()?.next_request_id()
    }
    pub async fn request(
        &self,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
    ) -> std::result::Result<ApplicationReply, CallError> {
        self.request_in_incarnation(None, view, execution, command)
            .await
    }

    pub async fn request_in_incarnation(
        &self,
        incarnation: Option<&str>,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
    ) -> std::result::Result<ApplicationReply, CallError> {
        self.request_with_retained(incarnation, view, execution, command, None)
            .await
    }

    pub async fn request_with_retained(
        &self,
        incarnation: Option<&str>,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
        retained: Option<RetainedMessages>,
    ) -> std::result::Result<ApplicationReply, CallError> {
        let client = self.client().map_err(|error| call_error(None, error))?;
        if incarnation.is_some_and(|incarnation| client.descriptor().incarnation != incarnation) {
            return Err(call_error(None, RemoteError::ServerRestarted));
        }
        if command.delivery_class() == DeliveryClass::Observation {
            return client.call(view, execution, command).await;
        }
        let id = client
            .next_request_id()
            .map_err(|error| call_error(None, error))?;
        let _active = self
            .recovery
            .track(&id)
            .map_err(|error| call_error(None, error))?;
        let result = self
            .call(id.clone(), view, execution, command, retained)
            .await;
        let definite = match &result {
            Ok(_) => true,
            Err(error) => matches!(&error.failure, CallFailure::Business(failure)
                if failure.code != "runtime_operation_indeterminate"),
        };
        if definite {
            let _ = self.acknowledge(&id);
        }
        result
    }
    async fn submit(
        &self,
        id: RequestId,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
        retained: Option<RetainedMessages>,
    ) -> Result<RequestStatus> {
        let client = self.client()?;
        crate::protocol::validate_request_id(&id, &client.descriptor().incarnation)?;
        let traits = command.traits();
        let effect = traits.delivery == DeliveryClass::Effect;
        if effect {
            let service = self.owner()?;
            let _access = service.state.access()?;
            if !service.state.store.contact(&self.peer)?.hosts_sessions {
                return Err(RemoteError::Unauthorized);
            }
            let (runtime_id, conversation_id) =
                traits.operation_target.map_or((None, None), |target| {
                    (
                        Some(target.runtime_id.to_owned()),
                        target.conversation_id.map(str::to_owned),
                    )
                });
            service.state.store.record_pending(PendingOperation {
                peer_id: self.peer.clone(),
                request_id: id.clone(),
                view: view.0.clone(),
                execution: execution.clone(),
                kind: command.kind(),
                runtime_id,
                conversation_id,
                status: PendingStatus::Recorded,
            })?;
        }
        let result = client
            .submit_for_call(id.clone(), view, execution, command, retained)
            .await;
        if effect {
            self.remember(&id, &result)?;
        }
        result
    }
    pub async fn query(&self, id: RequestId) -> Result<RequestStatus> {
        let result = self.client()?.query(id.clone()).await;
        self.remember(&id, &result)?;
        result
    }
    fn remember(&self, id: &RequestId, result: &Result<RequestStatus>) -> Result<()> {
        let status = match result {
            Ok(RequestStatus::Running) => PendingStatus::Running,
            Ok(RequestStatus::Completed(Ok(_))) => PendingStatus::Completed,
            Ok(RequestStatus::Completed(Err(failure)))
                if failure.code == "runtime_operation_indeterminate" =>
            {
                PendingStatus::Unknown
            }
            Ok(RequestStatus::Completed(Err(_))) => PendingStatus::BusinessFailed,
            Ok(RequestStatus::Unknown) => PendingStatus::Unknown,
            Ok(RequestStatus::ResultExpired) => PendingStatus::ResultExpired,
            Ok(RequestStatus::Failed(_)) | Err(_) => PendingStatus::TransportFailed,
        };
        let status = if matches!(result, Err(RemoteError::ServerRestarted)) {
            PendingStatus::ServerRestarted
        } else {
            status
        };
        let service = self.owner()?;
        let _access = service.state.access()?;
        if service
            .state
            .store
            .pending_status(&self.peer, id)?
            .is_some_and(|current| current != status)
        {
            service.state.store.update_pending(&self.peer, id, status)?;
        }
        Ok(())
    }
    pub fn acknowledge(&self, id: &RequestId) -> Result<()> {
        let service = self.owner()?;
        let _access = service.state.access()?;
        service.state.store.acknowledge(&self.peer, id)
    }
    async fn call(
        &self,
        id: RequestId,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
        retained: Option<RetainedMessages>,
    ) -> std::result::Result<ApplicationReply, CallError> {
        let timeout = self
            .client()
            .map_err(|error| call_error(Some(id.clone()), error))?
            .timeout;
        let timeout = timeout + command.background_timeout().unwrap_or_default();
        let deadline = tokio::time::Instant::now() + timeout;
        let mut status = self
            .submit(id.clone(), view, execution, command, retained)
            .await
            .map_err(|error| call_error(Some(id.clone()), error))?;
        loop {
            match status {
                RequestStatus::Completed(result) => {
                    return result.map(|reply| *reply).map_err(|failure| CallError {
                        request_id: Some(id),
                        failure: CallFailure::Business(failure),
                    });
                }
                RequestStatus::Failed(error) => return Err(call_error(Some(id), error)),
                RequestStatus::Unknown | RequestStatus::ResultExpired => {
                    return Err(CallError {
                        request_id: Some(id),
                        failure: CallFailure::ResultUnavailable,
                    });
                }
                RequestStatus::Running => {}
            }
            let client = self
                .client()
                .map_err(|error| call_error(Some(id.clone()), error))?;
            let result = client.query_before(id.clone(), deadline).await;
            self.remember(&id, &result)
                .map_err(|error| call_error(Some(id.clone()), error))?;
            status = result.map_err(|error| call_error(Some(id.clone()), error))?;
        }
    }
}
fn call_error(request_id: Option<RequestId>, error: RemoteError) -> CallError {
    CallError {
        request_id,
        failure: CallFailure::Transport(error),
    }
}

#[derive(Clone, Serialize, uniffi::Record)]
pub struct RemoteServiceSnapshot {
    pub version: u64,
    pub device_id: String,
    pub control_ingress: bool,
    pub port_forward_ingress: bool,
    pub port_forwards: Vec<crate::PortForward>,
    pub descriptor: Option<EndpointDescriptor>,
    pub contacts: Vec<DeviceContact>,
    pub members: Vec<DeviceMember>,
    pub incoming_pairings: Vec<PairingStatus>,
    pub outgoing_pairings: Vec<PairingStatus>,
    pub pending: Vec<PendingOperation>,
    #[serde(skip)]
    pub outbox: Vec<OutboxItem>,
    pub controllers: Vec<ControllerStatus>,
    pub network: NetworkState,
    pub mcp_gateway: McpGatewayState,
    pub reset_notice: Option<ConfigurationResetNotice>,
}
pub struct RemoteStateObserver {
    service: Weak<RemoteAccessService>,
    versions: tokio::sync::watch::Receiver<u64>,
    last: Option<u64>,
    pairing_expiry: Option<tokio::time::Instant>,
}
impl RemoteStateObserver {
    pub async fn next_change(&mut self) -> Result<RemoteServiceSnapshot> {
        loop {
            if self.last.is_some() {
                let changed = self.versions.changed();
                if let Some(expiry) = self.pairing_expiry {
                    if let Ok(result) = tokio::time::timeout_at(expiry, changed).await {
                        result.map_err(|_| RemoteError::Closed)?;
                    }
                } else {
                    changed.await.map_err(|_| RemoteError::Closed)?;
                }
            }
            self.versions.borrow_and_update();
            let service = self.service.upgrade().ok_or(RemoteError::Closed)?;
            if service.state.access()?.closed {
                return Err(RemoteError::Closed);
            }
            let state = match service.read_state() {
                Ok(state) => state,
                Err(error) => {
                    self.last = None;
                    return Err(error);
                }
            };
            self.pairing_expiry = service
                .state
                .access()?
                .pairing
                .next_deadline()
                .map(Into::into);
            if self.last != Some(state.version) {
                self.last = Some(state.version);
                return Ok(state);
            }
        }
    }

    pub async fn next(&mut self, timeout: Duration) -> Result<Option<RemoteServiceSnapshot>> {
        if timeout.is_zero() || timeout > Duration::from_secs(5) {
            return Err(RemoteError::Configuration);
        }
        let service = self.service.upgrade().ok_or(RemoteError::Closed)?;
        // Interface discovery in read_state can wait for Apple's path monitor.
        // Keep that synchronous work off the two transport workers.
        let read = || {
            let service = service.clone();
            async move {
                tokio::task::spawn_blocking(move || service.read_state())
                    .await
                    .map_err(|_| RemoteError::Unavailable)?
            }
        };
        let state = read().await?;
        if self.last != Some(state.version) {
            self.last = Some(state.version);
            self.versions.borrow_and_update();
            return Ok(Some(state));
        }
        let _ = tokio::time::timeout(timeout, self.versions.changed()).await;
        let state = read().await?;
        if self.last == Some(state.version) {
            return Ok(None);
        }
        self.last = Some(state.version);
        self.versions.borrow_and_update();
        Ok(Some(state))
    }
}
impl RemoteAccessService {
    pub fn controller(self: &Arc<Self>, peer: &str) -> Result<Arc<Controller>> {
        let access = self.state.access()?;
        if access.closed {
            return Err(RemoteError::Closed);
        }
        self.state.store.contact(peer)?;
        let mut controllers = self
            .controllers
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        if let Some(controller) = controllers.get(peer) {
            return Ok(controller.clone());
        }
        let controller = Arc::new(Controller {
            service: Arc::downgrade(self),
            peer: peer.into(),
            session: ClientSession::new()?,
            connection: Mutex::new(ControllerConnection {
                client: None,
                epoch: 0,
                next_route_probe: Instant::now(),
            }),
            dial: tokio::sync::Mutex::new(()),
            outbox_lanes: Mutex::default(),
            recovery: recovery::Recovery::new(self.state.store.contact(peer)?.paused),
        });
        controllers.insert(peer.into(), controller.clone());
        Ok(controller)
    }
    /// Sets how much this device's windows want a peer. Withdrawing interest has
    /// nothing left to do once the peer was forgotten or the service closed, so
    /// windows can let go of a peer in any order with its removal.
    pub fn set_controller_activity(
        self: &Arc<Self>,
        peer: &str,
        selected: bool,
        foreground: bool,
    ) -> Result<()> {
        if selected || foreground {
            return self.controller(peer)?.set_activity(selected, foreground);
        }
        let existing = self
            .controllers
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .get(peer)
            .cloned();
        match existing.map(|controller| controller.set_activity(false, false)) {
            None | Some(Ok(())) | Some(Err(RemoteError::Closed)) => Ok(()),
            Some(Err(error)) => Err(error),
        }
    }
    pub fn read_state(&self) -> Result<RemoteServiceSnapshot> {
        let mut access = self.state.access()?;
        let (before, changed) = access.pairing.statuses();
        if changed {
            self.state.store.touch();
        }
        let version = self.state.store.version();
        let stored = self.state.store.snapshot()?;
        let network = self.network_state()?;
        Ok(RemoteServiceSnapshot {
            version,
            network,
            mcp_gateway: self.read_mcp_gateway_state()?,
            device_id: self.state.identity.id(),
            control_ingress: access.ingress && !access.closed,
            port_forward_ingress: stored.port_forward_ingress,
            port_forwards: self.state.port_forwards.snapshot()?,
            descriptor: self.descriptor().ok(),
            contacts: stored.contacts,
            members: stored.members,
            incoming_pairings: before,
            outgoing_pairings: self
                .state
                .outgoing
                .lock()
                .map_err(|_| RemoteError::Unavailable)?
                .values()
                .map(|pairing| pairing.status.clone())
                .collect(),
            pending: stored.pending,
            outbox: self.state.store.outbox.items(),
            controllers: self
                .controllers
                .lock()
                .map_err(|_| RemoteError::Unavailable)?
                .values()
                .map(|controller| controller.status())
                .collect::<Result<_>>()?,
            reset_notice: stored.reset_notice,
        })
    }
    pub fn network_interfaces_changed(&self) {
        self.state.store.touch();
    }
    pub fn observe_state(self: &Arc<Self>) -> RemoteStateObserver {
        RemoteStateObserver {
            service: Arc::downgrade(self),
            versions: self.state.store.subscribe(),
            last: None,
            pairing_expiry: None,
        }
    }
    pub fn forget_device(&self, peer: &str) -> Result<()> {
        let mut access = self.state.access()?;
        self.state.store.outbox.forget(&self.state.store, peer)?;
        self.state.store.forget_contact(peer)?;
        access.pairing.revoke(peer);
        if let Ok(network) = self.network() {
            network.revoke_member(peer);
        }
        if let Some(controller) = self
            .controllers
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .remove(peer)
        {
            controller.trust_revoked()?;
        }
        self.state
            .outgoing
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .remove(peer);
        Ok(())
    }
}
