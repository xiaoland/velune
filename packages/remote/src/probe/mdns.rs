use super::*;
use futures_util::StreamExt;
use iroh::address_lookup::{AddressLookup, EndpointData};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use std::{
    collections::{BTreeSet, VecDeque},
    net::Ipv4Addr,
};

const MAX_MDNS_EVENTS: usize = 512;
const MAX_MDNS_RESOLVES: usize = 8;
const MAX_MDNS_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum ProbeMdnsEvent {
    InterfacesApplied {
        sampled_at_micros: u64,
        generation: u64,
        ipv4_addresses: Vec<Ipv4Addr>,
    },
    Published {
        sampled_at_micros: u64,
        direct_count: u64,
        relay_count: u64,
    },
    Discovered {
        sampled_at_micros: u64,
        endpoint_id: String,
        direct_addresses: Vec<SocketAddr>,
    },
    Expired {
        sampled_at_micros: u64,
        endpoint_id: String,
        direct_addresses: Vec<SocketAddr>,
    },
    Dropped {
        count: u64,
    },
}
#[derive(Default)]
struct MdnsEvents {
    events: VecDeque<ProbeMdnsEvent>,
    dropped: u64,
}
impl MdnsEvents {
    fn record(&mut self, event: ProbeMdnsEvent) {
        if self.events.len() == MAX_MDNS_EVENTS {
            self.events.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.events.push_back(event);
    }
}
pub(super) struct EnabledMdns {
    service: MdnsAddressLookup,
    subscription: JoinHandle<()>,
    interfaces: BTreeSet<Ipv4Addr>,
    generation: u64,
}
struct ObservedMdns {
    service: MdnsAddressLookup,
    events: Arc<Mutex<MdnsEvents>>,
}
impl std::fmt::Debug for ObservedMdns {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ObservedMdns")
    }
}
impl AddressLookup for ObservedMdns {
    fn publish(&self, data: &EndpointData) {
        self.events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .record(ProbeMdnsEvent::Published {
                sampled_at_micros: crate::monotonic_microseconds(),
                direct_count: data.ip_addrs().count() as u64,
                relay_count: data.relay_urls().count() as u64,
            });
        self.service.publish(data);
    }

    fn resolve(
        &self,
        endpoint_id: EndpointId,
    ) -> Option<
        futures_util::stream::BoxStream<
            'static,
            std::result::Result<iroh::address_lookup::Item, iroh::address_lookup::Error>,
        >,
    > {
        self.service.resolve(endpoint_id)
    }
}

pub(super) struct MdnsDiagnostics {
    enabled: Mutex<Option<EnabledMdns>>,
    events: Arc<Mutex<MdnsEvents>>,
    resolves: Semaphore,
    platform_interfaces: Mutex<Option<BTreeSet<Ipv4Addr>>>,
}

impl Default for MdnsDiagnostics {
    fn default() -> Self {
        Self {
            enabled: Mutex::default(),
            events: Arc::default(),
            resolves: Semaphore::new(MAX_MDNS_RESOLVES),
            platform_interfaces: Mutex::default(),
        }
    }
}

impl MdnsDiagnostics {
    pub(super) fn stop(&self) -> Option<EnabledMdns> {
        let mdns = self
            .enabled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        if let Some(enabled) = &mdns {
            enabled.subscription.abort();
        }
        mdns
    }

    pub(super) async fn close(enabled: Option<EnabledMdns>) -> Result<()> {
        if let Some(enabled) = enabled {
            let result = enabled
                .service
                .close()
                .await
                .map_err(|_| RemoteError::Unavailable);
            let _ = enabled.subscription.await;
            result
        } else {
            Ok(())
        }
    }
}

impl TransportProbe {
    pub async fn report_network_change(&self, snapshot: PlatformNetworkSnapshot) -> Result<u64> {
        snapshot.validate()?;
        let interfaces = crate::network::mdns_ipv4_interfaces(&snapshot)?;
        let _guard = self.shutdown_gate.lock().await;
        if self.state.closed.load(Ordering::Acquire) {
            return Err(RemoteError::Closed);
        }
        *self
            .discovery
            .platform_interfaces
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(interfaces.clone());
        self.state.endpoint.network_change().await;
        if self
            .discovery
            .enabled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some()
        {
            self.apply_mdns_interfaces(interfaces).await?;
        }
        Ok(snapshot.sequence)
    }

