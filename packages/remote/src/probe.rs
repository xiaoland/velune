use crate::{
    ConnectionDiagnostics, ConnectionStatus, EndpointConfig, PathObserver, PlatformNetworkSnapshot,
    RemoteError, Result,
    endpoint::{bind_transport, validate_relay_url},
    identity::random_bytes,
    paths::ObservedConnection,
};
use iroh::{Endpoint, EndpointAddr, EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    task::JoinHandle,
};

mod mdns;
pub use mdns::ProbeMdnsEvent;
use mdns::{EnabledMdns, MdnsDiagnostics};

const ALPN: &[u8] = b"velune/transport-probe/1";
const MAGIC: &[u8; 8] = b"VLNPRB01";
const HEADER_BYTES: usize = 20;
const MAX_PAYLOAD_BYTES: usize = 1024;
const MAX_CONNECTIONS: usize = 16;
const MAX_STREAMS: usize = 8;
const MAX_ROUND_TRIP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct ProbeTarget {
    pub endpoint_id: String,
    pub relay_urls: Vec<String>,
    pub direct_addresses: Vec<SocketAddr>,
}
impl ProbeTarget {
    fn address(&self) -> Result<EndpointAddr> {
        if self.relay_urls.len() > 16 || self.direct_addresses.len() > 32 {
            return Err(RemoteError::Configuration);
        }
        let id = self
            .endpoint_id
            .parse::<EndpointId>()
            .map_err(|_| RemoteError::Configuration)?;
        let mut address = EndpointAddr::new(id);
        for relay in &self.relay_urls {
            address = address.with_relay_url(validate_relay_url(relay)?);
        }
        for ip in &self.direct_addresses {
            address = address.with_ip_addr(*ip);
        }
        Ok(address)
    }
}

#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
pub struct ProbeReply {
    pub sequence: u64,
    pub payload_matches: bool,
    pub elapsed_microseconds: u64,
    pub received_bytes: u64,
}

struct State {
    endpoint: Endpoint,
    closed: AtomicBool,
    connections: Mutex<HashMap<usize, ObservedConnection>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    slots: Arc<Semaphore>,
    handshake_timeout: Duration,
}

pub struct TransportProbe {
    state: Arc<State>,
    accept_task: Mutex<Option<JoinHandle<()>>>,
    shutdown_gate: tokio::sync::Mutex<ProbeShutdown>,
    discovery: MdnsDiagnostics,
}
enum ProbeShutdown {
    Open,
    Closing(JoinHandle<Result<()>>),
    Closed,
    Failed,
}
impl TransportProbe {
    pub async fn bind(config: EndpointConfig) -> Result<Self> {
        let handshake_timeout = config.request_timeout;
        let endpoint =
            bind_transport(SecretKey::from_bytes(&random_bytes()?), config, ALPN).await?;
        let state = Arc::new(State {
            endpoint,
            closed: AtomicBool::new(false),
            connections: Mutex::new(HashMap::new()),
            tasks: Mutex::new(Vec::new()),
            slots: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            handshake_timeout,
        });
        let accept_task = tokio::spawn(accept_loop(state.clone()));
        Ok(Self {
            state,
            accept_task: Mutex::new(Some(accept_task)),
            shutdown_gate: tokio::sync::Mutex::new(ProbeShutdown::Open),
            discovery: MdnsDiagnostics::default(),
        })
    }

    pub fn descriptor(&self) -> ProbeTarget {
        let address = self.state.endpoint.addr();
        ProbeTarget {
            endpoint_id: address.id.to_string(),
            relay_urls: address.relay_urls().map(ToString::to_string).collect(),
            direct_addresses: address.ip_addrs().copied().collect(),
        }
    }

