use crate::{
    paths::ConnectionSlot,
    protocol::{
        ALPN, APPLICATION_WIRE_VERSION, DEFLATE_ALPN, Envelope, Reply, Request, read_application,
    },
    service::{RemoteAccessService, ServiceState},
    wire::{ReplyEncoding, read_frame_bytes, write_frame_with_size},
    *,
};
use iroh::{Endpoint, endpoint::Connection};
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{OwnedRwLockReadGuard, RwLock, Semaphore},
    task::JoinHandle,
};

use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[cfg(test)]
use std::sync::atomic::Ordering;

mod connections;
#[cfg(all(feature = "diagnostics", debug_assertions))]
mod traffic_probe;
mod transport;
use connections::Connections;
use transport::{BoundTransport, bind_transport_observed};
pub(crate) use transport::{
    bind_transport, built_in_relay_urls, classify_connect_error, validate_config,
    validate_relay_url,
};

pub(crate) struct NetworkGeneration {
    endpoint: Mutex<Option<Endpoint>>,
    pub(crate) service: Arc<ServiceState>,
    pub(crate) id: u64,
    pub(crate) timeout: Duration,
    pub(crate) mesh: crate::mesh::MeshNetwork,
    #[cfg(test)]
    blocked_outgoing: Mutex<std::collections::BTreeSet<String>>,
    #[cfg(test)]
    pub(crate) application_wire: std::sync::atomic::AtomicU16,
    #[cfg(test)]
    pub(crate) rejected_application_frames: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(crate) hello_probe: Mutex<Option<crate::mesh_acceptance::HelloProbe>>,
    lookup_urls: Vec<String>,
    withdrawn_lookup_urls: std::collections::BTreeSet<String>,
    peer_lookup: crate::lookup::PeerLookup,
    lookup_observations: crate::lookup::LookupObservations,
    last_facility_status: Mutex<Vec<FacilityStatus>>,
    mdns: Mutex<Option<iroh_mdns_address_lookup::MdnsAddressLookup>>,
    mdns_updates: tokio::sync::Mutex<()>,
    cancelled: CancellationToken,
    operations: Arc<RwLock<()>>,
    connections: Connections,
    forced_tasks: Mutex<Vec<JoinHandle<()>>>,
    cooperative_tasks: TaskTracker,
    requests: Semaphore,
}
impl NetworkGeneration {
    pub(crate) fn application_wire(&self) -> u16 {
        #[cfg(test)]
        return self.application_wire.load(Ordering::Acquire);
        #[cfg(not(test))]
        return APPLICATION_WIRE_VERSION;
    }

    #[cfg(test)]
    pub(crate) async fn observe_hello(&self, request: &Request, routed: bool) {
        if !matches!(request, Request::Hello) {
            return;
        }
        let probe = self
            .hello_probe
            .lock()
            .unwrap()
            .as_mut()
            .map(|probe| probe.record(routed));
        if let Some(delay) = probe {
            tokio::time::sleep(delay).await;
        }
    }

