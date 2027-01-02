use axum::{
    Router,
    body::Body,
    extract::State,
    http::{HeaderMap, Request, Response},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use velune_gateway::{
    AnalyticsContext, AnalyticsOutcome, AnalyticsRecord, AnalyticsSink, CredentialMaterial,
    CredentialRecovery, CredentialResolutionError, CredentialResolver, CredentialTarget,
    ExecutionBackend, GatewayConfig, HttpAuthorization, ModelRoute, Protocol, ProviderDefinition,
    ProviderModel, QuotaLimit, QuotaSnapshot, QuotaSource, QuotaWindow, RequestCapabilities,
    RequestProfile, ResolvedCredential, RoutingStrategy, Runner, RunnerLaunch, RunnerObservation,
    SchedulingState, SessionIdentity,
};

#[path = "dispatch/admission.rs"]
mod admission;
#[path = "dispatch/codex_subscription.rs"]
mod codex_subscription;
#[path = "dispatch/gemini.rs"]
mod gemini;
#[path = "dispatch/routing.rs"]
mod routing;
#[path = "dispatch/translation.rs"]
mod translation;

#[derive(Clone)]
struct Reply {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: String,
    interrupted: bool,
}
impl Reply {
    fn json(status: u16, body: Value) -> Self {
        Self::json_bytes(status, &body.to_string())
    }
    fn json_bytes(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("content-type", "application/json".into())],
            body: body.into(),
            interrupted: false,
        }
    }
    fn stream(body: &str) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type", "text/event-stream".into())],
            body: body.into(),
            interrupted: false,
        }
    }
    fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

#[derive(Clone, Default)]
struct Upstream {
    replies: Arc<Mutex<BTreeMap<String, Reply>>>,
    hits: Arc<Mutex<Vec<String>>>,
    requests: Arc<Mutex<Vec<Value>>>,
    request_headers: Arc<Mutex<Vec<HeaderMap>>>,
}
impl Upstream {
    async fn start() -> (Self, String) {
        let upstream = Self::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .fallback(Self::handle)
            .with_state(upstream.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (upstream, address)
    }
    fn reply(&self, provider: &str, reply: Reply) {
        self.replies.lock().unwrap().insert(provider.into(), reply);
    }
    fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
    async fn handle(State(upstream): State<Self>, request: Request<Body>) -> Response<Body> {
        let path = request.uri().path().to_owned();
        let provider = path.split('/').nth(1).unwrap_or_default().to_owned();
        upstream
            .hits
            .lock()
            .unwrap()
            .push(request.uri().to_string());
        upstream
            .request_headers
            .lock()
            .unwrap()
            .push(request.headers().clone());
        let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
            .await
            .unwrap();
        upstream
            .requests
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&bytes).unwrap());
        let reply = upstream.replies.lock().unwrap().get(&provider).cloned();
        let reply = reply.unwrap_or_else(|| Reply::json(404, json!({"error": "unscripted"})));
        let mut response = Response::builder().status(reply.status);
        for (name, value) in reply.headers {
            response = response.header(name, value);
        }
        let body = if reply.interrupted {
            use futures_util::{StreamExt, stream};
            let first = stream::iter([Ok(reply.body)]);
            let disconnect = stream::once(async {
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset))
            });
            Body::from_stream(first.chain(disconnect))
        } else {
            Body::from(reply.body)
        };
        response.body(body).unwrap()
    }
}

struct Keys;
impl CredentialResolver for Keys {
    fn resolve(
        &self,
        _reference: String,
        target: CredentialTarget,
    ) -> velune_ai::OperationFuture<Result<ResolvedCredential, CredentialResolutionError>> {
        Box::pin(async move {
            Ok(ResolvedCredential {
                material: CredentialMaterial::Http {
                    authorization: if target.protocol == Protocol::Gemini {
                        HttpAuthorization::ApiKey("synthetic-gemini-key".into())
                    } else {
                        HttpAuthorization::Bearer("synthetic-key".into())
                    },
                    account_id: None,
                },
                recovery: CredentialRecovery::None,
                request_capabilities: RequestCapabilities::default(),
            })
        })
    }
}

#[derive(Default)]
struct Collect {
    records: Mutex<Vec<AnalyticsRecord>>,
}

impl AnalyticsSink for Collect {
    fn record(&self, record: AnalyticsRecord) {
        self.records.lock().unwrap().push(record);
    }
}

const GEMINI_TEXT: &str = include_str!("fixtures/gemini/google-text.json");
const GEMINI_TEXT_CHUNKS: &str = include_str!("fixtures/gemini/google-text.chunks.txt");
const GEMINI_TOOL: &str = include_str!("fixtures/gemini/google-tool-call-gemini3.json");
const GEMINI_TOOL_CHUNKS: &str =
    include_str!("fixtures/gemini/google-tool-call-gemini3.chunks.txt");
const GEMINI_QUOTA: &str = include_str!("fixtures/gemini/google-429-retry-info.json");

