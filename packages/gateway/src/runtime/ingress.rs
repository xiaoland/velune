use super::{
    ExecutionBackends, TelemetryContext,
    attempts::{Exchange, dispatch},
    credentials::CredentialResolver,
    failure::{FailureOrigin, GatewayFailure},
    routes::{Route, RouteTarget},
    wire::{
        DispatchGuard, WireEvent, error_response, forward_headers, rejected, response,
        scheduling_rejected,
    },
};
use crate::{
    analytics::{
        AnalyticsContext, AnalyticsOutcome, AnalyticsRecord, RequestAnalytics, SharedAnalyticsSink,
        TokenUsage, now_ms,
    },
    config::{GEMINI_STATE_FIELDS, Protocol, RESPONSES_STATE_FIELDS},
    observation::Observation,
    scheduling::{
        AdmissionReason, Candidate, QuotaSource, ScheduleUnavailable, SchedulingState,
        SessionIdentity,
    },
};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Path, State},
    http::{Request, Response, StatusCode},
    routing::post,
};
use futures_util::stream;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc;
use tracing::{Instrument, instrument::WithSubscriber};
use velune_ai_provider::HttpClient;

mod continuation;

const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) struct Ingress {
    pub(super) availability: Arc<std::sync::Mutex<super::AvailabilityState>>,
    pub(super) telemetry: Arc<RwLock<TelemetryContext>>,
    pub(super) analytics_context: Arc<RwLock<AnalyticsContext>>,
    pub(super) routes: Arc<RwLock<BTreeMap<String, Route>>>,
    pub(super) token: String,
    pub(super) resolver: Arc<dyn CredentialResolver>,
    pub(super) client: HttpClient,
    pub(super) request_epoch: u64,
    pub(super) next_request: AtomicU64,
    pub(super) stopping: Arc<AtomicBool>,
    pub(super) analytics: Option<SharedAnalyticsSink>,
    pub(super) health: SchedulingState,
    pub(super) gateway_id: String,
    pub(super) provider_epochs: BTreeMap<String, u64>,
    pub(super) quotas: Arc<dyn QuotaSource>,
    pub(super) session: Option<SessionIdentity>,
    pub(super) backends: ExecutionBackends,
    pub(super) backend_bindings: BTreeMap<String, String>,
}

pub(super) fn router(state: Arc<Ingress>) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(chat))
        .route("/v1/responses", post(responses))
        .route("/v1/messages", post(messages))
        .route("/v1beta/models/{*operation}", post(gemini))
        .with_state(state)
}

enum Operation {
    Body(Protocol),
    Gemini { model: String, stream: bool },
}

impl Operation {
    fn protocol(&self) -> Protocol {
        match self {
            Self::Body(protocol) => *protocol,
            Self::Gemini { .. } => Protocol::Gemini,
        }
    }
}

async fn chat(State(state): State<Arc<Ingress>>, request: Request<Body>) -> Response<Body> {
    ingress(state, request, Operation::Body(Protocol::ChatCompletions)).await
}
async fn messages(State(state): State<Arc<Ingress>>, request: Request<Body>) -> Response<Body> {
    ingress(state, request, Operation::Body(Protocol::Messages)).await
}
async fn responses(State(state): State<Arc<Ingress>>, request: Request<Body>) -> Response<Body> {
    ingress(state, request, Operation::Body(Protocol::Responses)).await
}

async fn gemini(
    State(state): State<Arc<Ingress>>,
    Path(operation): Path<String>,
    request: Request<Body>,
) -> Response<Body> {
    let Some((model, method)) = operation.rsplit_once(':') else {
        return error_response(
            Protocol::Gemini,
            StatusCode::NOT_FOUND,
            "unknown Gemini operation",
        );
    };
    let stream = match method {
        "generateContent" => false,
        "streamGenerateContent" => true,
        _ => {
            return error_response(
                Protocol::Gemini,
                StatusCode::NOT_FOUND,
                "unknown Gemini operation",
            );
        }
    };
    let mut formats = request
        .uri()
        .query()
        .into_iter()
        .flat_map(|query| query.split('&'))
        .filter_map(|pair| pair.strip_prefix("alt="));
    let expected = if stream { "sse" } else { "json" };
    if formats.next().is_some_and(|format| format != expected) || formats.next().is_some() {
        return error_response(
            Protocol::Gemini,
            StatusCode::BAD_REQUEST,
            "unsupported Gemini response format",
        );
    }
    ingress(
        state,
        request,
        Operation::Gemini {
            model: model.into(),
            stream,
        },
    )
    .await
}