    pub async fn enable_mdns(&self) -> Result<()> {
        let _guard = self.shutdown_gate.lock().await;
        if self.state.closed.load(Ordering::Acquire) {
            return Err(RemoteError::Closed);
        }
        let registry = self
            .state
            .endpoint
            .address_lookup()
            .map_err(|_| RemoteError::Unavailable)?;
        if !registry.is_empty()
            || self
                .discovery
                .enabled
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_some()
        {
            return Err(RemoteError::Configuration);
        }
        let interfaces = self.current_mdns_interfaces();
        let service = MdnsAddressLookup::builder()
            .ipv4_interfaces(interfaces.clone())
            .build(self.state.endpoint.id())
            .map_err(|_| RemoteError::Unavailable)?;
        let ring = self.discovery.events.clone();
        let subscriber = service.clone();
        let (ready, subscribed) = tokio::sync::oneshot::channel();
        let subscription = tokio::spawn(async move {
            let mut events = subscriber.subscribe().await;
            let _ = ready.send(());
            while let Some(event) = events.next().await {
                let sampled_at_micros = crate::monotonic_microseconds();
                let event = match event {
                    DiscoveryEvent::Discovered { endpoint_info, .. } => {
                        let addresses = endpoint_info
                            .ip_addrs()
                            .copied()
                            .take(33)
                            .collect::<Vec<_>>();
                        if addresses.len() > 32 {
                            let mut ring = ring.lock().unwrap_or_else(|poison| poison.into_inner());
                            ring.dropped = ring.dropped.saturating_add(1);
                            continue;
                        }
                        ProbeMdnsEvent::Discovered {
                            sampled_at_micros,
                            endpoint_id: endpoint_info.endpoint_id.to_string(),
                            direct_addresses: addresses,
                        }
                    }
                    DiscoveryEvent::Expired { endpoint_id } => ProbeMdnsEvent::Expired {
                        sampled_at_micros,
                        endpoint_id: endpoint_id.to_string(),
                        direct_addresses: Vec::new(),
                    },
                    _ => continue,
                };
                ring.lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .record(event);
            }
        });
        registry.add(ObservedMdns {
            service: service.clone(),
            events: self.discovery.events.clone(),
        });
        *self
            .discovery
            .enabled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(EnabledMdns {
            service,
            subscription,
            interfaces: interfaces.clone(),
            generation: 0,
        });
        self.record_interfaces(0, interfaces);
        subscribed.await.map_err(|_| RemoteError::Unavailable)?;
        Ok(())
    }

    pub async fn refresh_mdns_interfaces(&self) -> Result<u64> {
        let _guard = self.shutdown_gate.lock().await;
        if self.state.closed.load(Ordering::Acquire) {
            return Err(RemoteError::Closed);
        }
        self.apply_mdns_interfaces(self.current_mdns_interfaces())
            .await
    }

    fn current_mdns_interfaces(&self) -> BTreeSet<Ipv4Addr> {
        if let Some(interfaces) = self
            .discovery
            .platform_interfaces
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
        {
            return interfaces.clone();
        }
        #[cfg(target_os = "android")]
        return BTreeSet::new();
        #[cfg(not(target_os = "android"))]
        netdev::get_interfaces()
            .into_iter()
            .filter(|interface| {
                interface.is_up()
                    && interface.is_multicast()
                    && !interface.is_loopback()
                    && !interface.is_point_to_point()
            })
            .flat_map(|interface| interface.ipv4.into_iter().map(|network| network.addr()))
            .filter(|ip| crate::network::usable_mdns_ipv4(*ip))
            .collect()
    }

    async fn apply_mdns_interfaces(&self, interfaces: BTreeSet<Ipv4Addr>) -> Result<u64> {
        let (service, previous, previous_generation) = {
            let enabled = self
                .discovery
                .enabled
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let enabled = enabled.as_ref().ok_or(RemoteError::Configuration)?;
            (
                enabled.service.clone(),
                enabled.interfaces.clone(),
                enabled.generation,
            )
        };
        let generation = service
            .set_ipv4_interfaces(interfaces.clone())
            .await
            .map_err(|_| RemoteError::Unavailable)?;
        if interfaces != previous || generation != previous_generation {
            let mut enabled = self
                .discovery
                .enabled
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let enabled = enabled.as_mut().ok_or(RemoteError::Closed)?;
            enabled.interfaces = interfaces.clone();
            enabled.generation = generation;
            self.record_interfaces(generation, interfaces);
        }
        Ok(generation)
    }