    pub async fn connect(&self, target: &ProbeTarget) -> Result<ProbeConnection> {
        if self.state.closed.load(Ordering::Acquire) {
            return Err(RemoteError::Closed);
        }
        let address = target.address()?;
        let permit = self
            .state
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| RemoteError::Capacity)?;
        let connection = tokio::time::timeout(
            self.state.handshake_timeout,
            self.state.endpoint.connect(address, ALPN),
        )
        .await
        .map_err(|_| RemoteError::Timeout)?
        .map_err(|_| RemoteError::Unavailable)?;
        let observed = ObservedConnection::new(connection);
        register(&self.state, observed.clone(), permit)?;
        Ok(ProbeConnection {
            connection: observed,
            state: self.state.clone(),
            streams: Semaphore::new(MAX_STREAMS),
        })
    }

    pub fn connections(&self) -> Vec<ConnectionDiagnostics> {
        self.state
            .connections
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
            .map(crate::paths::diagnostics)
            .collect()
    }

    pub async fn close(&self) -> Result<()> {
        let mut shutdown = self.shutdown_gate.lock().await;
        if matches!(*shutdown, ProbeShutdown::Open) {
            let mdns = self.stop();
            let state = self.state.clone();
            let accept = self
                .accept_task
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .take();
            *shutdown = ProbeShutdown::Closing(tokio::spawn(async move {
                state.endpoint.close().await;
                let result = MdnsDiagnostics::close(mdns).await;
                if let Some(task) = accept {
                    let _ = task.await;
                }
                let tasks = std::mem::take(
                    &mut *state
                        .tasks
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner()),
                );
                for task in tasks {
                    let _ = task.await;
                }
                state
                    .connections
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .clear();
                result
            }));
        }
        if let ProbeShutdown::Closing(task) = &mut *shutdown {
            *shutdown = match task.await {
                Ok(Ok(())) => ProbeShutdown::Closed,
                _ => ProbeShutdown::Failed,
            };
        }
        match *shutdown {
            ProbeShutdown::Closed => Ok(()),
            ProbeShutdown::Failed => Err(RemoteError::Unavailable),
            _ => unreachable!(),
        }
    }

    fn stop(&self) -> Option<EnabledMdns> {
        self.state.closed.store(true, Ordering::Release);
        if let Ok(registry) = self.state.endpoint.address_lookup() {
            registry.clear();
        }
        let mdns = self.discovery.stop();
        if let Some(task) = self
            .accept_task
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
        {
            task.abort();
        }
        for task in self
            .state
            .tasks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .iter()
        {
            task.abort();
        }
        for connection in self
            .state
            .connections
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .values()
        {
            connection.close(0u8.into(), b"probe closed");
        }
        mdns
    }
}
impl Drop for TransportProbe {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

pub struct ProbeConnection {
    connection: ObservedConnection,
    state: Arc<State>,
    streams: Semaphore,
}
impl ProbeConnection {
    pub fn connection_status(&self) -> ConnectionStatus {
        crate::paths::snapshot(&self.connection)
    }
    pub fn diagnostics(&self) -> ConnectionDiagnostics {
        crate::paths::diagnostics(&self.connection)
    }
    pub fn observe_paths(&self) -> PathObserver {
        PathObserver::new(self.connection.clone())
    }

