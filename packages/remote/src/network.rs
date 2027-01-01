use crate::{RemoteError, Result};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum NetworkChangeReason {
    Available,
    Lost,
    LinkProperties,
    Capabilities,
    Foreground,
}

#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
pub struct PlatformNetworkSnapshot {
    pub sequence: u64,
    pub elapsed_realtime_ms: u64,
    pub reason: NetworkChangeReason,
    pub default_network_id: Option<String>,
    pub networks: Vec<PlatformNetwork>,
}

#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
pub struct PlatformNetwork {
    pub id: String,
    pub wifi: bool,
    pub cellular: bool,
    pub ethernet: bool,
    pub vpn: bool,
    pub internet: bool,
    pub validated: bool,
    pub interface_name: Option<String>,
    pub addresses: Vec<String>,
    pub dns_servers: Vec<String>,
}

impl PlatformNetworkSnapshot {
    pub fn validate(&self) -> Result<()> {
        if self.networks.len() > 32
            || self
                .default_network_id
                .as_ref()
                .is_some_and(|id| !valid_label(id))
        {
            return Err(RemoteError::Configuration);
        }
        let mut ids = std::collections::HashSet::new();
        for network in &self.networks {
            if !valid_label(&network.id)
                || !ids.insert(&network.id)
                || network
                    .interface_name
                    .as_ref()
                    .is_some_and(|name| !valid_label(name))
                || network.addresses.len() > 64
                || network.dns_servers.len() > 16
            {
                return Err(RemoteError::Configuration);
            }
            for address in &network.addresses {
                let (ip, prefix) = address.split_once('/').ok_or(RemoteError::Configuration)?;
                let ip: IpAddr = ip.parse().map_err(|_| RemoteError::Configuration)?;
                let prefix: u8 = prefix.parse().map_err(|_| RemoteError::Configuration)?;
                if prefix > if ip.is_ipv4() { 32 } else { 128 } {
                    return Err(RemoteError::Configuration);
                }
            }
            if network
                .dns_servers
                .iter()
                .any(|ip| ip.parse::<IpAddr>().is_err())
            {
                return Err(RemoteError::Configuration);
            }
        }
        Ok(())
    }
}

fn valid_label(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && !value.chars().any(char::is_control)
}

fn lan_networks(snapshot: &PlatformNetworkSnapshot) -> impl Iterator<Item = &PlatformNetwork> {
    snapshot
        .networks
        .iter()
        .filter(|network| (network.wifi || network.ethernet) && !network.vpn)
}

pub(crate) fn platform_lan_ips(
    snapshot: &PlatformNetworkSnapshot,
) -> std::collections::BTreeSet<IpAddr> {
    lan_networks(snapshot)
        .flat_map(|network| &network.addresses)
        .filter_map(|address| address.split_once('/')?.0.parse().ok())
        .collect()
}

pub(crate) fn mdns_ipv4_interfaces(
    snapshot: &PlatformNetworkSnapshot,
) -> Result<std::collections::BTreeSet<std::net::Ipv4Addr>> {
    let mut addresses = std::collections::BTreeSet::new();
    for network in lan_networks(snapshot) {
        for address in &network.addresses {
            let (ip, _) = address.split_once('/').ok_or(RemoteError::Configuration)?;
            let ip: IpAddr = ip.parse().map_err(|_| RemoteError::Configuration)?;
            if let IpAddr::V4(ip) = ip
                && usable_mdns_ipv4(ip)
            {
                addresses.insert(ip);
            }
        }
    }
    Ok(addresses)
}

pub(crate) fn usable_mdns_ipv4(ip: std::net::Ipv4Addr) -> bool {
    !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast() && !ip.is_broadcast()
}

pub(crate) fn host_mdns_interfaces() -> std::collections::BTreeSet<std::net::Ipv4Addr> {
    #[cfg(target_os = "android")]
    return std::collections::BTreeSet::new();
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
        .filter(|ip| usable_mdns_ipv4(*ip))
        .collect()
}

pub(crate) fn host_interface_ips() -> Option<std::collections::BTreeSet<IpAddr>> {
    #[cfg(target_os = "android")]
    return None;
    #[cfg(not(target_os = "android"))]
    Some(
        netdev::get_interfaces()
            .into_iter()
            .filter(|interface| interface.is_up() && !interface.is_point_to_point())
            .flat_map(|interface| {
                let v4 = interface
                    .ipv4
                    .into_iter()
                    .map(|network| IpAddr::V4(network.addr()));
                let v6 = interface
                    .ipv6
                    .into_iter()
                    .map(|network| IpAddr::V6(network.addr()));
                v4.chain(v6)
            })
            .collect(),
    )
}