#[derive(Clone, Copy)]
enum Api {
    Chat,
    Responses,
    Messages,
}
impl Api {
    const ALL: [Self; 3] = [Self::Chat, Self::Responses, Self::Messages];
    fn gateway(self) -> velune_gateway::Protocol {
        match self {
            Self::Chat => velune_gateway::Protocol::ChatCompletions,
            Self::Responses => velune_gateway::Protocol::Responses,
            Self::Messages => velune_gateway::Protocol::Messages,
        }
    }
    fn base(self) -> &'static str {
        match self {
            Self::Chat | Self::Responses => "/v1",
            Self::Messages => "",
        }
    }
    fn path(self) -> &'static str {
        match self {
            Self::Chat => "/chat/completions",
            Self::Responses => "/responses",
            Self::Messages => "/messages",
        }
    }
    fn success(self) -> Value {
        match self {
            Self::Chat => json!({"id": "chat", "choices": []}),
            Self::Responses => json!({"id": "resp", "status": "completed", "output": []}),
            Self::Messages => json!({"id": "msg", "type": "message", "content": []}),
        }
    }
    fn events(self) -> &'static str {
        match self {
            Self::Chat => "data: {\"choices\":[]}\n\ndata: [DONE]\n\n",
            Self::Responses => {
                "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n"
            }
            Self::Messages => "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        }
    }
}

fn provider(id: &str, protocol: Api, upstream: &str) -> ProviderDefinition {
    ProviderDefinition {
        id: id.into(),
        name: id.into(),
        protocol: protocol.gateway(),
        execution_backend: ExecutionBackend::Http,
        request_profile: RequestProfile::Native,
        endpoint: format!("{upstream}/{id}{}", protocol.base()),
        credential_ref: None,
        models: vec![ProviderModel {
            record_key: format!("{id}-model"),
            provider_model_id: format!("{id}-native"),
            nickname: String::new(),
            icon: None,
            context_window: None,
            max_output_tokens: None,
            reasoning_levels: None,
            request_parameters: BTreeMap::new(),
        }],
        budget: None,
        quota_limits: Vec::new(),
        codex_client_version: None,
        enabled: true,
    }
}

fn gateway(protocol: Api, upstream: &str) -> Runner {
    Runner::start(
        gateway_config(protocol, upstream),
        RunnerLaunch::new(Arc::new(Keys)),
        None,
    )
    .unwrap()
}

fn sticky_gateway(protocol: Api, upstream: &str, analytics: Arc<Collect>) -> Runner {
    let mut config = gateway_config(protocol, upstream);
    config.routes[0].strategy = RoutingStrategy::Rotate;
    config.routes[0].sticky = Some(true);
    Runner::start(
        config,
        RunnerLaunch {
            observation: RunnerObservation {
                analytics: Some(analytics),
                ..Default::default()
            },
            ..RunnerLaunch::new(Arc::new(Keys))
        },
        Some(SessionIdentity {
            namespace: "dispatch-test".into(),
            id: "session".into(),
        }),
    )
    .unwrap()
}

struct Answer {
    status: u16,
    headers: reqwest::header::HeaderMap,
    body: String,
}

async fn send(runner: &Runner, protocol: Api, model: &str, stream: bool) -> Answer {
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .unwrap()
        .post(format!("{}{}", runner.endpoint(), protocol.path()))
        .bearer_auth(runner.token())
        .header("anthropic-version", "2023-06-01")
        .json(&json!({"model": model, "stream": stream, "max_tokens": 16, "messages": []}))
        .send()
        .await
        .unwrap();
    Answer {
        status: response.status().as_u16(),
        headers: response.headers().clone(),
        body: response.text().await.unwrap(),
    }
}

#[derive(Clone)]
struct ObservedQuota(QuotaSnapshot);
impl QuotaSource for ObservedQuota {
    fn snapshot(&self, _: &str) -> QuotaSnapshot {
        self.0.clone()
    }
}

fn quota_window(reset_at_ms: Option<i64>) -> QuotaWindow {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    QuotaWindow {
        id: "daily".into(),
        model_ids: None,
        used_percent: 100.0,
        reset_at_ms,
        window_ms: None,
        observed_at_ms: now,
        expires_at_ms: now + 60_000,
    }
}

fn gateway_config(protocol: Api, upstream: &str) -> GatewayConfig {
    GatewayConfig {
        id: "gateway".into(),
        name: "Gateway".into(),
        providers: vec![
            provider("a", protocol, upstream),
            provider("b", protocol, upstream),
        ],
        routes: vec![ModelRoute {
            record_key: "route".into(),
            name: "Route".into(),
            members: vec!["a-model".into(), "b-model".into()],
            strategy: RoutingStrategy::Order,
            sticky: Some(false),
            preference: None,
            standby: vec![],
            quota_limits: Default::default(),
            weights: BTreeMap::new(),
            enabled: true,
        }],
    }
}

#[path = "dispatch/smart_routes.rs"]
mod smart_routes;

#[path = "dispatch/upstream_failure.rs"]
mod upstream_failure;
