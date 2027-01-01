use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Transport {
    Direct,
    IrohRelay,
    DeviceRelay,
}

pub(crate) struct HelloProbe {
    direct_delay: Duration,
    received: Vec<bool>,
}

impl HelloProbe {
    pub(crate) fn record(&mut self, routed: bool) -> Duration {
        self.received.push(routed);
        if routed {
            Duration::ZERO
        } else {
            self.direct_delay
        }
    }
}

#[test]
fn hello_round_trips_direct_and_device_relay() {
    run(async {
        let chain = Chain::new(&["hello-client", "hello-relay", "hello-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let [source, relay, host] = chain.devices.as_slice() else {
            unreachable!()
        };

        exercise_dials(source, relay, Transport::Direct, None).await;
        exercise_dials(source, host, Transport::DeviceRelay, Some(relay)).await;
        chain.close().await;
    });
}

#[test]
fn oversized_composer_attachment_returns_its_delivery_issue() {
    run(async {
        use velune_application_api::{
            composer_attachment_byte_limit, composer_attachment_size_issue,
        };

        let chain = Chain::new(&["attachment-client", "attachment-relay", "attachment-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let [source, relay, host] = chain.devices.as_slice() else {
            unreachable!()
        };
        let size = composer_attachment_byte_limit() + 1;
        let reason = composer_attachment_size_issue(size).unwrap();
        for target in [relay, host] {
            let client = source
                .service
                .connect_client(&target.id, ClientSession::new().unwrap())
                .await
                .unwrap();
            let result = client
                .call(
                    view(),
                    execution(),
                    Command::DeclareOversizedComposerAttachment {
                        name: "oversized.txt".into(),
                        bytes: size,
                    },
                )
                .await
                .unwrap();
            let Response::UploadComposerAttachment(file) = result.response else {
                panic!("expected an attachment reference")
            };
            assert_eq!(file.delivery_issue.as_deref(), Some(reason.as_str()));
            target.handler.assert_operator(
                &source.id,
                &[CommandKind::DeclareOversizedComposerAttachment],
            );
        }
        chain.close().await;
    });
}

#[test]
fn hello_round_trips_when_direct_and_mesh_dials_overlap() {
    run(async {
        let source = full_device("hello-race-client", 100).await;
        let target = full_device("hello-race-host", 200).await;
        pair_devices(&source, &target).await;
        let network = target.service.network().unwrap();
        *network.hello_probe.lock().unwrap() = Some(HelloProbe {
            direct_delay: Duration::from_secs(2),
            received: Vec::new(),
        });
        let controller = source.service.controller(&target.id).unwrap();
        controller.connect().await.unwrap();
        assert!(controller.client().unwrap().is_routed());
        assert_eq!(take_hellos(&network), [false, true]);
        let result = controller
            .request(view(), execution(), read())
            .await
            .unwrap();
        assert_eq!(result.revision, Revision(200));
        source.service.close().await.unwrap();
        target.service.close().await.unwrap();
    });
}

#[test]
fn hello_round_trips_over_local_iroh_relay() {
    run(async {
        use iroh_relay::server::{RelayConfig as ServerRelay, Server, ServerConfig};

        let mut relay_config = ServerConfig::default();
        relay_config.relay = Some(ServerRelay::new((std::net::Ipv4Addr::LOCALHOST, 0)));
        let relay = Server::spawn(relay_config).await.unwrap();
        let mut config = config();
        config.bind_addresses.clear();
        config.path_policy = PathPolicy::RelayOnly;
        config.relay.urls = vec![format!("http://{}/", relay.http_addr().unwrap())];

        let source = relay_device("iroh-relay-client", config.clone()).await;
        let target = relay_device("iroh-relay-host", config).await;
        pair_devices(&source, &target).await;
        exercise_dials(&source, &target, Transport::IrohRelay, None).await;
        // A successful round trip alone would not catch both sides silently
        // using the legacy encoding. Observe bytes on the selected relay path.
        let client = source
            .service
            .connect_direct_client(&target.id, ClientSession::new().unwrap())
            .await
            .unwrap();
        let received = || {
            client
                .connection_status()
                .paths
                .iter()
                .filter(|path| path.kind == PathKind::Relay && path.selected)
                .map(|path| path.received_bytes)
                .sum::<u64>()
        };
        let before = received();
        let name = "synthetic-text".repeat(4096);
        let reply = client
            .call(
                view(),
                execution(),
                Command::DeclareOversizedComposerAttachment {
                    name: name.clone(),
                    bytes: velune_application_api::composer_attachment_byte_limit() + 1,
                },
            )
            .await
            .unwrap();
        let Response::UploadComposerAttachment(file) = reply.response else {
            panic!("expected an attachment reference")
        };
        assert_eq!(file.name, name);
        let transferred = received().checked_sub(before).unwrap();
        assert!(
            transferred > 0 && transferred < (name.len() / 2) as u64,
            "received {transferred}"
        );
        client.close();
        source.service.close().await.unwrap();
        target.service.close().await.unwrap();
        relay.shutdown().await.unwrap();
    });
}

pub(super) async fn relay_device(name: &str, config: EndpointConfig) -> Device {
    let identity = DeviceIdentity::generate(name.into()).unwrap();
    let id = identity.id();
    let store = Arc::new(DeviceStore::memory());
    let handler = Arc::new(RecordingHandler::new(100));
    let service = Arc::new(
        RemoteAccessService::bind(identity, config, store.clone(), Some(handler.clone()))
            .await
            .unwrap(),
    );
    service
        .network()
        .unwrap()
        .endpoint()
        .unwrap()
        .online()
        .await;
    Device {
        id,
        service,
        store,
        handler,
    }
}

async fn exercise_dials(
    source: &Device,
    target: &Device,
    transport: Transport,
    relay: Option<&Device>,
) {
    let network = target.service.network().unwrap();
    let controller = source.service.controller(&target.id).unwrap();
    *network.hello_probe.lock().unwrap() = Some(HelloProbe {
        direct_delay: Duration::ZERO,
        received: Vec::new(),
    });
    let (first, second) = tokio::join!(controller.connect(), controller.connect());
    first.unwrap();
    second.unwrap();
    let current = controller.client().unwrap();
    let via = relay
        .iter()
        .map(|device| device.id.clone())
        .collect::<Vec<_>>();
    assert_eq!(current.via_device_ids(), via);
    if transport == Transport::IrohRelay {
        assert!(
            current
                .connection_status()
                .paths
                .iter()
                .any(|path| { path.kind == PathKind::Relay && path.selected })
        );
    }
    assert_eq!(take_hellos(&network), [transport == Transport::DeviceRelay]);

    let epoch = controller.connection_info().unwrap().epoch;
    controller.connect().await.unwrap();
    assert_eq!(controller.connection_info().unwrap().epoch, epoch);
    let result = controller
        .request(view(), execution(), read())
        .await
        .unwrap();
    assert_eq!(result.revision, Revision(target.handler.revision));
    assert!(take_hellos(&network).is_empty());
}

fn take_hellos(network: &crate::endpoint::NetworkGeneration) -> Vec<bool> {
    std::mem::take(
        &mut network
            .hello_probe
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .received,
    )
}

#[test]
fn hello_rejects_a_different_application_wire_without_retrying() {
    run(async {
        let chain = Chain::new(&["wire-left", "wire-relay", "wire-right"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        chain.discover(2, 0).await;
        let [left, relay, right] = chain.devices.as_slice() else {
            unreachable!()
        };
        let current = left.service.network().unwrap().application_wire();
        let older = current - 1;
        relay
            .service
            .network()
            .unwrap()
            .application_wire
            .store(older, Ordering::Release);
        for (source, target, routed, local, peer) in [
            (left, relay, false, current, older),
            (relay, left, false, older, current),
            (left, right, true, current, older),
            (right, left, true, older, current),
        ] {
            if routed {
                right
                    .service
                    .network()
                    .unwrap()
                    .application_wire
                    .store(older, Ordering::Release);
            }
            let target_network = target.service.network().unwrap();
            let before = target_network
                .rejected_application_frames
                .load(Ordering::Relaxed);
            let session = ClientSession::new().unwrap();
            let result = if routed {
                crate::mesh::connect(source.service.network().unwrap(), &target.id, session).await
            } else {
                source
                    .service
                    .connect_direct_client(&target.id, session)
                    .await
            };
            let error = result
                .err()
                .expect("different application wires unexpectedly connected");
            assert_eq!(error, RemoteError::ApplicationWireMismatch { local, peer });
            assert!(
                error
                    .to_string()
                    .contains(&format!("对端 wire {peer}，本机 wire {local}"))
            );
            assert_eq!(
                target_network
                    .rejected_application_frames
                    .load(Ordering::Relaxed)
                    - before,
                1
            );
            target.handler.assert_idle();
        }
        chain.close().await;
    });
}
