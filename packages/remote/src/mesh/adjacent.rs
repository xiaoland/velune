use super::*;
use crate::{ContactConfirmation, DeviceContact};
use std::sync::{Weak, atomic::AtomicU64};

const MAX_CACHE: usize = 16;

pub(super) struct CachedConnection {
    pub(super) slot: Arc<ConnectionSlot>,
    network: Weak<NetworkGeneration>,
    registration: u64,
    used: AtomicU64,
    pub(super) routed: AtomicBool,
}
impl Drop for CachedConnection {
    fn drop(&mut self) {
        self.slot.close(b"mesh cache retired");
        if let Some(network) = self.network.upgrade() {
            network.remove(self.registration);
        }
    }
}

pub(super) struct AdjacentConnections {
    cache: Mutex<HashMap<String, Arc<CachedConnection>>>,
    clock: AtomicU64,
    dials: Semaphore,
    in_flight: asyncband::singleflight::Group<String, Result<Arc<CachedConnection>>>,
    #[cfg(test)]
    pub(super) dial_probe: Mutex<Option<Arc<DialProbe>>>,
}

impl Default for AdjacentConnections {
    fn default() -> Self {
        Self {
            cache: Mutex::default(),
            clock: AtomicU64::new(1),
            dials: Semaphore::new(SYNC_PARALLELISM),
            in_flight: asyncband::singleflight::Group::new(),
            #[cfg(test)]
            dial_probe: Mutex::default(),
        }
    }
}

impl AdjacentConnections {
    fn cached(&self, peer: &str) -> Option<Arc<CachedConnection>> {
        let mut cache = self.cache.lock().ok()?;
        if cache.get(peer).is_some_and(|entry| entry.slot.is_closed()) {
            cache.remove(peer);
        }
        let entry = cache.get(peer)?.clone();
        entry.used.store(
            self.clock.fetch_add(1, Ordering::Relaxed),
            Ordering::Relaxed,
        );
        Some(entry)
    }

    pub(super) fn remove_slot(&self, slot: &Arc<ConnectionSlot>) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.retain(|_, entry| !Arc::ptr_eq(&entry.slot, slot));
        }
    }

    pub(super) fn release_unused(&self, peer: &str) {
        if let Ok(mut cache) = self.cache.lock()
            && cache.get(peer).is_some_and(|entry| {
                Arc::strong_count(entry) == 1 && !entry.routed.load(Ordering::Relaxed)
            })
        {
            cache.remove(peer);
        }
    }

    pub(super) fn peers(&self) -> Result<Vec<String>> {
        let cache = self.cache.lock().map_err(|_| RemoteError::Unavailable)?;
        let mut peers: Vec<_> = cache.keys().cloned().collect();
        peers.sort();
        Ok(peers)
    }
}
pub(super) fn usable_contact(contact: &DeviceContact) -> bool {
    !contact.paused && matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
}
pub(super) async fn member_contact(
    network: &Arc<NetworkGeneration>,
    peer: &str,
) -> Result<DeviceContact> {
    let service = network.service.clone();
    let peer = peer.to_owned();
    blocking(move || {
        parse_peer(&peer)?;
        let contact = service.store.contact(&peer)?;
        if !usable_contact(&contact) || !service.store.is_member(&peer)? {
            return Err(RemoteError::Unauthorized);
        }
        Ok(contact)
    })
    .await
}
pub(super) async fn immediate_member(network: &NetworkGeneration, peer: &str) -> Result<()> {
    let service = network.service.clone();
    let generation = network.id;
    let peer = peer.to_owned();
    blocking(move || {
        let access = service.access()?;
        ServiceState::check_generation(&access, generation)?;
        if !service.store.active_member(&peer)? {
            return Err(RemoteError::Unauthorized);
        }
        Ok(())
    })
    .await
}

pub(super) async fn connection(
    network: &Arc<NetworkGeneration>,
    peer: &str,
) -> Result<Arc<CachedConnection>> {
    member_contact(network, peer).await?;
    if let Some(connection) = network.mesh.adjacent.cached(peer) {
        return Ok(connection);
    }
    tokio::select! {
        biased;
        _ = network.cancelled() => Err(RemoteError::Closed),
        result = network.mesh.adjacent.in_flight.work(peer.to_owned(), || dial(network, peer)) => result,
    }
}

async fn dial(network: &Arc<NetworkGeneration>, peer: &str) -> Result<Arc<CachedConnection>> {
    let adjacent = &network.mesh.adjacent;
    if let Some(connection) = adjacent.cached(peer) {
        return Ok(connection);
    }
    let _permit = adjacent
        .dials
        .acquire()
        .await
        .map_err(|_| RemoteError::Closed)?;
    let contact = member_contact(network, peer).await?;
    let endpoint = network.prepare_peer(peer, &contact.locator)?;
    let native = tokio::time::timeout(
        network.timeout.min(DIAL_TIMEOUT),
        endpoint.connect(contact.locator.address(peer)?, ALPN),
    )
    .await
    .map_err(|_| RemoteError::Timeout)?
    .map_err(|_| RemoteError::Unavailable)?;
    #[cfg(test)]
    {
        let probe = network.mesh.adjacent.dial_probe.lock().unwrap().clone();
        if let Some(probe) = probe {
            probe.arrivals.add_permits(1);
            probe.release.acquire().await.unwrap().forget();
        }
    }
    let (registration, slot) = network.register(native, false)?;
    let entry = Arc::new(CachedConnection {
        slot: slot.clone(),
        network: Arc::downgrade(network),
        registration,
        routed: AtomicBool::new(false),
        used: AtomicU64::new(network.mesh.adjacent.clock.fetch_add(1, Ordering::Relaxed)),
    });
    {
        let mut cache = network
            .mesh
            .adjacent
            .cache
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        cache.retain(|_, entry| !entry.slot.is_closed());
        if cache.len() >= MAX_CACHE {
            let oldest = cache
                .iter()
                .filter(|(_, entry)| Arc::strong_count(entry) == 1)
                .min_by_key(|(_, entry)| entry.used.load(Ordering::Relaxed))
                .map(|(peer, _)| peer.clone())
                .ok_or(RemoteError::Capacity)?;
            cache.remove(&oldest);
        }
        cache.insert(peer.into(), entry.clone());
    }
    let owner = network.clone();
    network.spawn_cooperative(async move {
        serve(owner, slot).await;
    });
    Ok(entry)
}

#[cfg(test)]
pub(super) struct DialProbe {
    pub(super) arrivals: Semaphore,
    pub(super) release: Semaphore,
}

#[cfg(test)]
impl Default for DialProbe {
    fn default() -> Self {
        Self {
            arrivals: Semaphore::new(0),
            release: Semaphore::new(0),
        }
    }
}
