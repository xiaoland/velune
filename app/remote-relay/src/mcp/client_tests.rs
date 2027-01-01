use super::*;
use rmcp::ServerHandler;
use velune_application::{ApplicationService, McpCaller, Options};
use velune_application_api::{
    ClientViewId, Command, Response, RuntimeExecution, RuntimeHome, config::RuntimeInstance,
    conversation::RuntimeKind,
};
use velune_mcp::{Code, Envelope, Object, Reference, Request};
use velune_remote::{
    DeviceIdentity, DeviceStore, McpContext, McpFuture, RemoteAccessService, SharedActions,
    SharedControlHandler, SharedFuture, SharedSession, SharedSessionHandler,
};
use velune_test_support::{CODEX_MCP_SCRIPT, TempRoot, write_pi_fixture};

mod sharing;
mod tools;

pub(super) struct Host(pub(super) ApplicationService);

impl Host {
    fn call(&self, context: McpContext, request: Request) -> McpFuture<'_> {
        Box::pin(
            self.0
                .call_mcp(McpCaller::remote(context.principal, context.scope), request),
        )
    }
}

impl SharedControlHandler for Host {
    fn mcp(&self, context: McpContext, request: Request) -> McpFuture<'_> {
        self.call(context, request)
    }

    fn execute(&self, _: Command, _: velune_remote::SendTarget) -> SharedFuture<'_> {
        panic!("unified Relay must not call legacy control")
    }
}

impl SharedSessionHandler for Host {
    fn mcp(&self, context: McpContext, request: Request) -> McpFuture<'_> {
        self.call(context, request)
    }

    fn read(&self, _: SharedSession) -> SharedFuture<'_> {
        panic!("unified Relay must not fall back to legacy read")
    }

    fn send(&self, _: SharedSession, _: String) -> SharedFuture<'_> {
        panic!("unified Relay must not fall back to legacy send")
    }

    fn stop(&self, _: SharedSession, _: String) -> SharedFuture<'_> {
        panic!("unified Relay must not fall back to legacy stop")
    }
}

pub(super) struct Network {
    relay: iroh_relay::server::Server,
    url: String,
    endpoint: EndpointConfig,
}

impl Network {
    pub(super) async fn start() -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mut config = iroh_relay::server::ServerConfig::default();
        config.relay = Some(iroh_relay::server::RelayConfig::new(([127, 0, 0, 1], 0)));
        let relay = iroh_relay::server::Server::spawn(config).await.unwrap();
        let url = format!("http://{}/", relay.http_addr().unwrap());
        let endpoint = EndpointConfig {
            relay: RelayConfig {
                built_in: false,
                urls: vec![url.clone()],
            },
            discovery: DiscoveryConfig::None,
            path_policy: PathPolicy::RelayOnly,
            local_discovery: false,
            request_timeout: Duration::from_secs(10),
            ..Default::default()
        };
        Self {
            relay,
            url,
            endpoint,
        }
    }

    pub(super) async fn host(&self, root: &Path) -> (RemoteAccessService, String) {
        let identity = DeviceIdentity::generate("isolated MCP host".into()).unwrap();
        let id = identity.id();
        let host = RemoteAccessService::bind(
            identity,
            self.endpoint.clone(),
            Arc::new(DeviceStore::open(&root.join("host.json")).unwrap()),
            None,
        )
        .await
        .unwrap();
        (host, id)
    }

    pub(super) async fn handler(&self, root: &Path, device: &str) -> (Handler, Arc<Auth>) {
        let auth = fixture_auth(String::new());
        let client =
            SessionShareClient::open(&root.join("gateway-identity.json"), self.endpoint.clone())
                .await
                .unwrap();
        let handler = Handler {
            calls: tokio::sync::watch::channel(Phase::Serving).0,
            pause: None,
            recorder: velune_mcp::recording::Recorder::new(
                velune_mcp::recording::McpEntrypoint::RemoteRelay,
                Some(velune_telemetry::LocalJournal::open(&root.join("mcp-logs")).unwrap()),
                None,
            ),
            executions: Default::default(),
            fixture_download: None,
            devices: BTreeMap::from([("host".into(), device.into())]),
            events: events::Router::new(Default::default(), root, auth.clone())
                .await
                .unwrap(),
            client: Arc::new(client),
            relay_url: self.url.clone(),
            file_downloads: reqwest::Client::builder()
                .redirect(chatgpt_files::redirects())
                .build()
                .unwrap(),
        };
        (handler, auth)
    }

    pub(super) async fn shutdown(self) {
        self.relay.shutdown().await.unwrap();
    }
}

