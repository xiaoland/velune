//! A forwarding rule owns one authenticated connection. The first bidirectional
//! stream negotiates the rule. Subsequent streams each carry exactly one TCP
//! connection, opened by the listening endpoint (including in reverse mode).
//! No application RPC, pairing credential or shared-session grant can open one.
use crate::{
    ContactConfirmation, RemoteAccessService, RemoteError, Result,
    endpoint::{NetworkGeneration, classify_connect_error},
    identity::random_id,
    service::{Access, ServiceState},
    wire,
};
use iroh::endpoint::{Connection, SendStream};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

mod target;
mod tunnel;
use target::{Target, listen, local_url, requested_port};

pub(crate) const ALPN: &[u8] = b"velune/port-forward/1";
const MAX_RULES: usize = 16;
const SETUP_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum PortForwardDirection {
    Forward,
    Reverse,
}

#[derive(Clone, Serialize, uniffi::Record)]
pub struct PortForward {
    pub id: String,
    pub peer_id: String,
    pub initiated_here: bool,
    pub listening_here: bool,
    pub listen_port: u16,
    pub target_port: u16,
    pub target_unreachable: bool,
    /// Only present on the listening device. May contain private URL fragments.
    #[serde(skip)]
    pub web_url: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    direction: PortForwardDirection,
    target: Target,
    listen_port: Option<u16>,
}

struct Active {
    info: PortForward,
    target: Target,
    stop: CancellationToken,
    stopped: CancellationToken,
}

#[derive(Default)]
pub(crate) struct Registry(Mutex<Vec<Active>>);
impl Registry {
    pub(crate) fn snapshot(&self) -> Result<Vec<PortForward>> {
        Ok(self
            .entries()?
            .iter()
            .map(|active| active.info.clone())
            .collect())
    }

    fn entries(&self) -> Result<std::sync::MutexGuard<'_, Vec<Active>>> {
        self.0.lock().map_err(|_| RemoteError::Unavailable)
    }

    // Reopening a second document on the same web service should preserve the
    // browser's origin, including its cookies and local storage.
    fn reopen(&self, peer: &str, target: Target, page: &url::Url) -> Result<Option<PortForward>> {
        let mut entries = self.entries()?;
        let Some(index) = entries.iter().rposition(|active| {
            active.info.initiated_here
                && active.info.listening_here
                && active.info.peer_id == peer
                && active.target == target
                && !active.stop.is_cancelled()
        }) else {
            return Ok(None);
        };
        // Management views show the most recently used rule first, also when
        // the browser reuses an existing port for a different document.
        let url = local_url(Some(page.clone()), entries[index].info.listen_port)?;
        let mut existing = entries.remove(index);
        existing.info.web_url = Some(url);
        let info = existing.info.clone();
        entries.push(existing);
        Ok(Some(info))
    }

    fn insert(&self, active: Active) -> Result<()> {
        let mut entries = self.entries()?;
        if entries.len() >= MAX_RULES {
            return Err(RemoteError::Capacity);
        }
        let rule = &active.info;
        // A listener on this device must never become another rule's upstream,
        // including when the service rule was created before the listener.
        for entry in entries.iter() {
            let other = &entry.info;
            if rule.listening_here != other.listening_here {
                let (listener, service) = if rule.listening_here {
                    (rule, other)
                } else {
                    (other, rule)
                };
                if listener.listen_port == service.target_port {
                    return Err(RemoteError::PortForwardLoop);
                }
            }
        }
        entries.push(active);
        Ok(())
    }
}

impl RemoteAccessService {
    pub fn set_port_forward_ingress(&self, enabled: bool) -> Result<()> {
        let access = self.state.access()?;
        if access.closed {
            return Err(RemoteError::Closed);
        }
        self.state.store.set_port_forward_ingress(enabled)?;
        if !enabled {
            for entry in self.state.port_forwards.entries()?.iter() {
                if !entry.info.initiated_here {
                    entry.stop.cancel();
                }
            }
        }
        Ok(())
    }

    pub async fn stop_port_forward(&self, id: &str) -> Result<()> {
        let stopped = {
            let entries = self.state.port_forwards.entries()?;
            let Some(active) = entries.iter().find(|a| a.info.id == id) else {
                return Ok(());
            };
            active.stop.cancel();
            active.stopped.clone()
        };
        // A successful local stop means the listening socket has been released.
        stopped.cancelled().await;
        Ok(())
    }

