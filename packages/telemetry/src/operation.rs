use crate::mcp::{McpErrorCode, McpErrorStage, McpFeedback, McpFields};
use crate::{ClientTelemetry, SpanKind, TraceCarrier, config, sdk::Generation};
use opentelemetry::{KeyValue, trace::TraceContextExt};
use std::{sync::Arc, time::Instant};
use tracing_opentelemetry::OpenTelemetrySpanExt;

pub struct Operation {
    mcp: Option<McpFields>,
    span: tracing::Span,
    dispatch: tracing::Dispatch,
    generation: Option<Arc<Generation>>,
    summaries: Arc<crate::operation_summary::Summaries>,
    operation: &'static str,
    pub operation_id: String,
    started: Instant,
    completed: bool,
    measured: bool,
    request_id: Option<String>,
    conversation_id_sha256: Option<String>,
    runtime_id: Option<String>,
    http_status: Option<u16>,
    transport: Option<&'static str>,
    failure_class: Option<crate::FailureClass>,
    started_event: bool,
    gap: Option<CorrelationGap>,
    carrier: Option<TraceCarrier>,
}
impl Operation {
    pub fn run<T>(&self, body: impl FnOnce() -> T) -> T {
        tracing::dispatcher::with_default(&self.dispatch, || self.span.in_scope(body))
    }
    pub fn carrier(&self) -> Option<TraceCarrier> {
        self.carrier.clone()
    }
    pub fn revision(&self) -> Option<u64> {
        self.generation.as_ref().map(|g| g.revision)
    }
    pub fn dispatch(&self) -> tracing::Dispatch {
        self.dispatch.clone()
    }
    pub fn correlation_gap(&mut self, gap: CorrelationGap) {
        self.gap = Some(gap);
        self.span.record("velune.correlation.gap", gap.as_str());
    }
    pub fn failure_class(&mut self, class: crate::FailureClass) {
        self.failure_class = Some(class);
    }
    pub fn http_response(&mut self, status: u16) {
        if (100..=599).contains(&status) {
            self.http_status = Some(status);
            self.span
                .record("http.response.status_code", i64::from(status));
        }
    }
    pub fn gateway_transport(&mut self, transport: &'static str) {
        assert!(matches!(transport, "http" | "cli"));
        self.transport = Some(transport);
        self.span.record("velune.gateway.transport", transport);
    }
    pub fn retain_identity_from(&mut self, original: &Self) {
        self.operation = original.operation;
        self.operation_id = original.operation_id.clone();
        self.started = original.started;
        self.started_event = original.started_event;
        self.request_id = original.request_id.clone();
        self.conversation_id_sha256 = original.conversation_id_sha256.clone();
        self.runtime_id = original.runtime_id.clone();
        self.failure_class = original.failure_class;
        self.measured = false;
        self.span.record("velune.operation", self.operation);
        self.span.record("velune.operation.id", &self.operation_id);
        if let Some(id) = &self.request_id {
            self.span.record("velune.request.id", id);
        }
        if let Some(status) = original.http_status {
            self.http_response(status);
        }
        if let Some(transport) = original.transport {
            self.gateway_transport(transport);
        }
    }
    pub fn session_identity(&mut self, conversation_id: Option<&str>, runtime_id: Option<&str>) {
        self.conversation_id_sha256 = conversation_id
            .filter(|id| !id.is_empty())
            .map(crate::diagnostic_id);
        self.runtime_id = runtime_id.filter(|id| !id.is_empty()).map(str::to_owned);
        if let Some(id) = &self.conversation_id_sha256 {
            self.span.record("logical_conversation_id_sha256", id);
        }
        if let Some(id) = &self.runtime_id {
            self.span.record("runtime_id", id);
        }
    }