fn fixture_auth(introspection_url: String) -> Arc<Auth> {
    Arc::new(Auth {
        http: reqwest::Client::new(),
        issuer: "test-issuer".into(),
        resource: "https://test-resource.example/mcp".into(),
        introspection_url,
        client_id: "test-client".into(),
        client_secret: "synthetic".into(),
        subject: "test-owner".into(),
        scope: "control".into(),
    })
}

pub(super) struct Client {
    http: reqwest::Client,
    url: String,
    binding: &'static str,
    server: tokio::task::JoinHandle<Result<()>>,
}

impl Client {
    pub(super) async fn connect(handler: Handler, binding: &'static str) -> Self {
        Self::connect_observed(handler, binding, None).await
    }
    async fn connect_observed(
        handler: Handler,
        binding: &'static str,
        observed: Option<(telemetry::Observations, tokio::sync::oneshot::Receiver<()>)>,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let auth = fixture_auth(format!("http://{address}/introspection"));
        let introspection = axum::routing::post(
            |axum::Form(fields): axum::Form<BTreeMap<String, String>>| async move {
                assert_eq!(fields["token_type_hint"], "access_token");
                Json(json!({
                    "active": true, "sub":"test-owner", "iss":"test-issuer",
                    "aud":"https://test-resource.example/mcp", "scope":"control",
                    "exp":4102444800_u64, "client_id":"test-client",
                    "velune_delegation":fields["token"],
                }))
            },
        );
        let app = move |config| {
            router(handler, auth, "127.0.0.1", config).route("/introspection", introspection)
        };
        let client = Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
            url: format!("http://{address}/mcp"),
            binding,
            server: tokio::spawn(async move {
                match observed {
                    None => Ok(
                        axum::serve(listener, app(StreamableHttpServerConfig::default())).await?,
                    ),
                    Some((obs, stop)) => serve_listener(listener, app, stop, obs).await,
                }
            }),
        };
        let info = client
            .rpc(
                "initialize",
                json!({
                    "protocolVersion":"2025-11-25", "capabilities":{},
                    "clientInfo":{"name":"relay-test","version":"1"}
                }),
            )
            .await;
        assert!(
            info["result"]["capabilities"]["tools"].is_object(),
            "{info}"
        );
        client
    }

    async fn rpc_as(&self, binding: &str, method: &str, params: Value) -> Value {
        let reply = self
            .http
            .post(&self.url)
            .bearer_auth(binding)
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}))
            .send()
            .await
            .unwrap();
        let status = reply.status();
        let body = reply.text().await.unwrap();
        assert!(status.is_success(), "{status} {body}");
        serde_json::from_str(&body).unwrap_or_else(|error| panic!("{error}: {body}"))
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        self.rpc_as(self.binding, method, params).await
    }

    async fn tool_as(&self, binding: &str, name: &str, arguments: Value) -> velune_mcp::Result {
        let reply = self
            .rpc_as(
                binding,
                "tools/call",
                json!({"name":name,"arguments":arguments}),
            )
            .await;
        match serde_json::from_value(reply["result"]["structuredContent"].clone())
            .unwrap_or_else(|error| panic!("{name}: {error}: {reply}"))
        {
            Envelope::Success { result } => Ok(result),
            Envelope::Failure { error } => Err(error),
        }
    }

    pub(super) async fn tool(&self, name: &str, arguments: Value) -> velune_mcp::Result {
        self.tool_as(self.binding, name, arguments).await
    }

    async fn read(&self, reference: &str) -> Value {
        self.tool("velune_read", json!({"ref":reference}))
            .await
            .unwrap()
    }

    async fn poll(&self, name: &str, arguments: Value, ready: impl Fn(&Value) -> bool) -> Value {
        let end = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let observed = self.tool(name, arguments.clone()).await.unwrap();
            if ready(&observed) {
                return observed;
            }
            assert!(tokio::time::Instant::now() < end, "{name}: {observed}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn open(root: &Path) -> ApplicationService {
    ApplicationService::open(Options {
        home_directory: root.join("app"),
        resources_directory: root.into(),
    })
    .unwrap()
}

fn runtime(
    app: &ApplicationService,
    id: &str,
    kind: RuntimeKind,
    settings: BTreeMap<String, String>,
) {
    app.execute(
        ClientViewId("fixture-host".into()),
        Command::UpsertRuntimeWithExecution {
            runtime: RuntimeInstance {
                enabled: true,
                id: id.into(),
                name: format!("Synthetic {id}"),
                type_id: kind,
                gateway_id: "default".into(),
                settings,
            },
            execution: RuntimeExecution {
                home: RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    )
    .unwrap();
}

fn codex_fixture(app: &ApplicationService, root: &TempRoot) {
    let binary = root.executable("codex", CODEX_MCP_SCRIPT);
    runtime(
        app,
        "codex",
        RuntimeKind::Codex166,
        BTreeMap::from([
            ("binary".into(), binary.to_string_lossy().into_owned()),
            ("nodeBinary".into(), "/synthetic/not-executed-node".into()),
            (
                "agentDir".into(),
                root.join("codex-native").to_string_lossy().into_owned(),
            ),
        ]),
    );
}

fn create_codex(app: &ApplicationService, root: &Path) -> String {
    let Response::CreateConversation(created) = app
        .execute(
            ClientViewId("fixture-host".into()),
            Command::CreateConversation {
                runtime_id: "codex".into(),
                cwd: Some(root.display().to_string()),
                temporary: false,
                project: None,
                selection: None,
            },
        )
        .unwrap()
    else {
        panic!("expected fixture conversation")
    };
    created.snapshot.unwrap().conversation.id
}

fn reference(device: &str, object: Object) -> String {
    Reference::new(device, object).to_string()
}

fn string(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("expected a reference, got {value}"))
}

async fn question(client: &Client, turn: &str) -> String {
    let turn = client
        .poll("velune_read", json!({"ref":turn}), |value| {
            value["interactions"]
                .as_array()
                .is_some_and(|items| items.len() == 3)
        })
        .await;
    let question = turn["interactions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["recipient"] == "initiator")
        .unwrap();
    let reference = string(&question["ref"]);
    assert!(
        client
            .read(reference)
            .await
            .to_string()
            .contains("Pick a color")
    );
    reference.into()
}

#[tokio::test]
async fn feedback_is_authenticated_local_and_independent_of_device_routes() {
    use std::sync::atomic::Ordering;
    use velune_test_support::jsonl_records;
    let net = Network::start().await;
    let receiver = velune_telemetry::test_receiver::Server::open(false);
    let root = TempRoot::new("gateway-feedback");
    let profile = root.join("collector.json");
    std::fs::write(&profile, serde_json::to_vec(&receiver.profile()).unwrap()).unwrap();
    let config: telemetry::Config =
        serde_json::from_value(json!({"profile_file":profile})).unwrap();
    let mut total = 0;
    for count in [0, 2, 1] {
        let (mut handler, _) = net.handler(&root, &"a".repeat(64)).await;
        handler.recorder.shutdown().unwrap();
        handler.devices = (0..count)
            .map(|i| (format!("offline-{i}"), format!("{:064x}", i + 1)))
            .collect();
        let external = count == 0;
        let obs = telemetry::Observations::open(
            &root,
            telemetry::profile(external.then_some(&config))
                .await
                .unwrap(),
        );
        handler.recorder = obs.recorder.clone();
        handler.calls = obs.calls.clone();
        let executions = handler.executions.clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let mut client = Client::connect_observed(handler, "owner", Some((obs, stopped))).await;
        let feedback =
            json!({"category":"usability","message":"PRIVATE-CANARY","intent":"INTENT-CANARY"});
        let request = json!({
            "jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"velune_send_feedback","arguments":feedback}
        });
        let unauthorized = client
            .http
            .post(&client.url)
            .json(&request)
            .send()
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), 401);
        assert_eq!(jsonl_records(&root.join("mcp-logs")).len(), total);
        let result = client.tool("velune_send_feedback", feedback).await.unwrap();
        assert_eq!(result["recorded"], true);
        assert_eq!(executions.load(Ordering::Relaxed), 0);
        let rows = jsonl_records(&root.join("mcp-logs"));
        total += 1;
        assert_eq!(rows.len(), total);
        assert_eq!(
            rows.last().unwrap()["result"]["feedback_id"],
            result["feedback_id"]
        );
        if count == 0 {
            client
                .tool("velune_find", json!({"kind":"devices","intent":"枚举设备"}))
                .await
                .unwrap();
            assert_eq!(
                client
                    .tool("velune_read", json!({"ref":"bad"}))
                    .await
                    .unwrap_err()
                    .code,
                Code::InvalidArgument
            );
            assert_eq!(
                client
                    .tool(
                        "velune_attach",
                        json!({"file":{"download_url":"SIGNED-CANARY"}})
                    )
                    .await
                    .unwrap_err()
                    .code,
                Code::InvalidArgument
            );
            total += 3;
        }
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), &mut client.server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let rows = jsonl_records(&root.join("mcp-logs"));
        assert_eq!(rows.len(), total);
        assert!(rows.iter().all(|r| r["entrypoint"] == "remote_relay"));
        assert_eq!(rows[1]["intent"], "枚举设备");
        assert_eq!(rows[2]["error"]["stage"], "execution");
        assert_eq!(rows[3]["error"]["stage"], "schema_validation");
        assert!(!json!(rows).to_string().contains("SIGNED-CANARY"));
        assert_eq!(
            receiver.operations().len(),
            4,
            "disabled profile must not export"
        );
        let [traces, logs, metrics] = receiver.signals();
        for signal in [&traces, &logs, &metrics] {
            assert!(signal.contains("velune.remote-relay") && signal.contains("remote_relay"));
            assert!(!signal.contains("CANARY"));
        }
        assert!(logs.contains("velune.mcp.feedback") && metrics.contains("velune.mcp.feedback"));
        let local = json!(jsonl_records(&root.join("logs"))).to_string();
        assert!(!local.contains("CANARY"));
        assert!(local.contains(rows.last().unwrap()["call_id"].as_str().unwrap()));
    }
    net.shutdown().await;
}