    fn record_interfaces(&self, generation: u64, interfaces: BTreeSet<Ipv4Addr>) {
        self.discovery
            .events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .record(ProbeMdnsEvent::InterfacesApplied {
                sampled_at_micros: crate::monotonic_microseconds(),
                generation,
                ipv4_addresses: interfaces.into_iter().collect(),
            });
    }

    pub fn mdns_events(&self) -> Vec<ProbeMdnsEvent> {
        let mut ring = self
            .discovery
            .events
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut events = Vec::with_capacity(ring.events.len() + usize::from(ring.dropped > 0));
        if ring.dropped > 0 {
            events.push(ProbeMdnsEvent::Dropped {
                count: std::mem::take(&mut ring.dropped),
            });
        }
        events.extend(ring.events.drain(..));
        events
    }

    pub async fn mdns_resolve(
        &self,
        endpoint_id: String,
        timeout: Duration,
    ) -> Result<ProbeTarget> {
        if timeout.is_zero() || timeout > MAX_MDNS_TIMEOUT {
            return Err(RemoteError::Configuration);
        }
        let endpoint_id = endpoint_id
            .parse::<EndpointId>()
            .map_err(|_| RemoteError::Configuration)?;
        if self.state.closed.load(Ordering::Acquire) {
            return Err(RemoteError::Closed);
        }
        let _permit = self
            .discovery
            .resolves
            .try_acquire()
            .map_err(|_| RemoteError::Capacity)?;
        let mut stream = self
            .discovery
            .enabled
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .ok_or(RemoteError::Configuration)?
            .service
            .resolve(endpoint_id)
            .ok_or(RemoteError::Unavailable)?;
        let item = tokio::time::timeout(timeout, stream.next())
            .await
            .map_err(|_| RemoteError::Timeout)?
            .ok_or(RemoteError::Unavailable)?
            .map_err(|_| RemoteError::Unavailable)?;
        if self.state.closed.load(Ordering::Acquire) {
            return Err(RemoteError::Closed);
        }
        if item.endpoint_id() != endpoint_id {
            return Err(RemoteError::Protocol);
        }
        let info = item.endpoint_info();
        let target = ProbeTarget {
            endpoint_id: endpoint_id.to_string(),
            relay_urls: info
                .relay_urls()
                .take(17)
                .map(ToString::to_string)
                .collect(),
            direct_addresses: info.ip_addrs().take(33).copied().collect(),
        };
        target.address()?;
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiscoveryConfig, NetworkChangeReason, RelayConfig};

    #[test]
    fn discovery_can_be_enabled_once_and_retires_with_the_probe() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let probe = TransportProbe::bind(EndpointConfig {
                    relay: RelayConfig {
                        built_in: false,
                        urls: Vec::new(),
                    },
                    discovery: DiscoveryConfig::None,
                    local_discovery: false,
                    bind_addresses: vec!["127.0.0.1:0".parse().unwrap()],
                    ..EndpointConfig::default()
                })
                .await
                .unwrap();
                let sequence = probe
                    .report_network_change(PlatformNetworkSnapshot {
                        sequence: 1,
                        elapsed_realtime_ms: 1,
                        reason: NetworkChangeReason::Lost,
                        default_network_id: None,
                        networks: Vec::new(),
                    })
                    .await
                    .unwrap();
                assert_eq!(sequence, 1);
                probe.enable_mdns().await.unwrap();
                assert!(matches!(
                    probe.enable_mdns().await,
                    Err(RemoteError::Configuration)
                ));
                assert!(probe.mdns_events().iter().any(|event| matches!(
                    event,
                    ProbeMdnsEvent::InterfacesApplied {
                        generation: 0,
                        ipv4_addresses,
                        ..
                    } if ipv4_addresses.is_empty()
                )));
                assert_eq!(probe.refresh_mdns_interfaces().await.unwrap(), 0);
                probe.close().await.unwrap();
                probe.close().await.unwrap();
                assert!(matches!(
                    probe.refresh_mdns_interfaces().await,
                    Err(RemoteError::Closed)
                ));
            });
    }
}