    pub fn execution_started(&mut self) {
        if self.started_event || self.completed {
            return;
        }
        self.started_event = true;
        self.run(|| {
            tracing::event!(name: "velune.execution.turn.started", target: "velune_telemetry", tracing::Level::INFO,
            velune.event.name = "velune.execution.turn.started",
            velune.operation = self.operation, velune.operation.id = self.operation_id,
            velune.request.id = self.request_id.as_deref(),
            logical_conversation_id_sha256 = self.conversation_id_sha256.as_deref(), runtime_id = self.runtime_id.as_deref(), item_count = 1u64)
        });
    }
    pub fn execution_finished(&mut self, outcome: Outcome) {
        self.finish(outcome, true, true);
    }
    pub fn request_identity(&mut self, incarnation: &str, client: &str, sequence: u64) {
        if [incarnation, client]
            .iter()
            .all(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            && sequence > 0
        {
            let id = format!("{incarnation}/{client}/{sequence}");
            self.span.record("velune.request.id", &id);
            self.request_id = Some(id);
        }
    }
    pub fn instrument<F: std::future::Future>(
        &self,
        future: F,
    ) -> impl std::future::Future<Output = F::Output> + use<F> {
        use tracing::{Instrument, instrument::WithSubscriber};
        future
            .instrument(self.span.clone())
            .with_subscriber(self.dispatch.clone())
    }
    pub(crate) fn set_mcp_fields(&mut self, fields: McpFields) {
        self.span.record("velune.mcp.tool", fields.tool.as_str());
        self.span
            .record("velune.mcp.entrypoint", fields.entrypoint.as_str());
        self.span
            .record("velune.mcp.intent.status", fields.intent.as_str());
        self.mcp = Some(fields);
    }
    pub fn mcp_recording_failures(&self) -> Option<crate::McpRecordingFailures> {
        Some(crate::McpRecordingFailures {
            counter: self.generation.as_ref()?.mcp_recording_failures.clone(),
            entrypoint: self.mcp?.entrypoint,
        })
    }
    pub fn complete_mcp(
        &mut self,
        outcome: Outcome,
        error: Option<(McpErrorStage, McpErrorCode)>,
        feedback: Option<McpFeedback>,
    ) {
        if self.completed {
            return;
        }
        let Some(fields) = self.mcp.as_mut() else {
            return;
        };
        fields.error = error;
        fields.feedback = feedback;
        if let Some((stage, code)) = error {
            self.span.record("velune.mcp.error.stage", stage.as_str());
            self.span.record("velune.mcp.error.code", code.as_str());
            self.failure_class(code.failure_class());
        }
        if let Some(f) = feedback {
            self.span
                .record("velune.mcp.feedback.category", f.category.as_str());
            self.span
                .record("velune.mcp.feedback.severity", f.severity.as_str());
            self.span.record("velune.mcp.feedback.recorded", f.recorded);
        }
        self.complete(outcome);
    }

    fn mcp_events(&self, m: McpFields, outcome: Outcome, elapsed: f64) {
        let entry = m.entrypoint.as_str();
        let code = m.error.map(|(_, c)| c.as_str());
        if let Some(f) = m.feedback {
            tracing::event!(name: "velune.mcp.feedback", target: "velune_telemetry", tracing::Level::INFO,
                velune.event.name = "velune.mcp.feedback",
                velune.operation = self.operation,
                velune.operation.id = self.operation_id,
                velune.mcp.entrypoint = entry,
                velune.mcp.tool = m.tool.as_str(),
                velune.mcp.feedback.tool = f.tool.as_str(),
                velune.mcp.feedback.category = f.category.as_str(),
                velune.mcp.feedback.severity = f.severity.as_str(),
                velune.mcp.feedback.recorded = f.recorded,
                velune.outcome = outcome.as_str(),
                velune.mcp.error.code = code);
            if let Some(g) = &self.generation {
                g.mcp_feedback.add(
                    1,
                    &[
                        KeyValue::new("velune.mcp.entrypoint", entry),
                        KeyValue::new("velune.mcp.feedback.category", f.category.as_str()),
                        KeyValue::new("velune.mcp.feedback.severity", f.severity.as_str()),
                        KeyValue::new("velune.mcp.feedback.recorded", f.recorded),
                    ],
                );
            }
        }
        macro_rules! completed {
            ($level:expr) => { tracing::event!(name: "velune.operation.completed", target: "velune_telemetry", $level,
                velune.event.name = "velune.operation.completed",
                velune.operation = self.operation,
                velune.operation.id = self.operation_id,
                velune.operation.duration = elapsed,
                velune.outcome = outcome.as_str(),error.type = self.failure_class.map(crate::FailureClass::as_str),
                velune.mcp.entrypoint = entry,
                velune.mcp.tool = m.tool.as_str(),
                velune.mcp.intent.status = m.intent.as_str(),
                velune.mcp.error.stage = m.error.map(|(s,_)|s.as_str()),
                velune.mcp.error.code = code)}
        }
        if m.internal_failure() {
            completed!(tracing::Level::ERROR)
        } else {
            completed!(tracing::Level::INFO)
        }
    }

    pub fn complete(&mut self, outcome: Outcome) {
        self.finish(outcome, false, true);
    }
    pub fn complete_expected_conflict(&mut self) {
        self.failure_class(crate::FailureClass::Stale);
        self.finish(Outcome::Failure, false, false);
    }
    fn finish(&mut self, outcome: Outcome, execution: bool, report_problem: bool) {
        if self.completed {
            return;
        }
        self.completed = true;
        self.span.record("velune.outcome", outcome.as_str());
        if matches!(outcome, Outcome::Failure) {
            self.failure_class
                .get_or_insert(crate::FailureClass::Defect);
        } else if !matches!(outcome, Outcome::Unknown) {
            self.failure_class = None;
        }
        if let Some(class) = self.failure_class {
            self.span.record("error.type", class.as_str());
            self.span
                .set_status(opentelemetry::trace::Status::error(""));
        }
        let elapsed = self.started.elapsed().as_secs_f64();
        let summarized = !execution
            && self.mcp.is_none()
            && matches!(outcome, Outcome::Success)
            && self
                .summaries
                .record(self.operation, self.started.elapsed());
        if let Some(m) = self.mcp {
            self.run(|| self.mcp_events(m, outcome, elapsed));
        } else if !summarized {
            macro_rules! emit {
                ($name:literal, $level:expr) => {
                    tracing::event!(name: $name, target: "velune_telemetry", $level,
                        velune.event.name = $name,
                        velune.operation = self.operation, velune.operation.id = self.operation_id,
                        velune.outcome = outcome.as_str(), error.type = self.failure_class.map(crate::FailureClass::as_str),
                        velune.correlation.gap = self.gap.map(|gap| gap.as_str()),
                        velune.request.id = self.request_id.as_deref(), velune.operation.duration = elapsed,
                        logical_conversation_id_sha256 = self.conversation_id_sha256.as_deref(), runtime_id = self.runtime_id.as_deref(), item_count = 1u64,
                        http.response.status_code = self.http_status.map(i64::from),
                        velune.gateway.transport = self.transport)
                };
            }
            self.run(|| {
                match (
                    execution,
                    self.started_event,
                    matches!(outcome, Outcome::Failure) && report_problem,
                ) {
                    (true, true, true) => {
                        emit!("velune.execution.turn.finished", tracing::Level::ERROR)
                    }
                    (true, true, false) => {
                        emit!("velune.execution.turn.finished", tracing::Level::INFO)
                    }
                    (true, false, true) => {
                        emit!("velune.execution.turn.not_started", tracing::Level::ERROR)
                    }
                    (true, false, false) => {
                        emit!("velune.execution.turn.not_started", tracing::Level::INFO)
                    }
                    (false, _, true) => emit!("velune.operation.completed", tracing::Level::ERROR),
                    (false, _, false) => emit!("velune.operation.completed", tracing::Level::INFO),
                }
            });
        }
        if self.measured
            && let Some(generation) = &self.generation
        {
            let mut labels = vec![
                KeyValue::new("velune.operation", self.operation),
                KeyValue::new("velune.outcome", outcome.as_str()),
            ];
            if let Some(class) = self.failure_class {
                labels.push(KeyValue::new("error.type", class.as_str()));
            }
            if let Some(m) = self.mcp {
                let mut intent = m.labels().to_vec();
                intent.push(KeyValue::new("velune.mcp.intent.status", m.intent.as_str()));
                generation.mcp_intent.add(1, &intent);
                labels.extend(m.labels());
            }
            generation.operations.add(1, &labels);
            generation.duration.record(elapsed, &labels);
        }
        self.span.context().span().end();
        self.span = tracing::Span::none();
    }
}
impl Drop for Operation {
    fn drop(&mut self) {
        if !self.completed {
            self.complete(Outcome::Unknown);
        }
    }
}
#[derive(Clone, Copy)]
pub enum Outcome {
    Success,
    Failure,
    Cancelled,
    Unknown,
}
#[derive(Clone, Copy)]
pub enum CorrelationGap {
    MissingParent,
    RetiredGeneration,
}
impl CorrelationGap {
    fn as_str(self) -> &'static str {
        match self {
            Self::MissingParent => "missing_parent",
            Self::RetiredGeneration => "retired_generation",
        }
    }
}
impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}
/// A remote request without a parent records a correlation gap. A local root does not.
#[derive(Clone, Copy)]
pub enum TraceParent<'a> {
    Local(Option<&'a TraceCarrier>),
    Remote(Option<&'a TraceCarrier>),
}

impl ClientTelemetry {
    pub fn operation(&self, operation: &'static str, parent: Option<&TraceCarrier>) -> Operation {
        self.operation_with_kind(operation, SpanKind::Internal, TraceParent::Local(parent))
    }

    pub fn operation_with_kind(
        &self,
        operation: &'static str,
        kind: SpanKind,
        parent: TraceParent<'_>,
    ) -> Operation {
        let (parent, remote) = match parent {
            TraceParent::Local(parent) => (parent, false),
            TraceParent::Remote(parent) => (parent, true),
        };
        let kind = match kind {
            SpanKind::Client => "client",
            SpanKind::Server => "server",
            SpanKind::Producer => "producer",
            SpanKind::Consumer => "consumer",
            SpanKind::Internal => "internal",
        };
        let generation = self.current.lock().ok().and_then(|current| current.clone());
        let dispatch = generation
            .as_ref()
            .map(|g| g.dispatch.clone())
            .unwrap_or_else(|| self.local_dispatch.clone());
        let operation_id = config::random_id().unwrap_or_default();
        let span = tracing::dispatcher::with_default(&dispatch, || {
            tracing::info_span!(target: "velune_telemetry", parent: None, "client.operation", otel.name = operation, otel.kind = kind,
                velune.operation = operation, velune.operation.id = operation_id,
                velune.outcome = tracing::field::Empty, velune.request.id = tracing::field::Empty,
                logical_conversation_id_sha256 = tracing::field::Empty, runtime_id = tracing::field::Empty,
                velune.correlation.gap = tracing::field::Empty, error.type = tracing::field::Empty,
                http.response.status_code = tracing::field::Empty, velune.gateway.transport = tracing::field::Empty,
                velune.mcp.tool = tracing::field::Empty,
                velune.mcp.entrypoint = tracing::field::Empty,
                velune.mcp.intent.status = tracing::field::Empty,
                velune.mcp.error.stage = tracing::field::Empty,
                velune.mcp.error.code = tracing::field::Empty,
                velune.mcp.feedback.category = tracing::field::Empty,
                velune.mcp.feedback.severity = tracing::field::Empty,
                velune.mcp.feedback.recorded = tracing::field::Empty)
        });
        if let Some(parent) = parent.filter(|p| p.validate().is_ok()) {
            let _ = span.set_parent(parent.extract(remote));
        }
        let carrier = TraceCarrier::from_span(&span);
        let summaries = generation
            .as_ref()
            .map(|g| g.summaries.clone())
            .unwrap_or_else(|| self.summaries.clone());
        let mut observation = Operation {
            mcp: None,
            span,
            dispatch,
            generation,
            summaries,
            operation,
            operation_id,
            started: Instant::now(),
            completed: false,
            measured: true,
            request_id: None,
            conversation_id_sha256: None,
            runtime_id: None,
            http_status: None,
            transport: None,
            failure_class: None,
            started_event: false,
            gap: None,
            carrier,
        };
        if remote && parent.is_none() {
            observation.correlation_gap(CorrelationGap::MissingParent);
        }
        observation
    }
}