#[tokio::test]
async fn shutdown_waits_for_admitted_requests_before_draining_journal() {
    let root = TempRoot::new("mcp-drain");
    let observations = telemetry::Observations::open(&root, None);
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = Router::new().route(
        "/",
        get({
            let entered = entered.clone();
            let release = release.clone();
            move || async move {
                entered.notify_one();
                release.notified().await;
                "complete"
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let task = tokio::spawn(serve_listener(listener, |_| app, stopped, observations));
    let request = tokio::spawn(reqwest::get(url));
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    stop.send(()).unwrap();
    tokio::task::yield_now().await;
    assert!(!task.is_finished());
    release.notify_one();
    assert_eq!(
        request.await.unwrap().unwrap().text().await.unwrap(),
        "complete"
    );
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn shutdown_waits_for_detached_tool_before_closing_sinks() {
    use rmcp::{ClientHandler as _, RoleClient, service::serve_directly};
    let root = TempRoot::new("mcp-detached");
    let net = Network::start().await;
    let (mut handler, auth) = net.handler(&root, &"a".repeat(64)).await;
    handler.recorder.shutdown().unwrap();
    let obs = telemetry::Observations::open(&root, None);
    handler.recorder = obs.recorder.clone();
    handler.calls = obs.calls.clone();
    handler.devices.clear();
    let release = Arc::new(tokio::sync::Notify::new());
    handler.pause = Some(release.clone());

    // Model an rmcp handler whose HTTP connection has already gone away.
    let (a, b) = tokio::io::duplex(32 * 1024);
    let service = serve_directly::<RoleServer, _, _, _, _>(handler.clone(), a, Some(().get_info()));
    let peer = serve_directly::<RoleClient, _, _, _, _>((), b, Some(handler.get_info().into()));
    let mut context =
        RequestContext::new(rmcp::model::RequestId::Number(1), service.peer().clone());
    let mut parts = axum::http::Request::new(()).into_parts().0;
    let token: Token =
        serde_json::from_value(json!({"active":true,"velune_delegation":"owner"})).unwrap();
    parts
        .extensions
        .insert(events::Caller::new(&auth, &token, "synthetic-account"));
    context.extensions.insert(parts);
    let request = CallToolRequestParams::new("velune_find").with_arguments(
        json!({"kind":"devices","intent":"before shutdown"})
            .as_object()
            .unwrap()
            .clone(),
    );
    let call = tokio::spawn({
        let handler = handler.clone();
        async move { handler.call_tool(request, context).await }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(serve_listener(listener, |_| Router::new(), stopped, obs));
    tokio::time::timeout(Duration::from_secs(2), async {
        while handler.calls.receiver_count() == 0 {
            tokio::task::yield_now().await;
        }
        stop.send(()).unwrap();
        while *handler.calls.borrow() == Phase::Serving {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(!task.is_finished());
    release.notify_one();
    call.await.unwrap().unwrap();
    task.await.unwrap().unwrap();
    let rows = velune_test_support::jsonl_records(&root.join("mcp-logs"));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["intent"], "before shutdown");
    assert_eq!(rows[0]["outcome"], "success");
    let logs = json!(velune_test_support::jsonl_records(&root.join("logs"))).to_string();
    assert!(logs.contains(rows[0]["call_id"].as_str().unwrap()));
    peer.cancel().await.unwrap();
    service.waiting().await.unwrap();
    handler.client.close().await;
    net.shutdown().await;
}
