use iroh_relay::server::{RelayConfig as ServerRelay, Server, ServerConfig};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use std::time::Duration;
use velune_application_api::{Command, DeliveryClass};
use velune_remote::{
    DeviceIdentity, DeviceStore, DiscoveryConfig, EndpointConfig, PathPolicy, RelayConfig,
    RemoteAccessService, SessionShareClient, SharedActions, SharedControlHandler, SharedError,
    SharedFuture, SharedReply, SharedRequest, SharedSession, SharedSessionHandler,
};

#[derive(Default)]
struct SyntheticHost {
    sends: AtomicU32,
    stops: AtomicU32,
}
impl SharedSessionHandler for SyntheticHost {
    fn read(&self, session: SharedSession) -> SharedFuture<'_> {
        Box::pin(
            async move { Ok(json!({"session":session.conversation_id, "turn":"fixture-turn"})) },
        )
    }
    fn send(&self, session: SharedSession, text: String) -> SharedFuture<'_> {
        Box::pin(async move {
            assert_eq!(session.conversation_id, "chosen");
            assert_eq!(text, "synthetic");
            self.sends.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"message_id":"fixture-message"}))
        })
    }
    fn stop(&self, session: SharedSession, turn: String) -> SharedFuture<'_> {
        Box::pin(async move {
            assert_eq!(session.conversation_id, "chosen");
            if turn != "fixture-turn" {
                return Err(SharedError::Conflict);
            }
            self.stops.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"stopped":true}))
        })
    }
}

#[derive(Default)]
struct SyntheticDeviceControl(AtomicU32);

impl SharedControlHandler for SyntheticDeviceControl {
    fn execute(&self, command: Command, _: velune_remote::SendTarget) -> SharedFuture<'_> {
        Box::pin(async move {
            if command.delivery_class() == DeliveryClass::Effect {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            Ok(json!({"kind":command.kind(),"created":"new-fixture-session"}))
        })
    }
}

