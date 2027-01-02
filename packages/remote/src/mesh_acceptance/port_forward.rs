use super::*;
use crate::PortForwardDirection::{Forward, Reverse};
use std::net::Ipv4Addr;
use tokio::net::{TcpListener, TcpStream};

fn rules(service: &RemoteAccessService) -> Vec<PortForward> {
    service.read_state().unwrap().port_forwards
}

async fn listener() -> TcpListener {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap()
}

fn port(listener: &TcpListener) -> u16 {
    listener.local_addr().unwrap().port()
}

async fn connect(port: u16) -> TcpStream {
    TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap()
}

async fn assert_released(port: u16) {
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_err()
    );
    TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
}

async fn pair() -> (Phone, Device) {
    let phone = Phone::new("controller").await;
    let mac = full_device("host", 1).await;
    pair_services(&phone.service, &mac.service).await;
    mac.service.set_port_forward_ingress(true).unwrap();
    (phone, mac)
}

async fn assert_stopped(client: &RemoteAccessService, host: &RemoteAccessService, port: u16) {
    eventually("port forward removed at both ends", || {
        rules(client).is_empty() && rules(host).is_empty()
    })
    .await;
    assert_released(port).await;
}

#[test]
fn forward_opens_a_local_page_preserving_private_path_without_sharing_it_with_the_peer() {
    run(async {
        let (phone, mac) = pair().await;
        let web = listener().await;
        let origin = port(&web);
        let page = format!("http://localhost:{origin}/html/abc?tab=ui#private-key");
        let rule = phone
            .service
            .start_port_forward(&mac.id, Forward, &page, "")
            .await
            .unwrap();
        // Both devices share this test machine's loopback, forcing the automatic fallback.
        assert_ne!(rule.listen_port, origin);
        let url = format!(
            "http://127.0.0.1:{}/html/abc?tab=ui#private-key",
            rule.listen_port
        );
        assert_eq!(rule.web_url.as_deref(), Some(url.as_str()));
        assert!(rule.initiated_here && rule.listening_here);
        assert_eq!(rules(&phone.service).len(), 1);
        assert!(
            !serde_json::to_string(&phone.service.read_state().unwrap())
                .unwrap()
                .contains("private-key")
        );
        let other = rules(&mac.service).pop().unwrap();
        assert_eq!(other.peer_id, phone.id);
        assert_eq!(
            (other.listen_port, other.target_port),
            (rule.listen_port, origin)
        );
        assert!(!other.initiated_here && !other.listening_here && other.web_url.is_none());
        let mut browser = connect(rule.listen_port).await;
        let request = b"GET /html/abc?tab=ui HTTP/1.1\r\nHost: localhost\r\n\r\n";
        browser.write_all(request).await.unwrap();
        browser.shutdown().await.unwrap();
        let (mut upstream, from) = web.accept().await.unwrap();
        assert!(from.ip().is_loopback());
        let mut received = vec![];
        upstream.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, request);
        let response = b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\nPreview!";
        upstream.write_all(response).await.unwrap();
        upstream.shutdown().await.unwrap();
        received.clear();
        browser.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, response);
        mac.service.stop_port_forward(&other.id).await.unwrap();
        assert_stopped(&phone.service, &mac.service, rule.listen_port).await;
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}

