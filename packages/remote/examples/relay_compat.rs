use std::{io::Read, sync::Arc, time::Duration};
use velune_application_api::{
    ApplicationReply, ClientViewId, Command, ComposedTurn, ExecutionContext, Response, Revision,
    SnapshotResult,
};
use velune_remote::{
    DeviceIdentity, DeviceStore, DiscoveryConfig, EndpointConfig, FacilityKind,
    FacilityReachability, Handler, HandlerFuture, PairingPhase, PathKind, PathPolicy, RelayConfig,
    RelayCredential, RemoteAccessService, RequestContext,
};

const MARKER: &str = "velune synthetic relay smoke";

#[derive(Default)]
struct Host(std::sync::atomic::AtomicBool);

impl Handler for Host {
    fn execute(&self, _: RequestContext, command: Command) -> HandlerFuture<'_> {
        Box::pin(async move {
            use std::sync::atomic::Ordering::SeqCst;
            let mut result = SnapshotResult {
                composer_target_basis: None,
                submission_receipt: None,
                continuation: None,
                snapshot: None,
                submitted_message_id: None,
            };
            let response = match command {
                Command::SendCurrentTurn { turn, .. } => {
                    assert_eq!(turn.text, MARKER);
                    assert!(!self.0.swap(true, SeqCst));
                    result.submitted_message_id = Some(MARKER.into());
                    Response::SendTurn(result)
                }
                Command::ReadConversation { .. } => {
                    assert!(self.0.load(SeqCst));
                    Response::ReadConversation(result)
                }
                _ => panic!("unexpected test operation"),
            };
            Ok(ApplicationReply {
                revision: Revision(1),
                response,
                host_clock_unix_ms: None,
            })
        })
    }
}

async fn bind(
    name: &str,
    config: EndpointConfig,
    host: Option<Arc<Host>>,
    directory: &std::path::Path,
) -> Arc<RemoteAccessService> {
    Arc::new(
        RemoteAccessService::bind(
            DeviceIdentity::generate(name.into()).expect("test identity"),
            config,
            Arc::new(DeviceStore::open(&directory.join(name)).expect("private synthetic store")),
            host.map(|host| host as Arc<dyn Handler>),
        )
        .await
        .expect("start synthetic device"),
    )
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    velune_remote::ensure_debug_subscriber();
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let built_in = arguments.iter().any(|argument| argument == "--built-in");
    let url = arguments
        .iter()
        .find(|argument| !argument.starts_with("--"))
        .cloned();
    assert!(
        built_in || url.is_some(),
        "pass a relay URL, --built-in, or both"
    );
    let mut token = String::new();
    std::io::stdin()
        .read_to_string(&mut token)
        .expect("read relay token");
    let config = EndpointConfig {
        relay: RelayConfig {
            built_in,
            urls: url.clone().into_iter().collect(),
        },
        relay_credentials: (!token.trim().is_empty())
            .then(|| RelayCredential {
                url: url
                    .clone()
                    .expect("a relay token requires an explicit relay URL"),
                bearer_token: token.trim().into(),
            })
            .into_iter()
            .collect(),
        local_discovery: false,
        path_policy: PathPolicy::RelayOnly,
        discovery: DiscoveryConfig::None,
        request_timeout: Duration::from_secs(8),
        ..EndpointConfig::default()
    };
    let directory = tempfile::tempdir().expect("private synthetic state");
    let host = bind(
        "Synthetic relay host",
        config.clone(),
        Some(Arc::new(Host::default())),
        directory.path(),
    )
    .await;
    let operator = bind("Synthetic relay operator", config, None, directory.path()).await;
    let require_denial = arguments.iter().any(|argument| argument == "--denied");
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let checks = [&host, &operator].map(|device| {
                let state = device.read_state().expect("read facility status");
                state
                    .network
                    .facilities
                    .into_iter()
                    .find(|item| item.kind == FacilityKind::HomeRelay)
                    .map(|item| item.reachability)
            });
            if checks.contains(&Some(FacilityReachability::AuthenticationDenied)) {
                assert!(require_denial, "valid relay token rejected");
                break;
            }
            if checks == [Some(FacilityReachability::Reachable); 2] {
                assert!(!require_denial, "invalid relay token admitted");
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("relay admission remained unresolved");
    if require_denial {
        println!("Relay denied the credential");
        return;
    }
    let host_id = host.descriptor().unwrap().endpoint_id;
    let operator_id = operator.descriptor().unwrap().endpoint_id;
    let offer = host.create_invitation(Duration::from_secs(60)).unwrap();
    let pending = tokio::time::timeout(Duration::from_secs(12), operator.begin_pairing(&offer))
        .await
        .expect("relay pairing timed out")
        .expect("relay pairing failed");
    host.approve_pairing(&pending.attempt_id, &operator_id)
        .unwrap();
    assert!(matches!(
        operator.pairing_status(&host_id).await.unwrap().phase,
        PairingPhase::Granted,
    ));
    let controller = operator.controller(&host_id).unwrap();
    controller
        .connect()
        .await
        .expect("connect paired devices through relay");
    let view = ClientViewId("relay compatibility smoke".into());
    let sent = controller
        .request(
            view.clone(),
            ExecutionContext::default(),
            Command::SendCurrentTurn {
                source_runtime_id: "synthetic".into(),
                conversation_id: "synthetic".into(),
                turn: ComposedTurn {
                    ignore_daily_limit: false,
                    text: MARKER.into(),
                    effort: None,
                    permission_mode: None,
                    attachments: Vec::new(),
                },
            },
        )
        .await
        .expect("send synthetic message");
    assert!(matches!(sent.response,
        Response::SendTurn(result) if result.submitted_message_id.as_deref() == Some(MARKER)));
    let read = controller
        .request(
            view,
            ExecutionContext::default(),
            Command::ReadConversation {
                runtime_id: "synthetic".into(),
                conversation_id: "synthetic".into(),
            },
        )
        .await
        .expect("read synthetic conversation");
    assert!(matches!(read.response, Response::ReadConversation(_)));
    let status = controller.connection_status().unwrap();
    assert!(
        status
            .paths
            .iter()
            .any(|path| path.selected && path.kind == PathKind::Relay)
    );
    println!("RelayOnly pairing, send and read passed");
    operator.close().await.unwrap();
    host.close().await.unwrap();
}
