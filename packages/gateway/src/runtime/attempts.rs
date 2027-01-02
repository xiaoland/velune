use super::{
    TelemetryContext,
    credentials::{
        CredentialMaterial, CredentialRecovery, CredentialResolutionError, CredentialTarget,
        ResolvedCredential,
    },
    failover::{AttemptEnd, NextCandidate, PendingFailure, next_candidate, structured_quota_error},
    failure::FailureOrigin,
    ingress::Ingress,
    routes::RouteTarget,
    wire::{WireEvent, failure_response, retry_seconds, scheduling_failure, send_json},
};
use crate::{
    analytics::{AnalyticsContext, AnalyticsOutcome, SharedTracker, Tracker, now_ms},
    config::{ExecutionBackend, Protocol},
    observation::Observation,
    scheduling::{AdmissionReason, SchedulePermit, ScheduleUnavailable},
};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::mpsc;
use tracing::{Instrument, instrument::WithSubscriber};
use velune_ai::{
    DeliveryError, InvalidContract, NativeCompletion, NativeErrorKind, NativeEvent, NativeFailure,
    NativeOutput, NativeProvider, NativeRequest, NativeSink, NativeSuccess, Payload,
    http::{Header, ResponseMeta},
};
use velune_ai_provider::{
    NativeHttp,
    acp_cli::{AcpConfig, AcpProvider},
    claude_code::{ClaudeCode, ClaudeCodeConfig},
    translation::{IncomingRequest, PrepareError, PreparedRequest},
};

pub(super) struct Exchange {
    pub(super) request_id: String,
    pub(super) started_at_ms: i64,
    pub(super) analytics_context: AnalyticsContext,
    pub(super) generation: u64,
    pub(super) protocol: Protocol,
    pub(super) body: Value,
    pub(super) headers: Vec<Header>,
    pub(super) stream: bool,
}