    pub async fn start_port_forward(
        &self,
        peer: &str,
        direction: PortForwardDirection,
        target: &str,
        listen_port: &str,
    ) -> Result<PortForward> {
        let (target, page) = Target::parse(target, direction)?;
        let requested = requested_port(listen_port)?;
        let network = self.network()?;
        let _operation = network.operation().await?;
        let contact = self.state.store.contact(peer)?;
        if !matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
            || !self.state.store.active_member(peer)?
        {
            return Err(RemoteError::Unauthorized);
        }
        if requested.is_none()
            && let Some(url) = &page
            && let Some(info) = self.state.port_forwards.reopen(peer, target, url)?
        {
            self.state.store.touch();
            return Ok(info);
        }
        let endpoint = network.prepare_peer(peer, &contact.locator)?;
        let address = contact.locator.address(peer)?;
        let start = async {
            let listening = direction == PortForwardDirection::Forward;
            let listener = if listening {
                Some(listen(requested, target.port).await?)
            } else {
                None
            };
            let listen_port = if let Some(local) = &listener {
                Some(bound_port(local)?)
            } else {
                requested
            };
            let connection = endpoint
                .connect(address, ALPN)
                .await
                .map_err(classify_connect_error)?;
            let link = Link::register(network.clone(), connection, true)?;
            let (mut send, mut recv) = link
                .connection
                .open_bi()
                .await
                .map_err(|_| RemoteError::Closed)?;
            wire::write_frame(
                &mut send,
                Request {
                    direction,
                    target,
                    listen_port,
                },
            )
            .await?;
            let actual = wire::read_frame::<Result<u16>>(&mut recv, SETUP_BYTES)
                .await?
                .map_err(setup_error)?;
            if actual == 0 || listen_port.is_some_and(|port| port != actual) {
                return Err(RemoteError::Protocol);
            }
            let info = link.activate(listener.is_some(), actual, target, page)?;
            link.run(listener, target);
            Ok(info)
        };
        tokio::select! {
            biased;
            _ = network.cancelled() => Err(RemoteError::Closed),
            result = tokio::time::timeout(network.timeout, start) => result.unwrap_or(Err(RemoteError::Timeout)),
        }
    }
}

fn bound_port(listener: &TcpListener) -> Result<u16> {
    Ok(listener
        .local_addr()
        .map_err(|_| RemoteError::ListenPortUnavailable)?
        .port())
}

pub(crate) async fn serve(network: Arc<NetworkGeneration>, connection: Connection) {
    let _ = tokio::time::timeout(network.timeout, async {
        let (mut send, mut recv) = connection
            .accept_bi()
            .await
            .map_err(|_| RemoteError::Closed)?;
        let request = wire::read_frame::<Request>(&mut recv, SETUP_BYTES).await?;
        let peer = connection.remote_id().to_string();
        let (listener, port) = match prepare(&network, &peer, &request).await {
            Ok(prepared) => prepared,
            Err(error) => return reject(&mut send, error).await,
        };
        let link = Link::register(network.clone(), connection, false)?;
        // Keep the connection alive until the rejection reaches its initiator.
        if let Err(error) = link.activate(listener.is_some(), port, request.target, None) {
            return reject(&mut send, error).await;
        }
        wire::write_frame(&mut send, Ok::<u16, RemoteError>(port)).await?;
        link.run(listener, request.target);
        Ok::<(), RemoteError>(())
    })
    .await;
}

// Only report failures that belong to this negotiation. In particular, another
// endpoint cannot report problems about local credentials, storage or pairing.
fn setup_error(error: RemoteError) -> RemoteError {
    use RemoteError::*;
    match error {
        Unauthorized
        | IngressDisabled
        | PortForwardDisabled
        | InvalidForwardTarget
        | InvalidListenPort
        | ListenPortUnavailable
        | PortForwardLoop
        | Capacity
        | Closed
        | Unavailable => error,
        _ => Protocol,
    }
}

async fn reject(send: &mut SendStream, error: RemoteError) -> Result<()> {
    wire::write_frame(send, Err::<u16, _>(setup_error(error))).await?;
    let _ = send.stopped().await;
    Ok(())
}

