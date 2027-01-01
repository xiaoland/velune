use crate::{
    endpoint::NetworkGeneration,
    paths::ConnectionSlot,
    protocol::{
        Envelope, MAX_QUERY_WAIT_MS, MAX_SUBMIT_WAIT_MS, Reply, Request, read_application_reply,
    },
    wire::{ReplyEncoding, read_frame_bytes, write_frame},
    *,
};
use std::{
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};
use tokio::time::Instant;
use velune_application_api::{
    ApplicationReply, ClientViewId, Command, DeliveryClass, ExecutionContext, Failure,
};

pub(crate) struct RemoteClient {
    pub(crate) connection: Arc<ConnectionSlot>,
    pub(crate) network: Weak<NetworkGeneration>,
    pub(crate) store: Arc<DeviceStore>,
    pub(crate) registration: u64,
    pub(crate) descriptor: EndpointDescriptor,
    pub(crate) session: ClientSession,
    pub(crate) route: Option<Arc<crate::mesh::RoutedConnection>>,
    pub(crate) authorized: bool,
    pub(crate) timeout: Duration,
}
impl RemoteClient {
    pub fn descriptor(&self) -> &EndpointDescriptor {
        &self.descriptor
    }
    pub fn peer_id(&self) -> String {
        self.descriptor.endpoint_id.clone()
    }
    pub(crate) fn is_closed(&self) -> bool {
        match &self.route {
            Some(route) => route.is_closed(),
            None => self.connection.is_closed(),
        }
    }
    pub fn connection_status(&self) -> ConnectionStatus {
        let mut status = self.connection.status();
        status.peer_id = self.peer_id();
        if let Some(route) = &self.route {
            status.closed |= route.is_closed();
            if !route.via_device_ids().is_empty() {
                for path in &mut status.paths {
                    path.kind = PathKind::Other;
                }
            }
        }
        status
    }
    pub(crate) fn is_routed(&self) -> bool {
        self.route.is_some()
    }
    pub(crate) fn via_device_ids(&self) -> Vec<String> {
        self.route
            .as_ref()
            .map_or_else(Vec::new, |route| route.via_device_ids())
    }
    pub fn observe_paths(&self) -> PathObserver {
        let observer = PathObserver::from_slot(self.connection.clone());
        match &self.route {
            Some(route) => observer.with_route(self.peer_id(), route.clone()),
            None => observer,
        }
    }
    pub fn next_request_id(&self) -> Result<RequestId> {
        let sequence = self
            .session
            .next
            .try_update(Ordering::AcqRel, Ordering::Acquire, |sequence| {
                sequence.checked_add(1)
            })
            .map_err(|_| RemoteError::Capacity)?;
        Ok(RequestId {
            incarnation: self.descriptor.incarnation.clone(),
            client: self.session.id.clone(),
            sequence,
        })
    }
    #[cfg(test)]
    pub async fn submit(
        &self,
        id: RequestId,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
    ) -> Result<RequestStatus> {
        self.submit_with_wait(id, view, execution, command, None, None)
            .await
    }

    // 同步调用本来就要等待完成。快速命令可在提交的流上直接返回结果。
    pub(crate) async fn submit_for_call(
        &self,
        id: RequestId,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
        retained: Option<RetainedMessages>,
    ) -> Result<RequestStatus> {
        let wait_ms = (self.timeout.as_millis() / 3).min(u128::from(MAX_SUBMIT_WAIT_MS)) as u16;
        self.submit_with_wait(
            id,
            view,
            execution,
            command,
            (wait_ms != 0).then_some(wait_ms),
            retained,
        )
        .await
    }

    async fn submit_with_wait(
        &self,
        id: RequestId,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
        completion_wait_ms: Option<u16>,
        retained: Option<RetainedMessages>,
    ) -> Result<RequestStatus> {
        crate::protocol::validate_request_id(&id, &self.descriptor.incarnation)?;
        match self
            .rpc(Request::Submit {
                id,
                view,
                execution,
                command: Box::new(command),
                trace_context: velune_telemetry::TraceCarrier::current(),
                completion_wait_ms,
                retained: retained.filter(|_| self.route.is_none()),
            })
            .await?
        {
            Reply::Status(status) => Ok(status),
            _ => Err(RemoteError::Protocol),
        }
    }
    pub async fn query(&self, id: RequestId) -> Result<RequestStatus> {
        self.query_with_wait(id, None).await
    }

    async fn query_with_wait(&self, id: RequestId, wait_ms: Option<u16>) -> Result<RequestStatus> {
        match self
            .rpc(Request::Query {
                id,
                trace_context: velune_telemetry::TraceCarrier::current(),
                wait_ms,
            })
            .await?
        {
            Reply::Status(status) => Ok(status),
            _ => Err(RemoteError::Protocol),
        }
    }