pub(super) async fn dispatch(
    state: Arc<Ingress>,
    exchange: Exchange,
    candidates: Vec<RouteTarget>,
    sender: mpsc::Sender<WireEvent>,
    telemetry: TelemetryContext,
) {
    let mut last_failure = None;
    let mut dispatched_attempt: u32 = 0;
    let mut unavailable = ScheduleUnavailable {
        reason: AdmissionReason::BindingInvalidated,
        retry_after: None,
    };
    for target in &candidates {
        let permit = match state.health.acquire(
            &state.gateway_id,
            &state.candidate(target),
            state.quotas.as_ref(),
        ) {
            Ok(permit) => Arc::new(permit),
            Err(blocked) => {
                if target.continuation_required {
                    if dispatched_attempt == 0
                        && let Some(guard) = state.analytics(
                            exchange.request_id.clone(),
                            exchange.request_id.clone(),
                            1,
                            exchange.started_at_ms,
                            target,
                            &exchange.analytics_context,
                        )
                        && let Ok(mut tracker) = guard.tracker.lock()
                    {
                        tracker.headers(409);
                        tracker.finish(AnalyticsOutcome::Failed);
                    }
                    let headers = blocked
                        .retry_after
                        .into_iter()
                        .map(|delay| Header {
                            name: "retry-after".into(),
                            value: retry_seconds(delay).to_string(),
                        })
                        .collect();
                    tracing::warn!(
                        event = "gateway_request_rejected",
                        http_status = 409,
                        reason = blocked.message()
                    );
                    let failure = failure_response(
                        exchange.protocol,
                        Some(ResponseMeta {
                            status: 409,
                            headers,
                        }),
                        None,
                        409,
                        Some(blocked.message()),
                        FailureOrigin::Consequence,
                    );
                    let _ = sender.send(WireEvent::Failure(failure)).await;
                    return;
                }
                unavailable.merge(blocked);
                continue;
            }
        };
        dispatched_attempt = dispatched_attempt.saturating_add(1);
        let attempt = dispatched_attempt;
        let request_id = &exchange.request_id;
        let operation = telemetry.operation("gateway.attempt", velune_telemetry::SpanKind::Client);
        let dispatcher = operation
            .as_ref()
            .map(|op| op.dispatch())
            .unwrap_or_else(|| tracing::dispatcher::get_default(Clone::clone));
        let attempt_span = tracing::dispatcher::with_default(
            &dispatcher,
            || tracing::info_span!(parent: None, "gateway_attempt", request_id, attempt, operation_id = tracing::field::Empty),
        );
        let mut observation = Observation::new(
            "gateway_attempt_finished",
            attempt_span.clone(),
            state.stopping.clone(),
        )
        .with_telemetry(operation, telemetry.owner.clone());
        attempt_span.in_scope(|| {
            tracing::info!(
                event = "gateway_route_selected",
                provider_slot = target.provider_slot,
                model_slot = target.model_slot
            )
        });
        let (attempt_request_id, started_at_ms) = if attempt == 1 {
            (request_id.clone(), exchange.started_at_ms)
        } else {
            (format!("{request_id}/{attempt}"), now_ms())
        };
        let analytics = state.analytics(
            attempt_request_id,
            request_id.clone(),
            attempt,
            started_at_ms,
            target,
            &exchange.analytics_context,
        );
        let tracker = analytics
            .as_ref()
            .map(|guard| guard.tracker.clone())
            .unwrap_or_else(|| Tracker::new(target.protocol));
        let end = Attempt {
            permit: &permit,
            state: &state,
            target,
            tracker: &tracker,
            sender: &sender,
            observation: &mut observation,
            generation: exchange.generation,
        }
        .run(&exchange)
        .instrument(attempt_span.clone())
        .with_subscriber(dispatcher)
        .await;
        let (usage, ms) = tracker.lock().expect("owned tracker").sample();
        let completed = matches!(&end, AttemptEnd::Completed);
        if let Some(b) = target.budget.as_deref()
            && b.credits
                .as_ref()
                .is_some_and(|c| c.balance_cents.is_some())
            && (completed || usage.input.is_some() || usage.output.is_some())
        {
            state
                .quotas
                .record_usage(&target.provider_id, target.model.as_str(), b, usage);
        }
        if completed {
            let reason = if target.continuation_required {
                "continuation"
            } else if attempt > 1 {
                "failover"
            } else {
                &target.reason
            };
            permit.selected(&state.candidate(target), reason);
            if permit.refresh_after {
                state.quotas.refresh_quota(&target.provider_id);
            }
            permit.speed(&target.model_record_key, ms);
            if let Some(session) = &state.session {
                for (d, r) in target.path.iter().enumerate() {
                    if r.keeps_session() {
                        permit.bind_session(
                            &r.record_key,
                            state.candidate(target).member(d),
                            session,
                        )
                    }
                }
            }
        }
        drop(analytics);
        let failure = match end {
            AttemptEnd::Failed(failure) => failure,
            AttemptEnd::Completed => {
                state
                    .availability
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .failure
                    .recover(exchange.generation);
                return;
            }
            AttemptEnd::Settled => return,
        };
        match &failure.next {
            NextCandidate::Allowed { cooldown } => {
                if let Some(duration) = cooldown {
                    permit.cool(*duration);
                    unavailable.retry_after = Some(
                        unavailable
                            .retry_after
                            .map_or(*duration, |old| old.min(*duration)),
                    );
                }
                attempt_span.in_scope(|| {
                    tracing::info!(event = "gateway_failover", http_status = failure.status)
                });
                last_failure = Some(failure);
            }
            NextCandidate::Stop { cooldown } => {
                if let Some(duration) = cooldown {
                    permit.cool(*duration);
                }
                drop(observation);
                failure.send(&sender, exchange.protocol, None).await;
                return;
            }
        }
    }
    if let Some(failure) = last_failure {
        let candidates: Vec<_> = candidates
            .iter()
            .map(|target| state.candidate(target))
            .collect();
        let retry = unavailable.retry_after.and_then(|_| {
            state
                .health
                .next_retry(&state.gateway_id, &candidates, state.quotas.as_ref())
        });
        failure.send(&sender, exchange.protocol, retry).await;
    } else {
        if dispatched_attempt == 0
            && let Some(first) = candidates.first()
            && let Some(guard) = state.analytics(
                exchange.request_id.clone(),
                exchange.request_id.clone(),
                1,
                exchange.started_at_ms,
                first,
                &exchange.analytics_context,
            )
            && let Ok(mut tracker) = guard.tracker.lock()
        {
            tracker.headers(unavailable.status());
            tracker.finish(AnalyticsOutcome::Failed);
        }
        tracing::warn!(
            event = "gateway_scheduling_unavailable",
            http_status = unavailable.status(),
            reason = unavailable.reason.code()
        );
        let _ = sender
            .send(WireEvent::Failure(scheduling_failure(
                exchange.protocol,
                unavailable,
            )))
            .await;
    }
}

