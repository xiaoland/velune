use super::NetworkGeneration;
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::Write,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// A local debug build samples only when the operator has created this file beside the state.
pub(super) fn start(network: &Arc<NetworkGeneration>) {
    let Some(path) = network.service.store.traffic_probe_path() else {
        return;
    };
    let Ok(mut file) = OpenOptions::new().append(true).open(path) else {
        return;
    };
    let owner = network.clone();
    network.track(tokio::spawn(async move {
        loop {
            let Ok(endpoint) = owner.endpoint() else {
                return;
            };
            let metrics = endpoint.metrics();
            let socket = &metrics.socket;
            let report = &metrics.net_report;
            let row = json!({
                "epochMs": SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64,
                "generation": owner.id,
                "socket": {
                    "send_ipv4": socket.send_ipv4.get(),
                    "send_ipv6": socket.send_ipv6.get(),
                    "recv_data_ipv4": socket.recv_data_ipv4.get(),
                    "recv_data_ipv6": socket.recv_data_ipv6.get(),
                    "recv_datagrams": socket.recv_datagrams.get(),
                    "send_relay": socket.send_relay.get(),
                    "recv_data_relay": socket.recv_data_relay.get(),
                    "relay_conns_success": socket.relay_conns_success.get(),
                    "relay_conns_failed": socket.relay_conns_failed.get(),
                    "relay_conns_closed": socket.relay_conns_closed.get(),
                    "relay_home_change": socket.relay_home_change.get(),
                    "holepunch_attempts": socket.holepunch_attempts.get(),
                    "num_conns_opened": socket.num_conns_opened.get(),
                    "num_conns_closed": socket.num_conns_closed.get(),
                    "paths_direct": socket.paths_direct.get(),
                    "paths_relay": socket.paths_relay.get(),
                    "transport_ip_paths_added": socket.transport_ip_paths_added.get(),
                    "transport_ip_paths_removed": socket.transport_ip_paths_removed.get(),
                    "transport_relay_paths_added": socket.transport_relay_paths_added.get(),
                    "transport_relay_paths_removed": socket.transport_relay_paths_removed.get(),
                    "actor_tick_re_stun": socket.actor_tick_re_stun.get(),
                    "actor_link_change": socket.actor_link_change.get(),
                },
                "netReport": {
                    "reports": report.reports.get(),
                    "reports_full": report.reports_full.get(),
                    "portmap_attempts": report.portmap_attempts.get(),
                    "portmap_external_address_updated": report.portmap_external_address_updated.get(),
                },
                "connections": connections(&owner),
            });
            if serde_json::to_writer(&mut file, &row).is_err() || file.write_all(b"\n").is_err() {
                return;
            }
            tokio::select! {
                _ = owner.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
        }
    }));
}

fn connections(network: &NetworkGeneration) -> Vec<Value> {
    network
        .connections
        .traffic_slots()
        .into_iter()
        .filter_map(|(id, incoming, mesh, slot)| {
            let connection = slot.native()?;
            let stats = connection.stats();
            let paths = connection.paths();
            let paths: Vec<_> = paths.iter().map(|path| {
                let target = match path.remote_addr() {
                    iroh::TransportAddr::Ip(addr) => match addr.ip() {
                        std::net::IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() => "private_ipv4",
                        std::net::IpAddr::V4(_) => "other_ipv4",
                        std::net::IpAddr::V6(ip) if ip.is_unique_local() || ip.is_unicast_link_local() => "local_ipv6",
                        std::net::IpAddr::V6(_) => "other_ipv6",
                    },
                    iroh::TransportAddr::Relay(_) => "relay",
                    _ => "other",
                };
                let stats = path.stats();
                json!({
                    "id": path.id().to_string(), "target": target, "selected": path.is_selected(),
                    "rxBytes": stats.udp_rx.bytes, "txBytes": stats.udp_tx.bytes,
                    "rxDatagrams": stats.udp_rx.datagrams, "txDatagrams": stats.udp_tx.datagrams,
                    "txStream": stats.frame_tx.stream, "txPing": stats.frame_tx.ping,
                    "txPathChallenge": stats.frame_tx.path_challenge, "txPathResponse": stats.frame_tx.path_response,
                    "txAcks": stats.frame_tx.acks + stats.frame_tx.path_acks,
                    "txReachOut": stats.frame_tx.reach_out, "txAddress": stats.frame_tx.add_address,
                    "txMtuProbes": stats.sent_plpmtud_probes, "lostPackets": stats.lost_packets,
                })
            }).collect();
            Some(json!({
                "id": id, "incoming": incoming, "mesh": mesh,
                "rxBytes": stats.udp_rx.bytes, "txBytes": stats.udp_tx.bytes,
                "rxDatagrams": stats.udp_rx.datagrams, "txDatagrams": stats.udp_tx.datagrams,
                "paths": paths,
            }))
        })
        .collect()
}