    pub async fn round_trip(
        &self,
        sequence: u64,
        payload: Vec<u8>,
        timeout: Duration,
    ) -> Result<ProbeReply> {
        if payload.len() > MAX_PAYLOAD_BYTES {
            return Err(RemoteError::FrameTooLarge);
        }
        if timeout.is_zero() || timeout > MAX_ROUND_TRIP_TIMEOUT {
            return Err(RemoteError::Configuration);
        }
        if self.state.closed.load(Ordering::Acquire) || self.connection.close_reason().is_some() {
            return Err(RemoteError::Closed);
        }
        let _permit = self
            .streams
            .try_acquire()
            .map_err(|_| RemoteError::Capacity)?;
        let started = tokio::time::Instant::now();
        let deadline = started + timeout;
        let (mut send, mut recv) = tokio::time::timeout_at(deadline, self.connection.open_bi())
            .await
            .map_err(|_| RemoteError::Timeout)?
            .map_err(|_| RemoteError::Unavailable)?;
        let frame = encode(sequence, &payload);
        let outcome = tokio::time::timeout_at(deadline, async {
            send.write_all(&frame)
                .await
                .map_err(|_| RemoteError::Unavailable)?;
            send.finish().map_err(|_| RemoteError::Unavailable)?;
            let response = recv
                .read_to_end(HEADER_BYTES + MAX_PAYLOAD_BYTES)
                .await
                .map_err(|_| RemoteError::Protocol)?;
            let (received_sequence, bytes) = decode(&response)?;
            Ok(ProbeReply {
                sequence: received_sequence,
                payload_matches: received_sequence == sequence && bytes == payload,
                elapsed_microseconds: u64::try_from(started.elapsed().as_micros())
                    .unwrap_or(u64::MAX),
                received_bytes: bytes.len() as u64,
            })
        })
        .await;
        match outcome {
            Ok(Ok(reply)) => Ok(reply),
            failed => {
                let _ = send.reset(1u8.into());
                let _ = recv.stop(1u8.into());
                match failed {
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(RemoteError::Timeout),
                    Ok(Ok(_)) => unreachable!(),
                }
            }
        }
    }
    pub fn close(&self) {
        self.connection
            .close(0u8.into(), b"probe connection closed");
    }
}
impl Drop for ProbeConnection {
    fn drop(&mut self) {
        self.close();
    }
}

fn encode(sequence: u64, payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(HEADER_BYTES + payload.len());
    frame.extend_from_slice(MAGIC);
    frame.extend_from_slice(&sequence.to_be_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}
fn decode(frame: &[u8]) -> Result<(u64, &[u8])> {
    if frame.len() < HEADER_BYTES || &frame[..8] != MAGIC {
        return Err(RemoteError::Protocol);
    }
    let sequence = u64::from_be_bytes(frame[8..16].try_into().map_err(|_| RemoteError::Protocol)?);
    let length = u32::from_be_bytes(
        frame[16..20]
            .try_into()
            .map_err(|_| RemoteError::Protocol)?,
    ) as usize;
    if length > MAX_PAYLOAD_BYTES || frame.len() != HEADER_BYTES + length {
        return Err(RemoteError::Protocol);
    }
    Ok((sequence, &frame[HEADER_BYTES..]))
}

async fn accept_loop(state: Arc<State>) {
    while let Some(incoming) = state.endpoint.accept().await {
        let Ok(permit) = state.slots.clone().try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        let accepted = state.clone();
        let task = tokio::spawn(async move {
            let Ok(Ok(connection)) =
                tokio::time::timeout(accepted.handshake_timeout, incoming).await
            else {
                return;
            };
            let connection = ObservedConnection::new(connection);
            if insert(&accepted, &connection).is_err() {
                return;
            }
            serve_connection(accepted, connection, permit).await;
        });
        track(&state, task);
    }
}
fn insert(state: &State, connection: &ObservedConnection) -> Result<()> {
    let mut connections = state
        .connections
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if state.closed.load(Ordering::Acquire) {
        connection.close(0u8.into(), b"probe closed");
        return Err(RemoteError::Closed);
    }
    connections.insert(connection.stable_id(), connection.clone());
    Ok(())
}
fn register(
    state: &Arc<State>,
    connection: ObservedConnection,
    permit: OwnedSemaphorePermit,
) -> Result<()> {
    insert(state, &connection)?;
    let owner = state.clone();
    let task = tokio::spawn(async move {
        serve_connection(owner, connection, permit).await;
    });
    track(state, task);
    Ok(())
}
fn track(state: &State, task: JoinHandle<()>) {
    let mut tasks = state
        .tasks
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    tasks.retain(|task| !task.is_finished());
    if state.closed.load(Ordering::Acquire) {
        task.abort();
        return;
    }
    tasks.push(task);
}
async fn serve_connection(
    state: Arc<State>,
    connection: ObservedConnection,
    _permit: OwnedSemaphorePermit,
) {
    let mut workers = tokio::task::JoinSet::new();
    loop {
        while workers.try_join_next().is_some() {}
        let Ok((mut send, mut recv)) = connection.accept_bi().await else {
            break;
        };
        if workers.len() >= MAX_STREAMS {
            let _ = send.reset(2u8.into());
            let _ = recv.stop(2u8.into());
            continue;
        }
        workers.spawn(async move {
            let result = tokio::time::timeout(MAX_ROUND_TRIP_TIMEOUT, async {
                let frame = recv
                    .read_to_end(HEADER_BYTES + MAX_PAYLOAD_BYTES)
                    .await
                    .map_err(|_| RemoteError::Protocol)?;
                decode(&frame)?;
                send.write_all(&frame)
                    .await
                    .map_err(|_| RemoteError::Unavailable)?;
                send.finish().map_err(|_| RemoteError::Unavailable)
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                let _ = send.reset(1u8.into());
                let _ = recv.stop(1u8.into());
            }
        });
    }
    state
        .connections
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .remove(&connection.stable_id());
}