#[tokio::test]
async fn scoped_session_over_relay_retains_effect_receipts_after_gateway_restart() {
    let mut config = ServerConfig::default();
    config.relay = Some(ServerRelay::new(
        "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap(),
    ));
    let server = Server::spawn(config).await.unwrap();
    let relay_url = format!("http://{}/", server.http_addr().unwrap());
    let net = EndpointConfig {
        relay: RelayConfig {
            built_in: false,
            urls: vec![relay_url.clone()],
        },
        discovery: DiscoveryConfig::None,
        path_policy: PathPolicy::RelayOnly,
        local_discovery: false,
        request_timeout: Duration::from_secs(12),
        ..EndpointConfig::default()
    };
    let storage = tempfile::tempdir().unwrap();
    let host_id = DeviceIdentity::generate("synthetic host".into()).unwrap();
    let store = DeviceStore::open(&storage.path().join("host.json")).unwrap();
    let host = RemoteAccessService::bind(host_id, net.clone(), Arc::new(store), None)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            if host
                .read_state()
                .unwrap()
                .network
                .facilities
                .iter()
                .any(|facility| {
                    facility.kind == velune_remote::FacilityKind::HomeRelay
                        && facility.reachability == velune_remote::FacilityReachability::Reachable
                })
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let peer = host.descriptor().unwrap().endpoint_id;
    let gateway_path = storage.path().join("gateway.json");
    let gateway = SessionShareClient::open(&gateway_path, net.clone())
        .await
        .unwrap();
    let synthetic = Arc::new(SyntheticHost::default());
    let grant = host
        .grant_sessions(
            &gateway.gateway_id(),
            vec![(
                SharedSession {
                    runtime_id: "fixture".into(),
                    conversation_id: "chosen".into(),
                },
                SharedActions {
                    read: true,
                    send: true,
                    stop: true,
                },
            )],
            synthetic.clone(),
        )
        .unwrap();
    let inspect = gateway
        .call(&peer, &relay_url, SharedRequest::Inspect)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(inspect,SharedReply::Grant(value) if value.id==grant && value.sessions.len()==1)
    );
    let forbidden = gateway
        .call(
            &peer,
            &relay_url,
            SharedRequest::Read {
                grant: grant.clone(),
                session: "other".into(),
            },
        )
        .await
        .unwrap();
    assert!(matches!(forbidden, Err(SharedError::Unauthorized)));
    let allowed = gateway
        .call(
            &peer,
            &relay_url,
            SharedRequest::Read {
                grant: grant.clone(),
                session: "chosen".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(allowed,SharedReply::Details(value) if value["turn"]=="fixture-turn"));
    let send = SharedRequest::Send {
        grant: grant.clone(),
        session: "chosen".into(),
        operation: "write-1".into(),
        text: "synthetic".into(),
    };
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, send.clone())
            .await
            .unwrap()
            .unwrap(),
        SharedReply::Pending
    ));
    drop(gateway);
    let gateway = SessionShareClient::open(&gateway_path, net).await.unwrap();
    let query = SharedRequest::Receipt {
        grant: grant.clone(),
        session: "chosen".into(),
        operation: "write-1".into(),
    };
    let write = gateway
        .call(&peer, &relay_url, query.clone())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(write,SharedReply::Completed(Ok(value)) if value["message_id"]=="fixture-message")
    );
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, send)
            .await
            .unwrap()
            .unwrap(),
        SharedReply::Completed(Ok(_))
    ));
    assert_eq!(synthetic.sends.load(Ordering::SeqCst), 1);
    let stop = SharedRequest::Stop {
        grant,
        session: "chosen".into(),
        operation: "stop-1".into(),
        turn: "fixture-turn".into(),
    };
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, stop)
            .await
            .unwrap()
            .unwrap(),
        SharedReply::Pending
    ));
    tokio::time::timeout(Duration::from_secs(2), async {
        while synthetic.stops.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, SharedRequest::InspectControl)
            .await
            .unwrap(),
        Err(SharedError::Unauthorized)
    ));
    let controller = Arc::new(SyntheticDeviceControl::default());
    let control_grant = host
        .grant_session_control(&gateway.gateway_id(), controller.clone())
        .unwrap();
    assert!(matches!(
        gateway.call(&peer, &relay_url, SharedRequest::InspectControl).await.unwrap().unwrap(),
        SharedReply::ControlGrant(id) if id == control_grant
    ));
    let create = |id: &str| SharedRequest::Control {
        use_composer_target: false,
        grant: id.into(),
        operation: Some("create-operation".into()),
        command: Box::new(Command::CreateConversation {
            runtime_id: "fixture".into(),
            cwd: Some("/fixture".into()),
            temporary: false,
            project: None,
            selection: None,
        }),
    };
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, create("unapproved"))
            .await
            .unwrap(),
        Err(SharedError::Unauthorized)
    ));
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, create(&control_grant))
            .await
            .unwrap()
            .unwrap(),
        SharedReply::Pending
    ));
    let control_query = SharedRequest::ControlReceipt {
        grant: control_grant.clone(),
        operation: "create-operation".into(),
    };
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let SharedReply::Completed(Ok(result)) = gateway
                .call(&peer, &relay_url, control_query.clone())
                .await
                .unwrap()
                .unwrap()
            {
                assert_eq!(result["created"], "new-fixture-session");
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, create(&control_grant))
            .await
            .unwrap()
            .unwrap(),
        SharedReply::Completed(Ok(_))
    ));
    assert!(matches!(
        gateway
            .call(
                &peer,
                &relay_url,
                SharedRequest::Control {
                    use_composer_target: false,
                    grant: control_grant,
                    operation: Some("unrelated-settings".into()),
                    command: Box::new(Command::SetStatusLine { items: vec![] }),
                }
            )
            .await
            .unwrap(),
        Err(SharedError::Unauthorized)
    ));
    assert_eq!(controller.0.load(Ordering::SeqCst), 1);
    host.revoke_session_control(&gateway.gateway_id()).unwrap();
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, control_query)
            .await
            .unwrap(),
        Err(SharedError::Unauthorized)
    ));
    assert!(matches!(
        gateway
            .call(&peer, &relay_url, query.clone())
            .await
            .unwrap()
            .unwrap(),
        SharedReply::Completed(Ok(_))
    ));
    host.revoke_session_grant(&gateway.gateway_id()).unwrap();
    assert!(gateway.call(&peer, &relay_url, query).await.is_err());
    host.close().await.unwrap();
    server.shutdown().await.unwrap();
}