fn authorized(state: &Ingress, request: &Request<Body>, protocol: Protocol) -> bool {
    let bearer_valid = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        == Some(format!("Bearer {}", state.token).as_str());
    let key_header = match protocol {
        Protocol::Messages => Some("x-api-key"),
        Protocol::Gemini => Some("x-goog-api-key"),
        _ => None,
    };
    let key_valid = key_header
        .and_then(|name| request.headers().get(name))
        .and_then(|v| v.to_str().ok())
        == Some(state.token.as_str());
    bearer_valid || key_valid
}

async fn ingress(
    state: Arc<Ingress>,
    request: Request<Body>,
    operation: Operation,
) -> Response<Body> {
    let authorized = authorized(&state, &request, operation.protocol());
    let request_id = format!(
        "{:x}-{:x}",
        state.request_epoch,
        state.next_request.fetch_add(1, Ordering::Relaxed)
    );
    let protocol_name = match operation.protocol() {
        Protocol::ChatCompletions => "chat_completions_v1",
        Protocol::Responses => "responses_v1",
        Protocol::Messages => "messages_v1",
        Protocol::Gemini => "gemini_generate_content",
    };
    let mut telemetry = state
        .telemetry
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // Capture at ingress, before awaiting the body. A slow request cannot
    // acquire the next turn's exception or lose its own during failover.
    let (ignore_daily_for, generation) = {
        let availability = state.availability.lock().unwrap_or_else(|e| e.into_inner());
        (
            availability.ignore_daily_for.clone(),
            if availability.active_turns == 1 && authorized {
                availability.failure.generation
            } else {
                0
            },
        )
    };
    let analytics_context = state
        .analytics_context
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // Requests from background work share the endpoint without a turn identity.
    let generation = if analytics_context.correlation_gap.is_some() {
        0
    } else {
        generation
    };
    let telemetry_operation =
        telemetry.operation("gateway.request", velune_telemetry::SpanKind::Server);
    let dispatcher = telemetry_operation
        .as_ref()
        .map(|op| op.dispatch())
        .unwrap_or_else(|| tracing::dispatcher::get_default(Clone::clone));
    let span = tracing::dispatcher::with_default(
        &dispatcher,
        || tracing::info_span!(parent: None, "gateway_request", request_id, operation_id = tracing::field::Empty, protocol = protocol_name, stream = tracing::field::Empty),
    );
    telemetry.parent = telemetry_operation.as_ref().and_then(|op| op.carrier());
    telemetry.parent_revision = telemetry_operation.as_ref().and_then(|op| op.revision());
    let observation = Observation::new(
        "gateway_request_finished",
        span.clone(),
        state.stopping.clone(),
    )
    .with_telemetry(telemetry_operation, telemetry.owner.clone());
    let started_at_ms = now_ms();
    let mut response = ingress_observed(
        state.clone(),
        request_id,
        started_at_ms,
        request,
        operation,
        observation,
        telemetry,
        analytics_context,
        ignore_daily_for,
        generation,
        authorized,
    )
    .instrument(span.clone())
    .with_subscriber(dispatcher.clone())
    .await;
    if let Some(cause) = response.extensions_mut().remove::<GatewayFailure>() {
        tracing::dispatcher::with_default(&dispatcher, || span.in_scope(|| cause.log()));
        state
            .availability
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .failure
            .record(generation, cause);
    }
    response
}