#[test]
fn reverse_serves_concurrent_server_first_binary_streams_and_listener_can_stop_them() {
    run(async {
        let (phone, mac) = pair().await;
        let service = listener().await;
        let rule = phone
            .service
            .start_port_forward(&mac.id, Reverse, &port(&service).to_string(), "")
            .await
            .unwrap();
        assert!(rule.initiated_here && !rule.listening_here && rule.web_url.is_none());
        let other = rules(&mac.service).pop().unwrap();
        assert!(other.listening_here && !other.initiated_here);
        let mut held = Vec::new();
        for n in 0..10 {
            let mut browser = connect(rule.listen_port).await;
            let (mut upstream, _) = service.accept().await.unwrap();
            upstream.write_all(&[0, n, 255, 42]).await.unwrap();
            let mut data = [0; 4];
            browser.read_exact(&mut data).await.unwrap();
            assert_eq!(data, [0, n, 255, 42]);
            held.push((browser, upstream));
        }
        for (i, (client, server)) in held.iter_mut().enumerate().rev() {
            client.write_all(&[i as u8]).await.unwrap();
            assert_eq!(server.read_u8().await.unwrap(), i as u8);
        }
        mac.service.stop_port_forward(&other.id).await.unwrap();
        assert_released(rule.listen_port).await;
        assert_stopped(&phone.service, &mac.service, rule.listen_port).await;
        for (mut client, mut server) in held {
            assert!(client.read_u8().await.is_err());
            assert!(server.read_u8().await.is_err());
        }
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}

#[test]
fn only_trusted_peers_with_explicit_receiver_opt_in_can_start_either_direction() {
    run(async {
        let phone = Phone::new("controller").await;
        let mac = full_device("host", 1).await;
        assert!(!mac.service.read_state().unwrap().port_forward_ingress);
        for direction in [Forward, Reverse] {
            assert!(matches!(
                phone
                    .service
                    .start_port_forward(&mac.id, direction, "8000", "")
                    .await,
                Err(RemoteError::Unauthorized)
            ));
        }
        pair_services(&phone.service, &mac.service).await;
        for direction in [Forward, Reverse] {
            assert!(matches!(
                phone
                    .service
                    .start_port_forward(&mac.id, direction, "8000", "")
                    .await,
                Err(RemoteError::PortForwardDisabled)
            ));
        }
        mac.service.set_port_forward_ingress(true).unwrap();
        let taken = listener().await;
        for direction in [Forward, Reverse] {
            assert!(matches!(
                phone
                    .service
                    .start_port_forward(&mac.id, direction, "8000", &port(&taken).to_string())
                    .await,
                Err(RemoteError::ListenPortUnavailable)
            ));
        }
        assert!(rules(&mac.service).is_empty() && rules(&phone.service).is_empty());
        mac.service.set_control_ingress(false).unwrap();
        assert!(matches!(
            phone
                .service
                .start_port_forward(&mac.id, Forward, "8000", "")
                .await,
            Err(RemoteError::IngressDisabled)
        ));
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}

#[test]
fn revocation_and_disabling_ingress_also_close_idle_and_live_streams() {
    run(async {
        let (phone, mac) = pair().await;
        let service = listener().await;
        for action in 0..4 {
            let rule = phone
                .service
                .start_port_forward(&mac.id, Forward, &port(&service).to_string(), "")
                .await
                .unwrap();
            let mut browser = connect(rule.listen_port).await;
            let (mut upstream, _) = service.accept().await.unwrap();
            match action {
                0 => mac.service.set_port_forward_ingress(false).unwrap(),
                1 => mac.service.set_control_ingress(false).unwrap(),
                2 => phone.service.set_device_enabled(&mac.id, false).unwrap(),
                _ => mac.service.revoke_control(&phone.id).unwrap(),
            }
            assert_stopped(&phone.service, &mac.service, rule.listen_port).await;
            assert!(browser.read_u8().await.is_err());
            assert!(upstream.read_u8().await.is_err());
            match action {
                0 => mac.service.set_port_forward_ingress(true).unwrap(),
                1 => mac.service.set_control_ingress(true).unwrap(),
                2 => phone.service.set_device_enabled(&mac.id, true).unwrap(),
                _ => (),
            }
            assert!(rules(&mac.service).is_empty());
        }
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}

#[test]
fn target_recovery_does_not_require_recreating_the_rule() {
    run(async {
        let (phone, mac) = pair().await;
        let target = port(&listener().await);
        let fixed = port(&listener().await);
        let rule = phone
            .service
            .start_port_forward(&mac.id, Forward, &target.to_string(), &fixed.to_string())
            .await
            .unwrap();
        assert_eq!(rule.listen_port, fixed);
        let mut failed = connect(fixed).await;
        assert!(failed.read_u8().await.is_err());
        eventually("refusal surfaced", || {
            [&phone.service, &mac.service]
                .iter()
                .all(|s| rules(s)[0].target_unreachable)
        })
        .await;
        let upstream = TcpListener::bind((Ipv4Addr::LOCALHOST, target))
            .await
            .unwrap();
        let mut browser = connect(fixed).await;
        let (mut stream, _) = upstream.accept().await.unwrap();
        stream.write_all(b"ok").await.unwrap();
        assert_eq!(browser.read_u8().await.unwrap(), b'o');
        assert!(!rules(&phone.service)[0].target_unreachable);
        phone.service.stop_port_forward(&rule.id).await.unwrap();
        assert_released(fixed).await;
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}

#[test]
fn forward_and_reverse_work_with_relay_only_on_both_ends() {
    run(async {
        use iroh_relay::server::{RelayConfig as ServerRelay, Server, ServerConfig};
        let mut relay_config = ServerConfig::default();
        relay_config.relay = Some(ServerRelay::new((Ipv4Addr::LOCALHOST, 0)));
        let relay = Server::spawn(relay_config).await.unwrap();
        let mut config = config();
        config.bind_addresses.clear();
        config.path_policy = PathPolicy::RelayOnly;
        config.relay.urls = vec![format!("http://{}/", relay.http_addr().unwrap())];
        let a = hello::relay_device("client", config.clone()).await;
        let b = hello::relay_device("host", config).await;
        pair_devices(&a, &b).await;
        b.service.set_port_forward_ingress(true).unwrap();
        let service = listener().await;
        for direction in [Forward, Reverse] {
            let rule = a
                .service
                .start_port_forward(&b.id, direction, &port(&service).to_string(), "")
                .await
                .unwrap();
            let mut client = connect(rule.listen_port).await;
            let (mut server, _) = service.accept().await.unwrap();
            let message = vec![0xb5; 512 * 1024];
            let mut received = vec![0; message.len()];
            let (written, read) =
                tokio::join!(client.write_all(&message), server.read_exact(&mut received));
            written.unwrap();
            read.unwrap();
            assert_eq!(message, received);
            // A request half-close must not truncate a multi-block response.
            client.shutdown().await.unwrap();
            assert_eq!(server.read(&mut [0; 1]).await.unwrap(), 0);
            let reply = "画板资源和流式消息\n".repeat(18000);
            let mut body = Vec::new();
            let (written, read) = tokio::join!(
                async {
                    server.write_all(reply.as_bytes()).await?;
                    server.shutdown().await
                },
                client.read_to_end(&mut body)
            );
            written.unwrap();
            read.unwrap();
            assert_eq!(body, reply.as_bytes());
            a.service.stop_port_forward(&rule.id).await.unwrap();
            assert_stopped(&a.service, &b.service, rule.listen_port).await;
        }
        a.service.close().await.unwrap();
        b.service.close().await.unwrap();
        relay.shutdown().await.unwrap();
    });
}

#[test]
fn reopening_a_different_document_keeps_browser_origin_and_updates_the_management_shortcut() {
    run(async {
        let (phone, mac) = pair().await;
        let web = listener().await;
        let document = |name| format!("http://localhost:{}/html/{name}", port(&web));
        let open = |url: String| {
            let (phone, host) = (phone.service.clone(), mac.id.clone());
            async move {
                phone
                    .start_port_forward(&host, Forward, &url, "")
                    .await
                    .unwrap()
            }
        };
        let first = open(document("one")).await;
        let other = listener().await;
        let unrelated = open(format!("http://localhost:{}/elsewhere", port(&other))).await;
        let second = open(document("two?view=small#key")).await;
        assert_eq!(first.id, second.id);
        assert_eq!(first.listen_port, second.listen_port);
        let mut shortcuts = rules(&phone.service);
        assert_eq!(shortcuts.len(), 2);
        assert_eq!(shortcuts[0].id, unrelated.id);
        assert_eq!(rules(&mac.service).len(), 2);
        let address = shortcuts.pop().unwrap().web_url.unwrap();
        assert_eq!(
            address,
            format!(
                "http://127.0.0.1:{}/html/two?view=small#key",
                first.listen_port
            )
        );
        assert_eq!(second.web_url, Some(address));
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}

#[test]
fn a_listener_cannot_point_back_into_a_forward_on_either_device() {
    run(async {
        let (phone, mac) = pair().await;
        let reserved = listener().await;
        let service_port = port(&reserved);
        let first = phone
            .service
            .start_port_forward(&mac.id, Forward, &service_port.to_string(), "")
            .await
            .unwrap();
        drop(reserved);
        let other = listener().await;
        // The receiver would be listening on a port it already uses as a target.
        assert!(matches!(
            phone
                .service
                .start_port_forward(
                    &mac.id,
                    Reverse,
                    &port(&other).to_string(),
                    &service_port.to_string()
                )
                .await,
            Err(RemoteError::PortForwardLoop)
        ));
        // The initiator would be forwarding to its own existing listener.
        assert!(matches!(
            phone
                .service
                .start_port_forward(&mac.id, Reverse, &first.listen_port.to_string(), "")
                .await,
            Err(RemoteError::PortForwardLoop)
        ));
        eventually("no leaked half-open rules", || {
            rules(&phone.service).len() == 1 && rules(&mac.service).len() == 1
        })
        .await;
        phone.service.stop_port_forward(&first.id).await.unwrap();
        assert_stopped(&phone.service, &mac.service, first.listen_port).await;
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}

#[test]
fn receiver_checks_membership_even_if_a_peer_bypasses_the_client() {
    run(async {
        let phone = Phone::new("not-paired").await;
        let mac = full_device("host", 1).await;
        mac.service.set_port_forward_ingress(true).unwrap();
        let remote = mac.service.network().unwrap().endpoint().unwrap().addr();
        let local = phone.service.network().unwrap().endpoint().unwrap();
        let wanted = port(&listener().await);
        let connection = local
            .connect(remote, crate::port_forward::ALPN)
            .await
            .unwrap();
        let (mut send, mut recv) = connection.open_bi().await.unwrap();
        crate::wire::write_frame(&mut send, serde_json::json!({
            "direction": "reverse", "target": {"port": 8080, "host": "localhost"}, "listenPort": wanted
        })).await.unwrap();
        assert_eq!(
            crate::wire::read_frame::<Result<u16>>(&mut recv, 1024)
                .await
                .unwrap(),
            Err(RemoteError::Unauthorized)
        );
        assert!(rules(&mac.service).is_empty());
        assert_released(wanted).await;
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}

#[test]
fn network_replacement_ends_the_mapping_without_replaying_it() {
    run(async {
        let (phone, mac) = pair().await;
        let service = listener().await;
        let rule = phone
            .service
            .start_port_forward(&mac.id, Reverse, &port(&service).to_string(), "")
            .await
            .unwrap();
        let mut browser = connect(rule.listen_port).await;
        let (mut upstream, _) = service.accept().await.unwrap();
        mac.service.retry_network().await.unwrap();
        assert_stopped(&phone.service, &mac.service, rule.listen_port).await;
        assert!(browser.read_u8().await.is_err());
        assert!(upstream.read_u8().await.is_err());
        assert!(mac.service.read_state().unwrap().port_forward_ingress);
        phone.service.close().await.unwrap();
        mac.service.close().await.unwrap();
    });
}