    #[cfg(test)]
    pub(crate) fn observe_rejection<T>(&self, request: &Result<T>) {
        if matches!(request, Err(RemoteError::ApplicationWireMismatch { .. })) {
            self.rejected_application_frames
                .fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(crate) async fn bind(
        service: Arc<ServiceState>,
        id: u64,
        config: EndpointConfig,
    ) -> Result<Arc<Self>> {
        let interfaces = service
            .network_facts
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .as_ref()
            .map(crate::network::mdns_ipv4_interfaces)
            .transpose()?
            .unwrap_or_else(crate::network::host_mdns_interfaces);
        let withdrawn_lookup_urls = service
            .store
            .network_settings
            .get()?
            .map(|settings| settings.withdrawn_lookup_urls)
            .unwrap_or_default();
        let lookup_observations = crate::lookup::LookupObservations::default();
        #[cfg(all(feature = "diagnostics", debug_assertions))]
        let relay_address_discovery = !service.store.without_relay_address_discovery();
        #[cfg(not(all(feature = "diagnostics", debug_assertions)))]
        let relay_address_discovery = true;
        let BoundTransport {
            endpoint,
            lookup_urls,
        } = bind_transport_observed(
            service.identity.key.clone(),
            config.clone(),
            ALPN,
            lookup_observations.clone(),
            relay_address_discovery,
        )
        .await?;
        let registry = match endpoint.address_lookup() {
            Ok(registry) => registry,
            Err(_) => {
                endpoint.close().await;
                return Err(RemoteError::Unavailable);
            }
        };
        let peer_lookup = crate::lookup::PeerLookup::default();
        registry.add(peer_lookup.clone());
        let mdns = if config.local_discovery {
            let state = Arc::downgrade(&service);
            let service = match iroh_mdns_address_lookup::MdnsAddressLookup::builder()
                .discovery_cadence(Duration::from_secs(10))
                .ipv4_interfaces(interfaces)
                .build(endpoint.id())
            {
                Ok(service) => service,
                Err(_) => {
                    registry.clear();
                    endpoint.close().await;
                    return Err(RemoteError::Unavailable);
                }
            };
            // Filter before the mDNS publisher sees the update. A change to a reflexive
            // address should neither reannounce an unchanged LAN record nor offer a WAN
            // candidate to a peer that found the endpoint over multicast.
            let filter = iroh::address_lookup::AddrFilter::new(move |addresses| {
                let local = state
                    .upgrade()
                    .and_then(|state| {
                        let facts = state.network_facts.lock().ok()?;
                        facts.as_ref().map(crate::network::platform_lan_ips)
                    })
                    .or_else(crate::network::host_interface_ips);
                let Some(local) = local else {
                    return std::borrow::Cow::Borrowed(addresses);
                };
                let addresses = addresses.iter().filter(|address| {
                    !matches!(address, iroh::TransportAddr::Ip(ip) if !local.contains(&ip.ip()))
                });
                std::borrow::Cow::Owned(addresses.cloned().collect())
            });
            registry.add(iroh::address_lookup::FilteredAddressLookup::new(
                service.clone(),
                filter,
            ));
            Some(service)
        } else {
            None
        };
        Ok(Arc::new(Self {
            endpoint: Mutex::new(Some(endpoint)),
            service,
            id,
            timeout: config.request_timeout,
            mesh: crate::mesh::MeshNetwork::default(),
            #[cfg(test)]
            blocked_outgoing: Mutex::new(std::collections::BTreeSet::new()),
            #[cfg(test)]
            application_wire: std::sync::atomic::AtomicU16::new(APPLICATION_WIRE_VERSION),
            #[cfg(test)]
            rejected_application_frames: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            hello_probe: Mutex::new(None),
            withdrawn_lookup_urls,
            lookup_urls,
            peer_lookup,
            lookup_observations,
            last_facility_status: Mutex::new(Vec::new()),
            mdns: Mutex::new(mdns),
            mdns_updates: tokio::sync::Mutex::new(()),
            cancelled: CancellationToken::new(),
            operations: Arc::new(RwLock::new(())),
            connections: Connections::default(),
            forced_tasks: Mutex::new(Vec::new()),
            cooperative_tasks: TaskTracker::new(),
            requests: Semaphore::new(8),
        }))
    }
    pub(crate) fn start(self: &Arc<Self>) {
        let owner = self.clone();
        self.spawn_cooperative(accept_loop(owner));
        crate::mesh::start(self.clone());
        #[cfg(all(feature = "diagnostics", debug_assertions))]
        traffic_probe::start(self);
    }
    pub(crate) fn endpoint(&self) -> Result<Endpoint> {
        self.endpoint
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .clone()
            .ok_or(RemoteError::Closed)
    }
    pub(crate) fn prepare_peer(&self, peer: &str, locator: &DeviceLocator) -> Result<Endpoint> {
        #[cfg(test)]
        if self
            .blocked_outgoing
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .contains(peer)
        {
            return Err(RemoteError::Unavailable);
        }
        let endpoint = self.endpoint()?;
        self.peer_lookup.configure(
            peer,
            locator,
            &endpoint,
            &self.lookup_observations,
            &self.withdrawn_lookup_urls,
        )?;
        Ok(endpoint)
    }
    #[cfg(test)]
    pub(crate) fn block_outgoing_for_test(&self, peer: &str, blocked: bool) -> Result<()> {
        crate::store::parse_peer(peer)?;
        let mut peers = self
            .blocked_outgoing
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        if blocked {
            peers.insert(peer.into());
        } else {
            peers.remove(peer);
        }
        drop(peers);
        if blocked {
            self.connections.block_outgoing_for_test(peer)?;
        }
        Ok(())
    }
    pub(crate) fn facility_status(&self) -> Result<Vec<FacilityStatus>> {
        use n0_watcher::Watcher;
        let endpoint = self.endpoint()?;
        let mut facilities = self.lookup_observations.statuses()?;
        for status in endpoint.home_relay_status().get() {
            let reachability = if status.is_connected() {
                FacilityReachability::Reachable
            } else if status.auth_denied_reason().is_some() {
                FacilityReachability::AuthenticationDenied
            } else if status.last_error().is_some() {
                FacilityReachability::Unavailable
            } else {
                FacilityReachability::Connecting
            };
            facilities.push(FacilityStatus {
                kind: FacilityKind::HomeRelay,
                url: status.url().to_string(),
                reachability,
            });
        }
        let mut previous = self
            .last_facility_status
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        if *previous != facilities {
            *previous = facilities.clone();
            self.service.store.touch();
        }
        Ok(facilities)
    }
    pub(crate) fn descriptor(&self) -> Result<EndpointDescriptor> {
        let endpoint = self.endpoint.lock().map_err(|_| RemoteError::Unavailable)?;
        let addr = endpoint.as_ref().ok_or(RemoteError::Closed)?.addr();
        let interfaces = crate::network::host_interface_ips();
        Ok(EndpointDescriptor {
            version: PROTOCOL_VERSION,
            endpoint_id: addr.id.to_string(),
            name: self.service.identity.name.clone(),
            incarnation: self.service.incarnation.clone(),
            relay_urls: addr.relay_urls().map(ToString::to_string).collect(),
            direct_addresses: addr
                .ip_addrs()
                .filter(|address| {
                    interfaces
                        .as_ref()
                        .is_none_or(|ips| ips.contains(&address.ip()))
                })
                .copied()
                .collect(),
            lookup_urls: self.lookup_urls.clone(),
        })
    }
    pub(crate) async fn operation(&self) -> Result<OwnedRwLockReadGuard<()>> {
        let guard = self.operations.clone().read_owned().await;
        if self.cancelled.is_cancelled() {
            return Err(RemoteError::Closed);
        }
        Ok(guard)
    }
    pub(crate) async fn cancelled(&self) {
        self.cancelled.cancelled().await;
    }
    pub(crate) async fn network_change(&self) -> Result<()> {
        let _operation = self.operation().await?;
        let endpoint = self.endpoint()?;
        tokio::select! {
            biased;
            _=self.cancelled()=>Err(RemoteError::Closed),
            _=endpoint.network_change()=>Ok(()),
        }
    }
    pub(crate) async fn refresh_local_discovery(&self) -> Result<u64> {
        let _serial = self.mdns_updates.lock().await;
        let _operation = self.operation().await?;
        let interfaces = self
            .service
            .network_facts
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .as_ref()
            .map(crate::network::mdns_ipv4_interfaces)
            .transpose()?
            .unwrap_or_else(crate::network::host_mdns_interfaces);
        let service = self
            .mdns
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .as_ref()
            .cloned();
        let Some(service) = service else {
            return Ok(0);
        };
        tokio::select! {
            biased;
            _=self.cancelled()=>Err(RemoteError::Closed),
            generation=service.set_ipv4_interfaces(interfaces)=>generation.map_err(|_|RemoteError::Unavailable),
        }
    }
    pub(crate) fn register(
        &self,
        connection: Connection,
        incoming: bool,
    ) -> Result<(u64, Arc<ConnectionSlot>)> {
        let access = self.service.access()?;
        ServiceState::check_generation(&access, self.id)?;
        let mesh = connection.alpn() == crate::mesh::ALPN;
        if self.cancelled.is_cancelled() || (incoming && !mesh && !access.ingress) {
            connection.close(0u8.into(), b"ingress closed");
            return Err(RemoteError::Closed);
        }
        self.connections.register(connection, incoming, mesh)
    }
    pub(crate) fn remove(&self, id: u64) {
        self.connections.remove(id);
    }
    pub(crate) fn close_incoming(&self) {
        self.connections.close_incoming();
    }
    pub(crate) fn revoke_member(&self, peer: &str) {
        self.connections.revoke_member(peer);
    }
    pub(crate) fn spawn_cooperative(&self, task: impl Future<Output = ()> + Send + 'static) {
        let _admission = self
            .forced_tasks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !self.cancelled.is_cancelled() {
            self.cooperative_tasks.spawn(task);
        }
    }

    fn spawn_forced(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self
            .forced_tasks
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if !self.cancelled.is_cancelled() {
            tasks.retain(|task| !task.is_finished());
            tasks.push(tokio::spawn(task));
        }
    }
    pub(crate) fn stop(
        &self,
    ) -> (
        Option<Endpoint>,
        Option<iroh_mdns_address_lookup::MdnsAddressLookup>,
    ) {
        {
            let tasks = self
                .forced_tasks
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            self.cancelled.cancel();
            self.cooperative_tasks.close();
            for task in tasks.iter() {
                task.abort();
            }
        }
        self.connections.close_all();
        if let Ok(endpoint) = self.endpoint()
            && let Ok(registry) = endpoint.address_lookup()
        {
            registry.clear();
        }
        self.peer_lookup.clear();
        let mdns = self
            .mdns
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        let endpoint = self
            .endpoint
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        (endpoint, mdns)
    }
    pub(crate) async fn close(&self) -> Result<()> {
        let (endpoint, mdns) = self.stop();
        if let Some(endpoint) = &endpoint {
            endpoint.close().await;
        }
        let mdns_result = if let Some(mdns) = mdns {
            mdns.close().await.map_err(|_| RemoteError::Unavailable)
        } else {
            Ok(())
        };
        let forced_tasks = std::mem::take(
            &mut *self
                .forced_tasks
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()),
        );
        for task in forced_tasks {
            let _ = task.await;
        }
        self.cooperative_tasks.wait().await;
        let _drained = self.operations.write().await;
        self.connections.clear();
        drop(endpoint);
        if mdns_result.is_err() {
            self.service.access()?.closed = true;
        }
        mdns_result
    }
}
impl RemoteAccessService {
    pub(crate) async fn connect_client(
        &self,
        peer: &str,
        session: ClientSession,
    ) -> Result<RemoteClient> {
        let contact = self.state.store.contact(peer)?;
        if !contact.hosts_sessions
            || !matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
        {
            return Err(RemoteError::Unauthorized);
        }
        self.connect_member_client(peer, session).await
    }