struct Admission<'a> {
    state: &'a Ingress,
    request_id: &'a str,
    started_at_ms: i64,
    protocol: Protocol,
    analytics_context: &'a AnalyticsContext,
}
impl Admission<'_> {
    fn reject(
        &self,
        observation: Observation,
        status: StatusCode,
        message: &str,
        target: Option<&RouteTarget>,
    ) -> Response<Body> {
        self.record(status, target);
        rejected(
            observation,
            self.protocol,
            status,
            message,
            FailureOrigin::Gateway,
        )
    }
    fn reject_scheduling(
        &self,
        observation: Observation,
        unavailable: ScheduleUnavailable,
        target: Option<&RouteTarget>,
    ) -> Response<Body> {
        let response = scheduling_rejected(observation, self.protocol, unavailable);
        self.record(response.status(), target);
        response
    }
    fn record(&self, status: StatusCode, target: Option<&RouteTarget>) {
        let Some(sink) = &self.state.analytics else {
            return;
        };
        let terminal_at_ms = now_ms();
        sink.record(AnalyticsRecord {
            request_id: self.request_id.to_owned(),
            root_request_id: self.request_id.to_owned(),
            attempt_index: 1,
            runtime_id: self.analytics_context.runtime_id.clone(),
            runtime_name: self.analytics_context.runtime_name.clone(),
            runtime_kind: self.analytics_context.runtime_kind.clone(),
            conversation_id: self.analytics_context.conversation_id.clone(),
            turn_id: self.analytics_context.turn_id.clone(),
            execution_location: self.analytics_context.execution_location.clone(),
            correlation_gap: self.analytics_context.correlation_gap.clone(),
            project_id: Some(
                self.analytics_context
                    .project_id
                    .clone()
                    .unwrap_or_default(),
            ),
            provider_id: target.map_or_else(String::new, |target| target.provider_id.clone()),
            provider_name: target.map_or_else(String::new, |target| target.provider_name.clone()),
            model_record_key: target
                .map_or_else(String::new, |target| target.model_record_key.clone()),
            provider_model_id: target
                .map_or_else(String::new, |target| target.model.as_str().to_owned()),
            protocol: target.map_or(self.protocol, |target| target.protocol),
            started_at_ms: self.started_at_ms,
            terminal_at_ms,
            elapsed_ms: u64::try_from(terminal_at_ms.saturating_sub(self.started_at_ms))
                .unwrap_or(0),
            first_output_ms: None,
            terminal_elapsed_ms: None,
            status: Some(status.as_u16()),
            outcome: AnalyticsOutcome::Rejected,
            usage: TokenUsage::default(),
            usage_reported: false,
            usage_complete: false,
            prompt: None,
            payload_bytes: None,
            timed_out: Some(false),
        });
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "One ingress observation carries request identity, timing, and transport into dispatch"
)]
async fn ingress_observed(
    state: Arc<Ingress>,
    request_id: String,
    started_at_ms: i64,
    request: Request<Body>,
    operation: Operation,
    observation: Observation,
    telemetry: TelemetryContext,
    analytics_context: AnalyticsContext,
    ignore_daily_for: Option<String>,
    generation: u64,
    authorized: bool,
) -> Response<Body> {
    tracing::info!(event = "gateway_request_received");
    let protocol = operation.protocol();
    if !authorized {
        return rejected(
            observation,
            protocol,
            StatusCode::UNAUTHORIZED,
            "gateway authentication failed",
            FailureOrigin::Gateway,
        );
    }
    let admission = Admission {
        state: &state,
        request_id: &request_id,
        started_at_ms,
        protocol,
        analytics_context: &analytics_context,
    };
    let (parts, body) = request.into_parts();
    let headers = forward_headers(&parts.headers);
    let bytes = match tokio::time::timeout(REQUEST_READ_TIMEOUT, to_bytes(body, usize::MAX)).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(error)) => {
            tracing::warn!(
                event = "gateway_request_body_rejected",
                reason = "read_failed",
                read_error = %error,
            );
            return admission.reject(
                observation,
                StatusCode::BAD_REQUEST,
                "gateway request body read failed",
                None,
            );
        }
        Err(_) => {
            tracing::warn!(
                event = "gateway_request_body_rejected",
                reason = "read_deadline",
            );
            return admission.reject(
                observation,
                StatusCode::REQUEST_TIMEOUT,
                "gateway request body deadline",
                None,
            );
        }
    };
    let body: Value = match serde_json::from_slice(&bytes) {
        Ok(Value::Object(value)) => Value::Object(value),
        Ok(_) => {
            tracing::warn!(
                event = "gateway_request_body_rejected",
                reason = "not_an_object",
                body_bytes = bytes.len(),
                opens_with_brace = bytes.first() == Some(&b'{'),
            );
            return admission.reject(
                observation,
                StatusCode::BAD_REQUEST,
                "gateway requires a JSON object",
                None,
            );
        }
        Err(error) => {
            tracing::warn!(
                event = "gateway_request_body_rejected",
                reason = "invalid_json",
                body_bytes = bytes.len(),
                opens_with_brace = bytes.first() == Some(&b'{'),
                parse_error = %error,
            );
            return admission.reject(
                observation,
                StatusCode::BAD_REQUEST,
                "gateway requires a JSON object",
                None,
            );
        }
    };
    let model = match &operation {
        Operation::Body(_) => body["model"].as_str(),
        Operation::Gemini { model, .. } => Some(model.as_str()),
    };
    let Some(model) = model else {
        return admission.reject(
            observation,
            StatusCode::BAD_REQUEST,
            "gateway model is required",
            None,
        );
    };
    let route = match state.routes.read() {
        Ok(routes) => routes.get(model).cloned(),
        Err(_) => {
            return admission.reject(
                observation,
                StatusCode::INTERNAL_SERVER_ERROR,
                "gateway alias state unavailable",
                None,
            );
        }
    };
    let Some(route) = route else {
        return admission.reject(
            observation,
            StatusCode::BAD_REQUEST,
            "gateway model route is missing",
            None,
        );
    };
    if route[0].aggregate && has_upstream_state(&body) {
        return admission.reject(
            observation,
            StatusCode::BAD_REQUEST,
            "model routes require full history; previous_response_id and conversation are unsupported",
            Some(&route[0]),
        );
    }
    if protocol == Protocol::Gemini
        && (route[0].aggregate || route[0].protocol != Protocol::Gemini)
        && has_upstream_fields(&body, &GEMINI_STATE_FIELDS)
    {
        return admission.reject(
            observation,
            StatusCode::BAD_REQUEST,
            "Gemini cachedContent and continuationToken require a directly selected Gemini model",
            Some(&route[0]),
        );
    }
    let mut route = match state.continuation_route(&route, protocol, &body) {
        Ok(restricted) => restricted.unwrap_or(route),
        Err(message) => {
            admission.record(StatusCode::CONFLICT, Some(&route[0]));
            return rejected(
                observation,
                protocol,
                StatusCode::CONFLICT,
                message,
                FailureOrigin::Consequence,
            );
        }
    };
    if ignore_daily_for.as_deref() == Some(route[0].route_key.as_str()) {
        for target in Arc::make_mut(&mut route) {
            for limit in &mut target.quota_limits {
                limit.daily_percent = None;
            }
        }
    }
    let stream = match operation {
        Operation::Gemini { stream, .. } => stream,
        Operation::Body(_) => match body.get("stream") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => {
                return admission.reject(
                    observation,
                    StatusCode::BAD_REQUEST,
                    "stream must be a boolean",
                    Some(&route[0]),
                );
            }
        },
    };
    tracing::Span::current().record("stream", stream);
    let quota_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let candidates = loop {
        match state.candidates(&route) {
            Ok(candidates) => break candidates,
            Err(unavailable)
                if unavailable.reason == AdmissionReason::QuotaPending
                    && tokio::time::Instant::now() < quota_deadline
                    && !state.stopping.load(Ordering::Acquire) =>
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(unavailable) => {
                return admission.reject_scheduling(observation, unavailable, Some(&route[0]));
            }
        }
    };
    let (sender, mut receiver) = mpsc::channel(1);
    let request_span = tracing::Span::current();
    let dispatcher = tracing::dispatcher::get_default(Clone::clone);
    let dispatch_state = state.clone();
    let task = tokio::spawn(async move {
        let exchange = Exchange {
            request_id,
            started_at_ms,
            analytics_context,
            generation,
            protocol,
            body,
            headers,
            stream,
        };
        dispatch(dispatch_state, exchange, candidates, sender, telemetry)
            .instrument(request_span)
            .with_subscriber(dispatcher)
            .await;
    });
    let mut guard = DispatchGuard { task, observation };
    let meta = match receiver.recv().await {
        Some(WireEvent::Headers(meta)) => meta,
        Some(WireEvent::Failure(failure)) => {
            guard.observation.http_response(failure.wire.meta.status);
            guard.observation.finish("transport_completed");
            return failure.into_response();
        }
        _ => {
            guard.observation.http_response(502);
            guard.observation.finish("upstream_unavailable");
            return error_response(
                protocol,
                StatusCode::BAD_GATEWAY,
                "upstream ended before response headers",
            );
        }
    };
    guard.observation.http_response(meta.status);
    tracing::info!(event = "gateway_response_ready", http_status = meta.status);
    let body_stream = stream::unfold((receiver, guard), |(mut receiver, mut guard)| async move {
        let Some(next) = receiver.recv().await else {
            guard.observation.finish("transport_completed");
            return None;
        };
        let item = match next {
            WireEvent::Body(bytes) => Ok(Bytes::from(bytes)),
            WireEvent::Failed | WireEvent::Headers(_) | WireEvent::Failure(_) => {
                guard.observation.finish("upstream_failed");
                Err(std::io::Error::other("upstream response interrupted"))
            }
        };
        Some((item, (receiver, guard)))
    });
    response(meta, Body::from_stream(body_stream))
}