    pub(crate) async fn query_before(
        &self,
        id: RequestId,
        deadline: Instant,
    ) -> Result<RequestStatus> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(RemoteError::Timeout);
        }
        let wait_ms = remaining
            .min(self.timeout / 2)
            .as_millis()
            .clamp(1, u128::from(MAX_QUERY_WAIT_MS)) as u16;
        tokio::time::timeout_at(deadline, self.query_with_wait(id, Some(wait_ms)))
            .await
            .map_err(|_| RemoteError::Timeout)?
    }
    pub async fn call(
        &self,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Command,
    ) -> std::result::Result<ApplicationReply, CallError> {
        let id = self.next_request_id().map_err(|error| CallError {
            request_id: None,
            failure: CallFailure::Transport(error),
        })?;
        let completion_timeout = self.timeout + command.background_timeout().unwrap_or_default();
        let result = async {
            let mut status = self
                .submit_for_call(id.clone(), view, execution, command, None)
                .await
                .map_err(CallFailure::Transport)?;
            let deadline = Instant::now() + completion_timeout;
            loop {
                match status {
                    RequestStatus::Completed(result) => {
                        return result.map(|reply| *reply).map_err(CallFailure::Business);
                    }
                    RequestStatus::Failed(error) => return Err(CallFailure::Transport(error)),
                    RequestStatus::Unknown | RequestStatus::ResultExpired => {
                        return Err(CallFailure::ResultUnavailable);
                    }
                    RequestStatus::Running => {}
                }
                status = self
                    .query_before(id.clone(), deadline)
                    .await
                    .map_err(CallFailure::Transport)?;
            }
        }
        .await;
        result.map_err(|failure| CallError {
            request_id: Some(id),
            failure,
        })
    }
    pub fn close(&self) {
        if let Some(route) = &self.route {
            route.close();
        } else {
            self.connection.close(b"client closed");
        }
    }
    pub(crate) async fn rpc(&self, mut request: Request) -> Result<Reply> {
        if self.authorized && !self.store.is_pinned(&self.peer_id())? {
            return Err(RemoteError::Unauthorized);
        }
        let network = self.network.upgrade().ok_or(RemoteError::Closed)?;
        let telemetry = network
            .service
            .telemetry
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .clone();
        let operation_name = if matches!(request, Request::Query { .. }) {
            "remote.query_request"
        } else {
            "remote.request"
        };
        let may_have_executed = matches!(&request, Request::Submit { command, .. }
            if command.delivery_class() == DeliveryClass::Effect);
        let mut observation = match &mut request {
            Request::Submit {
                id, trace_context, ..
            }
            | Request::Query {
                id, trace_context, ..
            } => telemetry.as_ref().map(|owner| {
                let mut operation = owner.operation_with_kind(
                    operation_name,
                    velune_telemetry::SpanKind::Client,
                    velune_telemetry::TraceParent::Local(trace_context.as_ref()),
                );
                operation.request_identity(&id.incarnation, &id.client, id.sequence);
                *trace_context = operation.carrier();
                operation
            }),
            _ => None,
        };
        let response_limit = if matches!(
            request,
            Request::ReadTelemetrySettings | Request::UpdateTelemetrySettings { .. }
        ) {
            32 * 1024
        } else {
            MAX_FRAME_BYTES
        };
        let future = async {
            if let Some(route) = &self.route {
                let result = tokio::select! {
                    biased;
                    _ = network.cancelled() => Err(RemoteError::Closed),
                    result = tokio::time::timeout(self.timeout, route.rpc(&network, request)) => {
                        result.map_err(|_| RemoteError::Timeout)?
                    }
                };
                if result.is_err() {
                    route.close();
                }
                return result;
            }
            let _operation = network.operation().await?;
            let connection = self.connection.native().ok_or(RemoteError::Closed)?;
            let encoding = match &request {
                Request::Submit { .. } | Request::Query { .. } => {
                    ReplyEncoding::negotiated(connection.alpn())
                }
                _ => ReplyEncoding::Json,
            };
            let mut retained_bytes = Vec::new();
            if let Request::Submit { retained, .. } = &mut request {
                if encoding == ReplyEncoding::Retained {
                    if let Some(offer) = retained {
                        retained_bytes = offer.take_bytes();
                    }
                } else {
                    *retained = None;
                }
            }
            tokio::select! {
                biased;
                _=network.cancelled()=>Err(RemoteError::Closed),
                result=tokio::time::timeout(self.timeout,async {
                    let (mut send,mut recv)=connection.open_bi().await.map_err(|_|RemoteError::Unavailable)?;
                    let version = network.application_wire();
                    write_frame(&mut send, Envelope { version, body: request }).await?;
                    let bytes = read_frame_bytes(&mut recv, response_limit).await?;
                    tokio::task::spawn_blocking(move || {
                        let json = encoding.decode_with_retained(bytes, response_limit, retained_bytes)?;
                        read_application_reply(&json, version)
                    }).await.map_err(|_| RemoteError::Protocol)?
                })=>result.map_err(|_|RemoteError::Timeout)?,
            }
        };
        let result = if let Some(operation) = &observation {
            operation.instrument(future).await
        } else {
            future.await
        };
        if let Some(operation) = &mut observation {
            let outcome = match &result {
                Ok(_) => velune_telemetry::Outcome::Success,
                Err(error) => {
                    operation.failure_class(error.class(may_have_executed));
                    velune_telemetry::Outcome::Failure
                }
            };
            operation.complete(outcome);
        }
        result
    }
}
impl Drop for RemoteClient {
    fn drop(&mut self) {
        self.close();
        if self.registration != 0
            && let Some(network) = self.network.upgrade()
        {
            network.remove(self.registration);
        }
    }
}

pub enum CallFailure {
    Transport(RemoteError),
    Business(Failure),
    ResultUnavailable,
}
pub struct CallError {
    pub request_id: Option<RequestId>,
    pub failure: CallFailure,
}
impl std::fmt::Debug for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallError")
            .field("request_id", &self.request_id)
            .finish_non_exhaustive()
    }
}
impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.failure {
            CallFailure::Transport(error) => error.fmt(f),
            CallFailure::Business(_) => f.write_str("远程业务请求未成功"),
            CallFailure::ResultUnavailable => f.write_str("请求结果已不可用；不得自动重新提交"),
        }
    }
}
impl std::error::Error for CallError {}