    pub(crate) async fn connect_member_client(
        &self,
        peer: &str,
        session: ClientSession,
    ) -> Result<RemoteClient> {
        let direct = self.connect_direct_member(peer, session.clone());
        let routed = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            crate::mesh::connect(self.network()?, peer, session.clone()).await
        };
        tokio::pin!(direct, routed);
        tokio::select! {
            result = &mut direct => match result {
                Ok(client) => Ok(client),
                Err(RemoteError::Unavailable | RemoteError::Timeout
                    | RemoteError::Closed | RemoteError::Unauthorized) => routed.await,
                Err(error) => Err(error),
            },
            result = &mut routed => match result {
                Ok(client) => Ok(client),
                Err(error @ (RemoteError::ApplicationWireMismatch { .. }
                    | RemoteError::ApplicationWireUnreported { .. })) => Err(error),
                Err(_) => direct.await,
            },
        }
    }
    pub(crate) async fn connect_direct_client(
        &self,
        peer: &str,
        session: ClientSession,
    ) -> Result<RemoteClient> {
        let contact = self.state.store.contact(peer)?;
        if !contact.hosts_sessions
            || !matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
        {
            return Err(RemoteError::Unauthorized);
        }
        self.connect_direct_member(peer, session).await
    }

    async fn connect_direct_member(
        &self,
        peer: &str,
        session: ClientSession,
    ) -> Result<RemoteClient> {
        let contact = self.state.store.contact(peer)?;
        if !self.state.store.active_member(peer)?
            || !matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
        {
            return Err(RemoteError::Unauthorized);
        }
        let mut client = self
            .dial_locator(peer, contact.name, &contact.locator, session, true)
            .await?;
        client.descriptor = crate::hello::accept(peer, client.rpc(Request::Hello).await?)?;
        Ok(client)
    }
    pub(crate) async fn dial_locator(
        &self,
        peer: &str,
        name: String,
        locator: &DeviceLocator,
        session: ClientSession,
        authorized: bool,
    ) -> Result<RemoteClient> {
        if authorized && !self.state.store.is_pinned(peer)? {
            return Err(RemoteError::Unauthorized);
        }
        let address = locator.address(peer)?;
        let network = self.network()?;
        let _operation = network.operation().await?;
        let endpoint = network.prepare_peer(peer, locator)?;
        let dial = async {
            let options = iroh::endpoint::ConnectOptions::default()
                .with_additional_alpns(vec![DEFLATE_ALPN.to_vec(), ALPN.to_vec()]);
            let connecting = endpoint
                .connect_with_opts(address, crate::protocol::RETAINED_ALPN, options)
                .await?;
            Ok::<_, iroh::endpoint::ConnectError>(connecting.await?)
        };
        let connection = tokio::select! {
            biased;
            _=network.cancelled()=>return Err(RemoteError::Closed),
            result = tokio::time::timeout(network.timeout, dial) => {
                result.map_err(|_| RemoteError::Timeout)?.map_err(classify_connect_error)?
            },
        };
        let (registration, connection) = network.register(connection, false)?;
        Ok(RemoteClient {
            connection,
            network: Arc::downgrade(&network),
            store: self.state.store.clone(),
            registration,
            descriptor: EndpointDescriptor {
                version: PROTOCOL_VERSION,
                endpoint_id: peer.into(),
                name,
                incarnation: String::new(),
                relay_urls: locator.relay_urls.clone(),
                direct_addresses: locator.direct_addresses.clone(),
                lookup_urls: locator.lookup_urls.clone(),
            },
            session,
            route: None,
            authorized,
            timeout: network.timeout,
        })
    }
}
async fn accept_loop(network: Arc<NetworkGeneration>) {
    let Ok(endpoint) = network.endpoint() else {
        return;
    };
    let permits = Arc::new(Semaphore::new(64));
    loop {
        let incoming = tokio::select! {
            biased;
            _ = network.cancelled() => return,
            incoming = endpoint.accept() => incoming,
        };
        let Some(incoming) = incoming else {
            return;
        };
        let allowed = network
            .service
            .access()
            .is_ok_and(|access| access.generation == Some(network.id) && !access.closed);
        if !allowed {
            incoming.refuse();
            continue;
        }
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            incoming.refuse();
            continue;
        };
        let owner = network.clone();
        network.spawn_forced(async move {
            let _permit = permit;
            let Ok(Ok(connection)) = tokio::time::timeout(owner.timeout, incoming).await else {
                return;
            };
            if connection.alpn() == crate::port_forward::ALPN {
                crate::port_forward::serve(owner, connection).await;
                return;
            }
            if connection.alpn() == crate::mcp::ALPN {
                crate::mcp::serve(&owner, connection).await;
                return;
            }
            if connection.alpn() == crate::session_share::ALPN {
                crate::session_share::serve(&owner, connection).await;
                return;
            }
            let Ok((registration, connection)) = owner.register(connection, true) else {
                return;
            };
            let connection_id = connection.status().connection_id;
            if connection
                .native()
                .is_some_and(|native| native.alpn() == crate::mesh::ALPN)
            {
                crate::mesh::serve(owner.clone(), connection).await;
            } else {
                serve_connection(owner.clone(), connection).await;
            }
            owner.service.pairing_disconnected(connection_id);
            owner.remove(registration);
        });
    }
}
async fn serve_connection(network: Arc<NetworkGeneration>, slot: Arc<ConnectionSlot>) {
    let Some(connection) = slot.native() else {
        return;
    };
    let encoding = ReplyEncoding::negotiated(connection.alpn());
    let permits = Arc::new(Semaphore::new(8));
    loop {
        let streams = tokio::time::timeout(Duration::from_secs(300), connection.accept_bi()).await;
        let Ok(Ok((mut send, mut recv))) = streams else {
            slot.close(b"idle or closed");
            break;
        };
        let Ok(permit) = permits.clone().try_acquire_owned() else {
            let _ = send.reset(2u8.into());
            let _ = recv.stop(2u8.into());
            continue;
        };
        let owner = network.clone();
        let request_slot = slot.clone();
        let peer = connection.remote_id().to_string();
        network.spawn_forced(async move {
            let _permit = permit;
            let result = tokio::time::timeout(owner.timeout, async {
                let request_permit = owner
                    .requests
                    .acquire()
                    .await
                    .map_err(|_| RemoteError::Closed)?;
                let limit = if owner
                    .service
                    .store
                    .allows_control(&owner.service.identity.id(), &peer)?
                {
                    MAX_FRAME_BYTES
                } else {
                    16 * 1024
                };
                let version = owner.application_wire();
                let request = match read_frame_bytes(&mut recv, limit).await {
                    Ok(bytes) => {
                        tokio::task::spawn_blocking(move || read_application(&bytes, version))
                            .await
                            .map_err(|_| RemoteError::Protocol)?
                    }
                    Err(error) => Err(error),
                };
                #[cfg(test)]
                {
                    owner.observe_rejection(&request);
                    if let Ok(body) = &request {
                        owner.observe_hello(body, false).await;
                    }
                }
                let mut retained = None;
                let mut measurement = None;
                let reply = match request {
                    Ok(mut body) => {
                        if let Request::Submit {
                            command, retained: offer, ..
                        } = &mut body
                        {
                            retained = offer.take();
                            if tracing::enabled!(target: "velune_remote_debug", tracing::Level::DEBUG) {
                                measurement = Some((command.kind(), std::time::Instant::now()));
                            }
                        }
                        if matches!(
                            body,
                            Request::PairBegin { .. }
                                | Request::PairReady { .. }
                                | Request::PairStatus { .. }
                                | Request::PairCancel { .. }
                        ) {
                            let native = request_slot.native().ok_or(RemoteError::Closed)?;
                            owner
                                .service
                                .dispatch_pairing(owner.id, &native, &request_slot, body)
                        } else {
                            let descriptor = matches!(body, Request::Hello)
                                .then(|| owner.descriptor())
                                .transpose()?;
                            tokio::select! {
                                _ = send.stopped() => return Err(RemoteError::Closed),
                                reply = owner.service.dispatch(
                                    owner.id,
                                    peer,
                                    descriptor,
                                    body,
                                    owner.timeout,
                                    Some(request_permit),
                                ) => reply,
                            }
                        }
                    }
                    Err(error) => Reply::Error(error),
                };
                let observation = reply.measured_observation();
                let encoding = match &reply {
                    Reply::Status(RequestStatus::Completed(Ok(_))) => encoding,
                    _ => ReplyEncoding::Json,
                };
                let bytes = write_frame_with_size(
                    &mut send,
                    Envelope {
                        version,
                        body: reply,
                    },
                    encoding,
                    retained,
                )
                .await?;
                owner.service.record_observation_reply(observation, bytes);
                if let Some((command, start)) = measurement {
                    tracing::debug!(target: "velune_remote_debug", ?command, bytes, micros = start.elapsed().as_micros() as u64, "remote.reply");
                }
                Ok::<(), RemoteError>(())
            })
            .await;
            if !matches!(result, Ok(Ok(()))) {
                let _ = send.reset(1u8.into());
                let _ = recv.stop(1u8.into());
            }
        });
    }
}