fn has_upstream_state(body: &Value) -> bool {
    has_upstream_fields(body, &RESPONSES_STATE_FIELDS)
}

fn has_upstream_fields(body: &Value, fields: &[&str]) -> bool {
    fields
        .iter()
        .any(|field| body.get(*field).is_some_and(|value| !value.is_null()))
}

impl Ingress {
    pub(super) fn candidate<'a>(&self, target: &'a RouteTarget) -> Candidate<'a> {
        Candidate {
            provider: &target.provider_id,
            model: &target.model_record_key,
            model_id: target.model.as_str(),
            epoch: self.provider_epochs[&target.provider_id],
            limits: &target.quota_limits,
            path: &target.path,
            budget: target.budget.as_deref(),
        }
    }
    pub(super) fn candidates(
        &self,
        route: &Route,
    ) -> Result<Vec<RouteTarget>, ScheduleUnavailable> {
        let first = &route[0];
        if first.continuation_required {
            return Ok(route.to_vec());
        }
        let candidates: Vec<_> = route.iter().map(|target| self.candidate(target)).collect();
        let plan = self.health.plan(
            &self.gateway_id,
            self.session.as_ref(),
            &candidates,
            self.quotas.as_ref(),
            true,
        );
        if plan.order.is_empty() {
            return Err(plan.error);
        }
        let selected = plan
            .order
            .into_iter()
            .map(|i| {
                let mut target = route[i].clone();
                target.reason = plan.decisions[i].reason.clone();
                target
            })
            .collect();
        Ok(selected)
    }
    pub(super) fn analytics(
        &self,
        request_id: String,
        root_request_id: String,
        attempt_index: u32,
        started_at_ms: i64,
        target: &RouteTarget,
        context: &AnalyticsContext,
    ) -> Option<RequestAnalytics> {
        self.analytics.clone().map(|sink| {
            RequestAnalytics::new(
                sink,
                AnalyticsRecord {
                    request_id,
                    root_request_id,
                    attempt_index,
                    runtime_id: context.runtime_id.clone(),
                    runtime_name: context.runtime_name.clone(),
                    runtime_kind: context.runtime_kind.clone(),
                    conversation_id: context.conversation_id.clone(),
                    turn_id: context.turn_id.clone(),
                    execution_location: context.execution_location.clone(),
                    correlation_gap: context.correlation_gap.clone(),
                    project_id: Some(context.project_id.clone().unwrap_or_default()),
                    provider_id: target.provider_id.clone(),
                    provider_name: target.provider_name.clone(),
                    model_record_key: target.model_record_key.clone(),
                    provider_model_id: target.model.as_str().to_owned(),
                    protocol: target.protocol,
                    started_at_ms,
                    terminal_at_ms: started_at_ms,
                    elapsed_ms: 0,
                    first_output_ms: None,
                    terminal_elapsed_ms: None,
                    status: None,
                    outcome: AnalyticsOutcome::Cancelled,
                    usage: TokenUsage::default(),
                    usage_reported: false,
                    usage_complete: false,
                    prompt: None,
                    payload_bytes: None,
                    timed_out: Some(false),
                },
                self.stopping.clone(),
            )
        })
    }
}
