mod attempts;
mod credentials;
mod failover;
mod failure;
pub use failure::{FailureOrigin, GatewayFailure};
mod ingress;
mod routes;
pub use routes::preview_route;
mod wire;

pub use credentials::{
    CredentialMaterial, CredentialRecovery, CredentialResolutionError, CredentialResolver,
    CredentialTarget, HttpAuthorization, RequestCapabilities, RequestProfile, ResolvedCredential,
};
pub(crate) use wire::{FailureResponse, WireEvent, generated_failure, send_json};

use crate::{
    analytics::{AnalyticsContext, SharedAnalyticsSink},
    config::GatewayConfig,
    scheduling::{QuotaSource, SchedulingState, SessionIdentity, UnknownQuotaSource},
};
use ingress::Ingress;
use reqwest::Client;
use routes::{Route, build_routes};
use std::{
    collections::BTreeMap,
    net::TcpListener,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tokio::sync::oneshot;
use velune_ai_provider::{
    HttpClient,
    acp_cli::AcpPool,
    claude_code::{ClaudeCodePool, Continuation},
};

#[derive(Debug)]
pub struct GatewayError(pub(crate) &'static str);
impl std::fmt::Display for GatewayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for GatewayError {}

#[derive(Clone, Default)]
pub(crate) struct TelemetryContext {
    owner: Option<Arc<velune_telemetry::ClientTelemetry>>,
    parent: Option<velune_telemetry::TraceCarrier>,
    parent_revision: Option<u64>,
}
impl TelemetryContext {
    pub(super) fn operation(
        &self,
        name: &'static str,
        kind: velune_telemetry::SpanKind,
    ) -> Option<velune_telemetry::Operation> {
        let owner = self.owner.as_ref()?;
        let mut operation = owner.operation_with_kind(
            name,
            kind,
            velune_telemetry::TraceParent::Local(self.parent.as_ref()),
        );
        if self.parent.is_none() {
            operation.correlation_gap(velune_telemetry::CorrelationGap::MissingParent);
        } else if self.parent_revision != operation.revision() {
            operation.correlation_gap(velune_telemetry::CorrelationGap::RetiredGeneration);
        }
        Some(operation)
    }
}

#[derive(Clone, Default)]
pub struct ExecutionBackends {
    pub claude_code: Arc<ClaudeCodePool>,
    pub acp_cli: Arc<AcpPool>,
    bindings: Arc<std::sync::Mutex<BTreeMap<(String, String), String>>>,
}
impl ExecutionBackends {
    pub fn with_claude_cache_directory(directory: std::path::PathBuf) -> Self {
        Self {
            claude_code: Arc::new(ClaudeCodePool::with_cache_directory(directory)),
            acp_cli: Default::default(),
            bindings: Default::default(),
        }
    }

    pub fn fork(&self) -> Self {
        Self {
            claude_code: Arc::new(self.claude_code.fork()),
            acp_cli: Default::default(),
            bindings: Default::default(),
        }
    }

    pub(super) fn session_key(gateway_id: &str, session: &SessionIdentity) -> String {
        serde_json::to_string(&(gateway_id, &session.namespace, &session.id))
            .expect("session tuple")
    }
    pub fn begin_user_turn(
        &self,
        gateway_id: &str,
        session: &SessionIdentity,
    ) -> Result<(), velune_ai::InvalidContract> {
        let session = Self::session_key(gateway_id, session);
        self.claude_code.begin_user_turn(&session)?;
        self.acp_cli.begin_user_turn(&session)
    }
    pub fn cancel_session(&self, gateway_id: &str, session: &SessionIdentity) {
        let session = Self::session_key(gateway_id, session);
        self.claude_code.cancel_session(&session);
        self.acp_cli.cancel_session(&session);
    }
    pub fn finish_user_turn(&self, gateway_id: &str, session: &SessionIdentity) {
        let session = Self::session_key(gateway_id, session);
        self.claude_code.finish_user_turn(&session);
        self.acp_cli.finish_user_turn(&session);
    }
    fn resolve_continuation(
        &self,
        session: Option<&str>,
        ids: &[String],
    ) -> Result<Continuation, velune_ai::InvalidContract> {
        let owner = self
            .acp_cli
            .tool_result_owner(session.unwrap_or_default(), ids)?;
        if !matches!(owner, Continuation::None) {
            return Ok(owner);
        }
        let Some(session) = session else {
            return Ok(Continuation::None);
        };
        self.claude_code.validate_result_ids(session, ids)?;
        Ok(
            match (
                self.claude_code.continuation(session),
                self.acp_cli.continuation(session),
            ) {
                (Continuation::None, owner) | (owner, Continuation::None) => owner,
                _ => Continuation::Invalidated,
            },
        )
    }
    pub fn invalidate_provider(&self, gateway_id: &str, provider_id: &str) {
        if let Some(binding) = self
            .bindings
            .lock()
            .expect("backend bindings")
            .remove(&(gateway_id.into(), provider_id.into()))
        {
            self.claude_code.invalidate(&binding);
            self.acp_cli.invalidate(&binding);
        }
    }
    pub fn shutdown(&self) {
        self.claude_code.shutdown();
        self.acp_cli.shutdown();
        self.bindings.lock().expect("backend bindings").clear();
    }
    fn register(&self, gateway: &str, provider: &str, epoch: u64) -> String {
        let binding = serde_json::to_string(&(gateway, provider, epoch)).expect("binding tuple");
        let mut bindings = self.bindings.lock().expect("backend bindings");
        if let Some(previous) = bindings.insert((gateway.into(), provider.into()), binding.clone())
            && previous != binding
        {
            self.claude_code.invalidate(&previous);
            self.acp_cli.invalidate(&previous);
        }
        binding
    }
}

/// Shared services and initial context installed before the first request.
pub struct RunnerLaunch {
    pub resolver: Arc<dyn CredentialResolver>,
    pub aliases: BTreeMap<String, String>,
    pub health: SchedulingState,
    pub quotas: Arc<dyn QuotaSource>,
    pub backends: ExecutionBackends,
    pub observation: RunnerObservation,
}

#[derive(Default)]
pub struct RunnerObservation {
    pub analytics: Option<SharedAnalyticsSink>,
    pub context: AnalyticsContext,
    pub telemetry: Option<Arc<velune_telemetry::ClientTelemetry>>,
}

impl RunnerLaunch {
    pub fn new(resolver: Arc<dyn CredentialResolver>) -> Self {
        Self {
            resolver,
            aliases: BTreeMap::new(),
            health: SchedulingState::default(),
            quotas: Arc::new(UnknownQuotaSource),
            backends: ExecutionBackends::default(),
            observation: RunnerObservation::default(),
        }
    }
}

struct AvailabilityState {
    ignore_daily_for: Option<String>,
    active_turns: usize,
    failure: failure::TurnFailure,
    current: GatewayConfig,
    pending: Option<GatewayConfig>,
}

pub struct Runner {
    telemetry: Arc<RwLock<TelemetryContext>>,
    analytics_context: Arc<RwLock<AnalyticsContext>>,
    availability: Arc<Mutex<AvailabilityState>>,
    aliases: RwLock<BTreeMap<String, String>>,
    routes: Arc<RwLock<BTreeMap<String, Route>>>,
    endpoint: String,
    token: String,
    stopping: Arc<AtomicBool>,
    stop: Option<oneshot::Sender<()>>,
    handle: Option<JoinHandle<()>>,
}

fn availability_neutral(mut config: GatewayConfig) -> GatewayConfig {
    for provider in &mut config.providers {
        provider.enabled = true;
    }
    for route in &mut config.routes {
        route.enabled = true;
    }
    config
}

impl Runner {
    pub fn set_analytics_context(&self, context: AnalyticsContext) {
        *self
            .analytics_context
            .write()
            .unwrap_or_else(|e| e.into_inner()) = context;
    }

    pub fn set_telemetry(
        &self,
        owner: Option<Arc<velune_telemetry::ClientTelemetry>>,
        parent: Option<velune_telemetry::TraceCarrier>,
        revision: Option<u64>,
    ) {
        *self.telemetry.write().unwrap_or_else(|e| e.into_inner()) = TelemetryContext {
            owner,
            parent,
            parent_revision: revision,
        };
    }
    fn install_routes(&self, config: &GatewayConfig) -> Result<(), Box<dyn std::error::Error>> {
        let aliases = self
            .aliases
            .read()
            .map_err(|_| GatewayError("gateway alias lock"))?
            .clone();
        let next = build_routes(config, &aliases)?;
        *self
            .routes
            .write()
            .map_err(|_| GatewayError("gateway route lock"))? = next;
        Ok(())
    }

    pub fn replace_aliases(
        &self,
        aliases: BTreeMap<String, String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let config = self
            .availability
            .lock()
            .map_err(|_| GatewayError("gateway availability lock"))?
            .current
            .clone();
        let next = build_routes(&config, &aliases)?;
        *self
            .routes
            .write()
            .map_err(|_| GatewayError("gateway route lock"))? = next;
        *self
            .aliases
            .write()
            .map_err(|_| GatewayError("gateway alias lock"))? = aliases;
        Ok(())
    }

    /// Replace only the availability switches of a running configuration.
    /// Routing, endpoints, credentials and provider identities are immutable;
    /// callers restart the gateway for those changes. While a user turn is
    /// active the replacement is retained and installed at the next turn
    /// boundary, so an in-progress turn keeps the member list it started with.
    pub fn replace_availability(
        &self,
        config: GatewayConfig,
    ) -> Result<(), Box<dyn std::error::Error>> {
        config.validate().map_err(GatewayError)?;
        let comparable = availability_neutral(config.clone());
        let mut state = self
            .availability
            .lock()
            .map_err(|_| GatewayError("gateway availability lock"))?;
        let desired = state
            .pending
            .clone()
            .unwrap_or_else(|| state.current.clone());
        if availability_neutral(desired) != comparable {
            return Err(Box::new(GatewayError(
                "gateway availability replacement cannot change routing",
            )));
        }
        if state.active_turns == 0 {
            self.install_routes(&config)?;
            state.current = config;
            state.pending = None;
        } else {
            state.pending = (state.current != config).then_some(config);
        }
        Ok(())
    }

    pub fn begin_user_turn(&self) -> Result<(), Box<dyn std::error::Error>> {
        self.begin_turn(None)
    }

    /// Limit the exception to this runner, this logical model and this user turn.
    pub fn begin_turn(
        &self,
        ignore_daily_for: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut state = self
            .availability
            .lock()
            .map_err(|_| GatewayError("gateway availability lock"))?;
        if state.active_turns != 0
            && (ignore_daily_for.is_some() || state.ignore_daily_for.is_some())
        {
            return Err(Box::new(GatewayError(
                "已有轮次使用此网关，无法单独忽略每日上限",
            )));
        }
        if let Some(config) = state.pending.clone() {
            self.install_routes(&config)?;
            state.current = config;
            state.pending = None;
        }
        state.ignore_daily_for = ignore_daily_for.map(str::to_owned);
        state.failure.begin();
        state.active_turns += 1;
        Ok(())
    }

    /// A foreground turn can finish before the runtime releases its background work.
    pub fn turn_failure(&self) -> Option<GatewayFailure> {
        self.availability
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .failure
            .cause
            .clone()
    }

    pub fn clear_daily_exception(&self) {
        let mut state = self.availability.lock().unwrap_or_else(|e| e.into_inner());
        state.ignore_daily_for = None;
    }

    pub fn finish_user_turn(&self) {
        let mut state = self.availability.lock().unwrap_or_else(|e| e.into_inner());
        state.active_turns = state.active_turns.saturating_sub(1);
        if state.active_turns != 0 {
            return;
        }
        state.ignore_daily_for = None;
        if let Some(config) = state.pending.clone() {
            match self.install_routes(&config) {
                Ok(()) => {
                    state.current = config;
                    state.pending = None;
                }
                Err(error) => {
                    tracing::warn!(target: "velune_gateway", event = "gateway_availability_apply_failed", detail = %error);
                }
            }
        }
    }

    pub fn start(
        config: GatewayConfig,
        launch: RunnerLaunch,
        session: Option<SessionIdentity>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let RunnerLaunch {
            resolver,
            aliases,
            health,
            quotas,
            backends,
            observation:
                RunnerObservation {
                    analytics,
                    context,
                    telemetry: owner,
                },
        } = launch;
        if session.as_ref().is_some_and(|session| {
            session.namespace.trim().is_empty() || session.id.trim().is_empty()
        }) {
            return Err(Box::new(GatewayError(
                "session namespace and identity must be nonempty",
            )));
        }
        config.validate().map_err(GatewayError)?;
        let routes = Arc::new(RwLock::new(build_routes(&config, &aliases)?));
        let aliases = RwLock::new(aliases);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let mut random = [0u8; 32];
        getrandom::fill(&mut random).map_err(|_| GatewayError("gateway token"))?;
        let token = random
            .iter()
            .map(|value| format!("{value:02x}"))
            .collect::<String>();
        let client = HttpClient::new(Client::builder().connect_timeout(Duration::from_secs(15)))?;
        let mut epoch = [0u8; 8];
        getrandom::fill(&mut epoch).map_err(|_| GatewayError("gateway request identity"))?;
        let stopping = Arc::new(AtomicBool::new(false));
        let provider_epochs: BTreeMap<_, _> = config
            .providers
            .iter()
            .map(|provider| (provider.id.clone(), health.epoch(&config.id, &provider.id)))
            .collect();
        let backend_bindings = config
            .providers
            .iter()
            .filter(|provider| provider.execution_backend.is_cli())
            .map(|provider| {
                (
                    provider.id.clone(),
                    backends.register(&config.id, &provider.id, provider_epochs[&provider.id]),
                )
            })
            .collect();
        let telemetry = Arc::new(RwLock::new(TelemetryContext {
            owner,
            ..Default::default()
        }));
        let analytics_context = Arc::new(RwLock::new(context));
        let availability = Arc::new(Mutex::new(AvailabilityState {
            ignore_daily_for: None,
            active_turns: 0,
            failure: failure::TurnFailure::default(),
            current: config.clone(),
            pending: None,
        }));
        let state = Arc::new(Ingress {
            availability: availability.clone(),
            telemetry: telemetry.clone(),
            analytics_context: analytics_context.clone(),
            routes: routes.clone(),
            token: token.clone(),
            resolver,
            client,
            request_epoch: u64::from_le_bytes(epoch),
            next_request: AtomicU64::new(1),
            stopping: stopping.clone(),
            analytics,
            provider_epochs,
            backend_bindings,
            backends,
            gateway_id: config.id.clone(),
            health,
            quotas,
            session,
        });
        let (stop, stopped) = oneshot::channel();
        let dispatcher = tracing::dispatcher::get_default(Clone::clone);
        let parent = tracing::Span::current();
        let handle = thread::Builder::new().name("velune-ai-gateway".into()).spawn(move || {
            tracing::dispatcher::with_default(&dispatcher, || {
                let _entered = parent.enter();
                let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime, Err(_) => { tracing::error!(event="gateway_executor_failed"); return; }
                };
                runtime.block_on(async move {
                    let listener = match tokio::net::TcpListener::from_std(listener) { Ok(value)=>value,Err(_)=>return };
                    let router = ingress::router(state);
                    tracing::info!(event="gateway_started");
                    tokio::select! { result = axum::serve(listener,router) => { if result.is_err() { tracing::warn!(event="gateway_listener_failed"); } }, _ = stopped => {} }
                    tracing::info!(event="gateway_stopped");
                });
            });
        })?;
        Ok(Self {
            telemetry,
            analytics_context,
            availability,
            aliases,
            routes,
            endpoint: format!("http://127.0.0.1:{}/v1", address.port()),
            token,
            stopping,
            stop: Some(stop),
            handle: Some(handle),
        })
    }
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn token(&self) -> &str {
        &self.token
    }
}
impl Drop for Runner {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
