use super::*;
use futures_util::{StreamExt, stream};
use n0_watcher::Watcher;
use sha2::{Digest, Sha256};
use tokio::time::Instant as TokioInstant;

const RECONCILE_INTERVAL: Duration = Duration::from_secs(300);
const FIRST_RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(120);
const COALESCE: Duration = Duration::from_millis(150);

type DigestValue = [u8; 32];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    descriptor: EndpointDescriptor,
    bundle: TrustBundle,
}

impl Snapshot {
    fn digest(&self) -> Result<DigestValue> {
        let bytes = serde_json::to_vec(self).map_err(|_| RemoteError::Protocol)?;
        Ok(Sha256::digest(bytes).into())
    }
}

#[cfg(test)]
pub(super) fn sync_request_for_test(
    descriptor: EndpointDescriptor,
    bundle: TrustBundle,
) -> MeshRequest {
    let snapshot = Snapshot { descriptor, bundle };
    MeshRequest::Sync(SyncRequest {
        digest: snapshot.digest().unwrap(),
        known_remote: None,
        snapshot: Some(Box::new(snapshot)),
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncRequest {
    digest: DigestValue,
    known_remote: Option<DigestValue>,
    snapshot: Option<Box<Snapshot>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncReply {
    digest: DigestValue,
    snapshot: Option<Box<Snapshot>>,
}

#[derive(Clone, Copy, Default)]
struct PeerSync {
    sent: Option<DigestValue>,
    received: Option<DigestValue>,
}

#[derive(Default)]
pub(super) struct TrustSync(Mutex<HashMap<String, PeerSync>>);

impl TrustSync {
    fn peer(&self, peer: &str) -> Result<PeerSync> {
        Ok(self
            .0
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .get(peer)
            .copied()
            .unwrap_or_default())
    }

    fn record(&self, peer: &str, update: impl FnOnce(&mut PeerSync)) -> Result<()> {
        update(
            self.0
                .lock()
                .map_err(|_| RemoteError::Unavailable)?
                .entry(peer.to_owned())
                .or_default(),
        );
        Ok(())
    }
}

async fn snapshot(network: &NetworkGeneration) -> Result<Snapshot> {
    let network_descriptor = network.descriptor()?;
    let store = network.service.store.clone();
    blocking(move || {
        let bundle = store.export_trust_bundle(Some(&network_descriptor))?;
        Ok(Snapshot {
            bundle,
            descriptor: network_descriptor,
        })
    })
    .await
}

async fn apply(
    network: &NetworkGeneration,
    peer: &str,
    digest: DigestValue,
    snapshot: Snapshot,
) -> Result<()> {
    if snapshot.digest()? != digest {
        return Err(RemoteError::Protocol);
    }
    snapshot.descriptor.validate(peer)?;
    let service = network.service.clone();
    let generation = network.id;
    let sender = peer.to_owned();
    blocking(move || {
        let access = service.access()?;
        ServiceState::check_generation(&access, generation)?;
        service
            .store
            .merge_trust_bundle(&sender, &snapshot.bundle)?;
        if service.store.is_pinned(&sender)? {
            service.store.update_locator(
                &sender,
                snapshot.descriptor.name.clone(),
                locator(&snapshot.descriptor),
            )?;
        }
        Ok(())
    })
    .await?;
    network
        .mesh
        .trust_sync
        .record(peer, |state| state.received = Some(digest))
}

pub(super) async fn receive(
    network: &NetworkGeneration,
    peer: &str,
    request: SyncRequest,
) -> Result<MeshReply> {
    let service = network.service.clone();
    let generation = network.id;
    let sender = peer.to_owned();
    // A device returning to the network can learn its own revocation without
    // rejoining the mesh or receiving the current member list.
    if let Some(statement) = blocking(move || {
        let access = service.access()?;
        ServiceState::check_generation(&access, generation)?;
        service.store.local_revocation(&sender)
    })
    .await?
    {
        return Ok(MeshReply::Revoked(statement));
    }
    if let Some(remote) = request.snapshot {
        apply(network, peer, request.digest, *remote).await?;
    } else {
        immediate_member(network, peer).await?;
        if network.mesh.trust_sync.peer(peer)?.received != Some(request.digest) {
            return Ok(MeshReply::SyncNeeded);
        }
    }

    let local = snapshot(network).await?;
    let digest = local.digest()?;
    Ok(MeshReply::Sync(SyncReply {
        digest,
        snapshot: (request.known_remote != Some(digest)).then(|| Box::new(local)),
    }))
}

async fn exchange(connection: &CachedConnection, request: SyncRequest) -> Result<MeshReply> {
    let native = connection.slot.native().ok_or(RemoteError::Closed)?;
    let (send, recv) = native
        .open_bi()
        .await
        .map_err(|_| RemoteError::Unavailable)?;
    let mut io = tokio::io::join(recv, send);
    write_prefixed(&mut io, MeshRequest::Sync(request), MAX_CONTROL_FRAME).await?;
    read_prefixed(&mut io, MAX_CONTROL_FRAME).await
}

pub(super) async fn sync_peer(
    network: &NetworkGeneration,
    connection: &CachedConnection,
) -> Result<()> {
    let local = snapshot(network).await?;
    let digest = local.digest()?;
    exchange_snapshot(network, connection, &local, digest).await
}

async fn exchange_snapshot(
    network: &NetworkGeneration,
    connection: &CachedConnection,
    local: &Snapshot,
    digest: DigestValue,
) -> Result<()> {
    let peer = connection.slot.status().peer_id;
    let known = network.mesh.trust_sync.peer(&peer)?;
    let send_snapshot = |full: bool| SyncRequest {
        digest,
        known_remote: known.received,
        snapshot: full.then(|| Box::new(local.clone())),
    };
    let mut reply = exchange(connection, send_snapshot(known.sent != Some(digest))).await?;
    if matches!(reply, MeshReply::SyncNeeded) && known.sent == Some(digest) {
        reply = exchange(connection, send_snapshot(true)).await?;
    }
    match reply {
        MeshReply::Sync(SyncReply {
            digest,
            snapshot: Some(remote),
        }) => {
            apply(network, &peer, digest, *remote).await?;
        }
        MeshReply::Sync(SyncReply {
            digest,
            snapshot: None,
        }) if known.received == Some(digest) => {}
        MeshReply::Revoked(statement) => {
            if statement.issuer != peer
                || statement.subject != network.service.identity.id()
                || !statement.revoked
            {
                return Err(RemoteError::Protocol);
            }
            let service = network.service.clone();
            let generation = network.id;
            return blocking(move || {
                let access = service.access()?;
                ServiceState::check_generation(&access, generation)?;
                service.store.merge_trust_bundle(
                    &peer,
                    &TrustBundle {
                        memberships: vec![statement],
                        ..TrustBundle::default()
                    },
                )
            })
            .await;
        }
        MeshReply::Error(error) => return Err(error),
        _ => return Err(RemoteError::Protocol),
    }
    network
        .mesh
        .trust_sync
        .record(&peer, |state| state.sent = Some(digest))
}

struct Schedule {
    next: TokioInstant,
    retry: Duration,
}

pub(crate) fn start(network: Arc<NetworkGeneration>) {
    let Ok(endpoint) = network.endpoint() else {
        return;
    };
    let mut addresses = endpoint.watch_addr();
    let mut changes = network.service.store.subscribe_trust();
    let owner = network.clone();
    network.spawn_cooperative(async move {
        let mut schedules = HashMap::<String, Schedule>::new();
        let mut previous = None;
        loop {
            let address_changed = tokio::select! {
                biased;
                _ = owner.cancelled() => return,
                result = addresses.updated() => {
                    if result.is_err() { return; }
                    true
                }
                result = changes.changed() => {
                    if result.is_err() { return; }
                    false
                }
                _ = async {
                    reconcile(&owner, &mut schedules, &mut previous).await;
                    let next = schedules
                        .values()
                        .map(|schedule| schedule.next)
                        .min()
                        .unwrap_or_else(|| TokioInstant::now() + RECONCILE_INTERVAL);
                    tokio::time::sleep_until(next).await;
                } => false,
            };
            if address_changed {
                // An iroh address update can wake an unreachable peer's retry. Peers
                // that synced successfully only need a new exchange if the snapshot changed.
                let now = TokioInstant::now();
                for schedule in schedules
                    .values_mut()
                    .filter(|schedule| schedule.retry > FIRST_RETRY)
                {
                    schedule.next = now;
                }
            }
            tokio::select! {
                _ = owner.cancelled() => return,
                _ = tokio::time::sleep(COALESCE) => {}
            }
            changes.borrow_and_update();
        }
    });
}

fn mark_due(schedules: &mut HashMap<String, Schedule>) {
    let now = TokioInstant::now();
    for schedule in schedules.values_mut() {
        schedule.next = now;
    }
}

struct ReleaseIdle<'a> {
    connections: &'a AdjacentConnections,
    peer: &'a str,
}

impl Drop for ReleaseIdle<'_> {
    fn drop(&mut self) {
        self.connections.release_unused(self.peer);
    }
}

#[cfg(test)]
pub(super) async fn reconcile_once(network: &Arc<NetworkGeneration>) {
    reconcile(network, &mut HashMap::new(), &mut None).await;
}

async fn reconcile(
    network: &Arc<NetworkGeneration>,
    schedules: &mut HashMap<String, Schedule>,
    previous: &mut Option<DigestValue>,
) {
    let store = network.service.store.clone();
    let Ok(peers) = blocking(move || {
        let mut peers = BTreeSet::new();
        for contact in store.snapshot()?.contacts {
            if usable_contact(&contact) && store.is_member(&contact.peer_id)? {
                peers.insert(contact.peer_id);
            }
        }
        Ok(peers)
    })
    .await
    else {
        return;
    };
    schedules.retain(|peer, _| peers.contains(peer));
    if let Ok(mut known) = network.mesh.trust_sync.0.lock() {
        known.retain(|peer, _| peers.contains(peer));
    }
    if peers.is_empty() {
        return;
    }
    let Ok(local) = snapshot(network).await else {
        return;
    };
    let Ok(digest) = local.digest() else {
        return;
    };
    if previous.replace(digest) != Some(digest) {
        mark_due(schedules);
    }

    let now = TokioInstant::now();
    let due = peers
        .into_iter()
        .filter(|peer| {
            schedules
                .get(peer)
                .is_none_or(|schedule| schedule.next <= now)
        })
        .collect::<Vec<_>>();
    let local = &local;
    let mut work = stream::iter(due.into_iter().map(|peer| async move {
        let result = {
            let _release = ReleaseIdle {
                connections: &network.mesh.adjacent,
                peer: &peer,
            };
            tokio::time::timeout(network.timeout.min(DIAL_TIMEOUT * 2), async {
                let _operation = network.operation().await?;
                let connection = connection(network, &peer).await?;
                exchange_snapshot(network, &connection, local, digest).await
            })
            .await
        };
        (peer, matches!(result, Ok(Ok(()))))
    }))
    .buffer_unordered(SYNC_PARALLELISM);
    while let Some((peer, ok)) = work.next().await {
        let (interval, retry) = if ok {
            (RECONCILE_INTERVAL, FIRST_RETRY)
        } else {
            let delay = schedules
                .get(&peer)
                .map_or(FIRST_RETRY, |schedule| schedule.retry);
            (delay, (delay * 2).min(MAX_RETRY))
        };
        schedules.insert(
            peer,
            Schedule {
                next: TokioInstant::now() + interval,
                retry,
            },
        );
    }
}