struct Attempt<'a> {
    permit: &'a Arc<SchedulePermit>,
    state: &'a Arc<Ingress>,
    target: &'a RouteTarget,
    tracker: &'a SharedTracker,
    sender: &'a mpsc::Sender<WireEvent>,
    observation: &'a mut Observation,
    generation: u64,
}

impl Attempt<'_> {
    fn track<T>(&self, record: impl FnOnce(&mut Tracker) -> T) -> T {
        record(&mut self.tracker.lock().expect("owned analytics tracker"))
    }

    fn cli(&self) -> bool {
        self.target.execution_backend.is_cli()
    }

    fn destination(&self) -> CredentialTarget {
        CredentialTarget {
            protocol: self.target.protocol,
            endpoint: self.target.endpoint.clone(),
            execution_backend: self.target.execution_backend.clone(),
            request_profile: self.target.request_profile,
        }
    }

    fn abandon(&mut self, reason: &'static str, status: u16, message: &'static str) -> AttemptEnd {
        self.track(|tracker| tracker.finish(AnalyticsOutcome::Failed));
        self.observation.finish(reason);
        AttemptEnd::Failed(PendingFailure::new(
            status,
            message,
            NextCandidate::Allowed { cooldown: None },
        ))
    }

    async fn run(mut self, exchange: &Exchange) -> AttemptEnd {
        self.observation
            .transport(if self.cli() { "cli" } else { "http" });
        tracing::info!(event = "gateway_attempt_started");
        let mut body = exchange.body.clone();
        if self.target.protocol != Protocol::Gemini || exchange.protocol != Protocol::Gemini {
            body["model"] = Value::String(self.target.model.as_str().to_owned());
        }
        let input = IncomingRequest {
            from: exchange.protocol,
            body,
            target_output_limit: self.target.max_output_tokens,
        };
        let prepared = match self.target.execution_backend {
            ExecutionBackend::Http => NativeHttp::prepare_request(input, self.target.protocol),
            ExecutionBackend::ClaudeCli { .. } => ClaudeCode::prepare_request(input),
            ExecutionBackend::AcpCli => AcpProvider::prepare_request(input),
        };
        let PreparedRequest {
            mut body,
            translation: plan,
            notes,
        } = match prepared {
            Ok(request) => request,
            Err(PrepareError::Unsupported { code, message }) => {
                return self.abandon(code, 422, message);
            }
            Err(PrepareError::Translation(error)) => {
                tracing::warn!(event = "gateway_translation_failed", field = error.field);
                return self.abandon("translation_failed", 400, error.request_message());
            }
        };
        if plan.is_some() {
            tracing::info!(
                event = "gateway_translation_prepared",
                source_protocol = ?exchange.protocol,
                target_protocol = ?self.target.protocol,
            );
        }
        for note in notes {
            tracing::info!(
                event = "gateway_translation_note", code = note.code,
                field = note.field, phase = "request", protocol = ?exchange.protocol
            );
        }
        if let Some(object) = body.as_object_mut() {
            for (key, value) in &self.target.request_parameters {
                object.insert(key.clone(), Value::String(value.clone()));
            }
            if self.target.protocol == Protocol::Gemini {
                object.remove("model");
                object.remove("stream");
            } else if exchange.protocol == Protocol::Gemini {
                object.insert("stream".into(), Value::Bool(exchange.stream));
            }
        }
        if self.state.analytics.is_some() {
            self.track(|tracker| tracker.measure_payload(&body, self.target.context_window));
        }
        let request = NativeRequest {
            model: self.target.model.clone(),
            body: Payload::new(body),
            headers: if plan.is_some() {
                crate::translation::upstream_headers(exchange.headers.clone(), self.target.protocol)
            } else {
                exchange.headers.clone()
            },
            stream: exchange.stream,
        };
        let Some(plan) = plan else {
            return self.execute(request).await;
        };
        let sender = self.sender.clone();
        let model = self.target.model.as_str().to_owned();
        let (upstream, receiver) = mpsc::channel(1);
        let native = async {
            let end = Attempt {
                sender: &upstream,
                ..self
            }
            .execute(request)
            .await;
            drop(upstream);
            end
        };
        let conversion = crate::translation::deliver(
            plan,
            exchange.protocol,
            model,
            exchange.stream,
            receiver,
            sender,
        );
        let (end, delivered) = tokio::join!(native, conversion);
        match end {
            AttemptEnd::Completed if !delivered => AttemptEnd::Settled,
            end => end,
        }
    }

    async fn execute(mut self, request: NativeRequest) -> AttemptEnd {
        let reference = self.target.reference.clone();
        let destination = self.destination();
        let resolver = self.state.resolver.clone();
        let credential = match resolver
            .resolve(reference.clone(), destination.clone())
            .await
        {
            Ok(credential) => credential,
            Err(error) => {
                tracing::warn!(event="gateway_credential_failed",kind=?error);
                return self.abandon(
                    "credential_failed",
                    503,
                    "认证资源不可用；请在认证设置中检查认证或重新导入来源。",
                );
            }
        };
        let recovery = credential.recovery.clone();
        let account = match &credential.material {
            CredentialMaterial::Http { account_id, .. } => account_id.clone(),
            CredentialMaterial::LocalSession { .. } | CredentialMaterial::AcpCli { .. } => None,
        };
        let Some(rejected_token) = credential
            .token()
            .map(str::to_owned)
            .filter(|_| !self.cli() && matches!(recovery, CredentialRecovery::Refreshable { .. }))
        else {
            return self.send(request, credential).await;
        };
        let result = self.send(request.clone(), credential).await;
        if !rejected_authentication(&result) {
            return result;
        }
        tracing::info!(event = "gateway_credential_recovery");
        let recovered = resolver
            .refresh(
                reference.clone(),
                destination.clone(),
                rejected_token.clone(),
            )
            .await;
        let credential = match recovered {
            Ok(credential)
                if credential.recovery == recovery
                    && matches!(&credential.material, CredentialMaterial::Http { account_id, .. } if account_id == &account) =>
            {
                credential
            }
            Err(CredentialResolutionError::AuthenticationExpired) => {
                resolver
                    .invalidate(reference, destination, rejected_token)
                    .await;
                return allow_auth_failover(result);
            }
            _ => return allow_auth_failover(result),
        };
        let rejected_token = credential
            .token()
            .expect("recovered HTTP credential")
            .to_owned();
        let result = self.send(request, credential).await;
        if rejected_authentication(&result) {
            resolver
                .invalidate(reference, destination, rejected_token)
                .await;
            return allow_auth_failover(result);
        }
        result
    }

    async fn send(&mut self, request: NativeRequest, credential: ResolvedCredential) -> AttemptEnd {
        let provider = &self.target.provider_id;
        if self.state.health.epoch(&self.state.gateway_id, provider)
            != self.state.provider_epochs[provider]
        {
            return self.abandon(
                "credential_stale",
                503,
                "provider credentials changed while resolving; prepare a new Runner",
            );
        }
        self.track(Tracker::begin);
        let Ok(adapter) = self.adapter(credential) else {
            return self.abandon(
                "configuration_failed",
                502,
                "provider configuration is invalid",
            );
        };
        let sent = Arc::new(AtomicBool::new(false));
        let completion = adapter
            .send(
                request,
                sink(
                    self.sender.clone(),
                    self.tracker.clone(),
                    sent.clone(),
                    self.permit.clone(),
                ),
            )
            .await;
        self.settle(completion, sent.load(Ordering::Acquire)).await
    }

    fn adapter(
        &self,
        credential: ResolvedCredential,
    ) -> Result<Box<dyn NativeProvider>, InvalidContract> {
        Ok(match &self.target.execution_backend {
            ExecutionBackend::Http => Box::new(NativeHttp::new(
                self.target.config.clone().expect("validated HTTP target"),
                self.state.client.clone(),
                credential,
            )?),
            ExecutionBackend::ClaudeCli { binary } => {
                let CredentialMaterial::LocalSession {
                    config_dir,
                    cache_scope,
                } = credential.material
                else {
                    return Err(InvalidContract(
                        "Claude CLI requires a local session source",
                    ));
                };
                Box::new(ClaudeCode::new(
                    self.state.backends.claude_code.clone(),
                    ClaudeCodeConfig {
                        executable: binary.into(),
                        config_dir: config_dir.map(Into::into),
                        session: self.state.backend_session(),
                        binding: self.state.backend_bindings[&self.target.provider_id].clone(),
                        cache_scope: cache_scope.map(|scope| {
                            serde_json::to_string(&(&self.target.provider_id, scope))
                                .expect("Claude bridge cache scope")
                        }),
                    },
                )?)
            }
            ExecutionBackend::AcpCli => {
                let CredentialMaterial::AcpCli { launch } = credential.material else {
                    return Err(InvalidContract("ACP CLI requires an execution target"));
                };
                Box::new(AcpProvider::new(
                    self.state.backends.acp_cli.clone(),
                    AcpConfig {
                        launch,
                        session: self.state.backend_session(),
                        binding: self.state.backend_bindings[&self.target.provider_id].clone(),
                    },
                )?)
            }
        })
    }

    async fn settle(&mut self, completion: NativeCompletion, headers_sent: bool) -> AttemptEnd {
        let cancelled =
            matches!(&completion, Err(failure) if failure.kind == NativeErrorKind::Cancelled);
        self.track(|tracker| {
            tracker.finish(match &completion {
                Ok(_) => AnalyticsOutcome::Completed,
                Err(_) if cancelled => AnalyticsOutcome::Cancelled,
                Err(_) => AnalyticsOutcome::Failed,
            })
        });
        let status = match &completion {
            Ok(success) => Some(match &success.output {
                NativeOutput::Json(body) => body.meta.status,
                NativeOutput::Stream(meta) => meta.status,
            }),
            Err(failure) => failure.response.as_ref().map(|meta| meta.status),
        };
        if let Some(status) = status {
            self.observation.http_response(status);
        }
        self.observation.finish(match &completion {
            Ok(_) => "transport_completed",
            Err(_) if cancelled => "downstream_closed",
            Err(_) => "upstream_failed",
        });
        match completion {
            Ok(NativeSuccess { output, completed }) => {
                if let NativeOutput::Json(body) = output {
                    self.permit.responded(body.meta.status);
                    tracing::info!(
                        event = "gateway_upstream_headers",
                        http_status = body.meta.status
                    );
                    self.track(|tracker| tracker.json(body.meta.status, body.body.get()));
                    if !send_json(self.sender, body).await {
                        self.track(|tracker| tracker.finish(AnalyticsOutcome::Cancelled));
                        self.observation.finish("downstream_closed");
                        return AttemptEnd::Settled;
                    }
                }
                if completed || self.track(|tracker| tracker.completed()) {
                    AttemptEnd::Completed
                } else {
                    AttemptEnd::Settled
                }
            }
            Err(failure) => self.failed(failure, headers_sent).await,
        }
    }

    async fn failed(&mut self, failure: NativeFailure, headers_sent: bool) -> AttemptEnd {
        use NativeErrorKind as Kind;
        let kind = failure.kind;
        if kind == Kind::Timeout {
            self.track(Tracker::mark_timeout);
        }
        let status = failure.response.as_ref().map(|meta| meta.status);
        if kind == Kind::Cancelled {
            tracing::info!(event = "gateway_dispatch_canceled");
        } else {
            let protocol = match self.target.protocol {
                Protocol::ChatCompletions => "chat_completions",
                Protocol::Responses => "responses",
                Protocol::Messages => "messages",
                Protocol::Gemini => "gemini_generate_content",
            };
            tracing::warn!(
                event = "gateway_dispatch_failed",
                protocol,
                kind = ?kind,
                http_status = status,
                response_started = headers_sent,
                submitted = failure.submitted,
            );
        }
        self.track(|tracker| match (&failure.body, status) {
            (Some(body), _) => tracker.json(status.unwrap_or(502), body.get()),
            (None, Some(status)) => tracker.headers(status),
            (None, None) => {}
        });
        if let Some(status) = status {
            tracing::info!(event = "gateway_upstream_headers", http_status = status);
        }
        if kind == Kind::QuotaExhausted {
            self.state.quotas.refresh_quota(&self.target.provider_id);
        }
        if headers_sent {
            if kind != Kind::Cancelled {
                super::failure::record_stream_failure(self.state, self.generation, &failure);
            }
            let _ = self.sender.send(WireEvent::Failed).await;
            return AttemptEnd::Settled;
        }
        let unreachable = matches!(kind, Kind::Transport | Kind::Timeout);
        let cli = self.cli();
        let next = if !failure.submitted
            && (kind == Kind::Unsupported || (cli && kind == Kind::ProviderFailure))
        {
            // The member rejected the request shape or failed to prepare its
            // CLI. No prompt was sent. Auth and input errors remain terminal.
            NextCandidate::Allowed { cooldown: None }
        } else if kind == Kind::Permission && status != Some(403) {
            NextCandidate::Stop { cooldown: None }
        } else {
            next_candidate(
                matches!(
                    kind,
                    Kind::RateLimited | Kind::QuotaExhausted | Kind::Overloaded
                ) || (status == Some(402)
                    && structured_quota_error(failure.body.as_ref().map(Payload::get))),
                kind == Kind::Cancelled,
                unreachable
                    || (!cli
                        && kind == Kind::ProviderFailure
                        && failure.submitted
                        && failure.response.is_none()),
                status,
                failure.response.as_ref().map_or(&[], |meta| &meta.headers),
            )
        };
        let next = if cli && failure.submitted {
            NextCandidate::Stop {
                cooldown: next.cooldown(),
            }
        } else {
            next
        };
        AttemptEnd::Failed(PendingFailure {
            status: match kind {
                Kind::InvalidInput => 400,
                Kind::Unsupported => 422,
                Kind::Authentication => 401,
                Kind::Permission => 403,
                Kind::RateLimited | Kind::QuotaExhausted => 429,
                Kind::Timeout => 504,
                _ => 502,
            },
            meta: failure.response,
            body: failure.body,
            message: match kind {
                Kind::Unsupported => Some("selected provider does not support this request"),
                Kind::InvalidInput => None,
                Kind::Permission => Some("provider denied permission"),
                Kind::Authentication => Some("provider authentication failed"),
                Kind::RateLimited => Some("provider rate limit reached"),
                Kind::QuotaExhausted => Some("provider quota exhausted"),
                Kind::Timeout => Some("provider request timed out"),
                _ => None,
            },
            next,
            authentication: kind == Kind::Authentication,
        })
    }
}