async fn prepare(
    network: &NetworkGeneration,
    peer: &str,
    request: &Request,
) -> Result<(Option<TcpListener>, u16)> {
    drop(authorize(network, peer, false)?);
    if request.target.port == 0 {
        return Err(RemoteError::InvalidForwardTarget);
    }
    let (listener, port) = match request.direction {
        PortForwardDirection::Forward => {
            let port = request
                .listen_port
                .filter(|p| *p != 0)
                .ok_or(RemoteError::InvalidListenPort)?;
            (None, port)
        }
        PortForwardDirection::Reverse => {
            let listener = listen(request.listen_port, request.target.port).await?;
            let port = bound_port(&listener)?;
            (Some(listener), port)
        }
    };
    Ok((listener, port))
}

fn authorize<'a>(
    network: &'a NetworkGeneration,
    peer: &str,
    initiated_here: bool,
) -> Result<MutexGuard<'a, Access>> {
    let access = network.service.access()?;
    ServiceState::check_generation(&access, network.id)?;
    if !network.service.store.active_member(peer)? {
        return Err(RemoteError::Unauthorized);
    }
    if !initiated_here {
        if !access.ingress {
            return Err(RemoteError::IngressDisabled);
        }
        if !network.service.store.port_forward_ingress()? {
            return Err(RemoteError::PortForwardDisabled);
        }
    }
    Ok(access)
}

struct Link {
    network: Arc<NetworkGeneration>,
    registration: u64,
    connection: Connection,
    peer: String,
    id: String,
    initiated_here: bool,
    stop: CancellationToken,
    stopped: CancellationToken,
}

impl Link {
    fn register(
        network: Arc<NetworkGeneration>,
        connection: Connection,
        initiated_here: bool,
    ) -> Result<Self> {
        let id = random_id()?;
        let peer = connection.remote_id().to_string();
        let (registration, _) = network.register(connection.clone(), !initiated_here)?;
        Ok(Self {
            network,
            registration,
            connection,
            peer,
            id,
            initiated_here,
            stop: CancellationToken::new(),
            stopped: CancellationToken::new(),
        })
    }

    fn activate(
        &self,
        listening_here: bool,
        port: u16,
        target: Target,
        page: Option<url::Url>,
    ) -> Result<PortForward> {
        let info = PortForward {
            id: self.id.clone(),
            peer_id: self.peer.clone(),
            initiated_here: self.initiated_here,
            listening_here,
            listen_port: port,
            target_port: target.port,
            target_unreachable: false,
            web_url: if listening_here {
                Some(local_url(page, port)?)
            } else {
                None
            },
        };
        // Revoking ingress must see this link or prevent its admission.
        let _access = authorize(&self.network, &self.peer, self.initiated_here)?;
        self.network.service.port_forwards.insert(Active {
            info: info.clone(),
            target,
            stop: self.stop.clone(),
            stopped: self.stopped.clone(),
        })?;
        self.network.service.store.touch();
        Ok(info)
    }

    fn run(self, listener: Option<TcpListener>, target: Target) {
        let network = self.network.clone();
        network.spawn_cooperative(async move {
            let mut trust = self.network.service.store.subscribe_trust();
            let revoked = async {
                loop {
                    if authorize(&self.network, &self.peer, self.initiated_here).is_err() {
                        break;
                    }
                    if trust.changed().await.is_err() {
                        break;
                    }
                }
            };
            tokio::select! {
                biased;
                _ = self.stop.cancelled() => {},
                _ = self.network.cancelled() => {},
                _ = self.connection.closed() => {},
                _ = revoked => {},
                _ = tunnel::relay(&self, listener, target) => {},
            }
        });
    }

    fn set_unreachable(&self, failed: bool) {
        let service = &self.network.service;
        if let Ok(mut entries) = service.port_forwards.entries()
            && let Some(active) = entries.iter_mut().find(|entry| entry.info.id == self.id)
            && active.info.target_unreachable != failed
        {
            active.info.target_unreachable = failed;
            service.store.touch();
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.connection.close(0u8.into(), b"forward closed");
        self.network.remove(self.registration);
        let service = &self.network.service;
        if let Ok(mut entries) = service.port_forwards.entries()
            && let Some(index) = entries.iter().position(|entry| entry.info.id == self.id)
        {
            entries.remove(index);
            service.store.touch();
        }
        self.stopped.cancel();
    }
}