fn rejected_authentication(result: &AttemptEnd) -> bool {
    matches!(result, AttemptEnd::Failed(failure) if failure.authentication)
}

fn allow_auth_failover(mut result: AttemptEnd) -> AttemptEnd {
    if let AttemptEnd::Failed(failure) = &mut result {
        failure.next = NextCandidate::Allowed { cooldown: None };
    }
    result
}

fn sink(
    sender: mpsc::Sender<WireEvent>,
    tracker: SharedTracker,
    sent: Arc<AtomicBool>,
    permit: Arc<SchedulePermit>,
) -> NativeSink {
    Box::new(move |event| {
        let sender = sender.clone();
        let tracker = tracker.clone();
        let sent = sent.clone();
        let permit = permit.clone();
        Box::pin(async move {
            let event = match event {
                NativeEvent::Headers(meta) => {
                    permit.responded(meta.status);
                    tracker
                        .lock()
                        .expect("owned analytics tracker")
                        .headers(meta.status);
                    tracing::info!(
                        event = "gateway_upstream_headers",
                        http_status = meta.status
                    );
                    sent.store(true, Ordering::Release);
                    WireEvent::Headers(meta)
                }
                NativeEvent::Body(bytes) => {
                    tracker
                        .lock()
                        .expect("owned analytics tracker")
                        .chunk(bytes.get());
                    WireEvent::Body(bytes.into_inner())
                }
            };
            sender.send(event).await.map_err(|_| DeliveryError::Closed)
        })
    })
}
