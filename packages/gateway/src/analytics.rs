use std::sync::Arc;

mod payload;
mod prompt;
pub use payload::ContextPayloadBytes;
pub use prompt::{Measure, Piece, PromptMeasure};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AnalyticsOutcome {
    Completed,
    Incomplete,
    Failed,
    Cancelled,
    Rejected,
}

pub use velune_ai_provider::metrics::TokenUsage;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnalyticsContext {
    pub runtime_id: Option<String>,
    pub runtime_name: Option<String>,
    pub runtime_kind: Option<String>,
    pub conversation_id: Option<String>,
    pub turn_id: Option<String>,
    pub execution_location: Option<String>,
    pub correlation_gap: Option<String>,
    pub project_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AnalyticsRecord {
    pub request_id: String,
    pub root_request_id: String,
    pub attempt_index: u32,
    pub runtime_id: Option<String>,
    pub runtime_name: Option<String>,
    pub runtime_kind: Option<String>,
    pub conversation_id: Option<String>,
    pub turn_id: Option<String>,
    pub execution_location: Option<String>,
    pub correlation_gap: Option<String>,
    pub project_id: Option<String>,
    pub provider_id: String,
    pub provider_name: String,
    pub model_record_key: String,
    pub provider_model_id: String,
    pub protocol: velune_ai::Protocol,
    pub started_at_ms: i64,
    pub terminal_at_ms: i64,
    pub elapsed_ms: u64,
    pub first_output_ms: Option<u64>,
    pub terminal_elapsed_ms: Option<u64>,
    pub status: Option<u16>,
    pub outcome: AnalyticsOutcome,
    pub usage: TokenUsage,
    pub usage_reported: bool,
    pub usage_complete: bool,
    pub payload_bytes: Option<ContextPayloadBytes>,
    pub prompt: Option<PromptMeasure>,
    pub timed_out: Option<bool>,
}

pub trait AnalyticsSink: Send + Sync {
    fn record(&self, record: AnalyticsRecord);
}

pub type SharedAnalyticsSink = Arc<dyn AnalyticsSink>;

use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use velune_ai_provider::metrics::{ModelTerminal, ResponseMetrics};

pub(crate) struct Tracker {
    protocol: velune_ai::Protocol,
    metrics: ResponseMetrics,
    started: Option<Instant>,
    first_output_ms: Option<u64>,
    terminal_elapsed_ms: Option<u64>,
    status: Option<u16>,
    transport_outcome: Option<AnalyticsOutcome>,
    payload_bytes: Option<ContextPayloadBytes>,
    prompt: Option<PromptMeasure>,
    timed_out: bool,
}
impl Tracker {
    pub(crate) fn new(protocol: velune_ai::Protocol) -> SharedTracker {
        Arc::new(Mutex::new(Self {
            protocol,
            metrics: ResponseMetrics::new(protocol),
            started: None,
            first_output_ms: None,
            terminal_elapsed_ms: None,
            status: None,
            transport_outcome: None,
            payload_bytes: None,
            prompt: None,
            timed_out: false,
        }))
    }
    pub(crate) fn completed(&self) -> bool {
        self.transport_outcome == Some(AnalyticsOutcome::Completed)
            && self.metrics.terminal == Some(ModelTerminal::Completed)
            && self
                .status
                .is_some_and(|status| (200..300).contains(&status))
    }
    pub(crate) fn measure_payload(&mut self, body: &serde_json::Value, window: Option<u32>) {
        self.prompt = prompt::measure(self.protocol, body, window);
        self.payload_bytes = Some(payload::measure(self.protocol, body));
    }
    pub(crate) fn mark_timeout(&mut self) {
        self.timed_out = true;
    }
    pub(crate) fn begin(&mut self) {
        if self.started.is_some() {
            self.metrics = ResponseMetrics::new(self.protocol);
            self.first_output_ms = None;
            self.terminal_elapsed_ms = None;
            self.status = None;
            self.transport_outcome = None;
            self.timed_out = false;
        }
        self.started = Some(Instant::now());
    }
    pub(crate) fn headers(&mut self, status: u16) {
        self.status = Some(status);
    }
    pub(crate) fn chunk(&mut self, bytes: &[u8]) {
        self.metrics.stream_chunk(bytes);
        self.update_times();
    }
    pub(crate) fn json(&mut self, status: u16, bytes: &[u8]) {
        self.headers(status);
        self.metrics.json(bytes);
        self.update_times();
    }
    fn update_times(&mut self) {
        if self.metrics.first_output && self.first_output_ms.is_none() {
            self.first_output_ms = Some(self.elapsed());
        }
        if self.metrics.terminal.is_some() && self.terminal_elapsed_ms.is_none() {
            self.terminal_elapsed_ms = Some(self.elapsed());
        }
    }
    pub(crate) fn finish(&mut self, outcome: AnalyticsOutcome) {
        self.metrics.stream_end();
        self.update_times();
        self.transport_outcome = Some(outcome);
    }
    pub(crate) fn sample(&self) -> (TokenUsage, f64) {
        let usage = self.metrics.usage();
        let elapsed = self.elapsed();
        let first = self.first_output_ms.unwrap_or(elapsed);
        let tail = elapsed.saturating_sub(first) as f64;
        let predicted = first as f64
            + usage
                .output
                .filter(|n| *n > 0)
                .map_or(tail, |n| tail * 256.0 / n as f64);
        (usage, predicted)
    }
    fn elapsed(&self) -> u64 {
        self.started.map_or(0, |s| {
            u64::try_from(s.elapsed().as_millis()).unwrap_or(u64::MAX)
        })
    }
}
pub(crate) type SharedTracker = Arc<Mutex<Tracker>>;
pub(crate) struct RequestAnalytics {
    sink: SharedAnalyticsSink,
    record: AnalyticsRecord,
    pub(crate) tracker: SharedTracker,
    stopping: Arc<AtomicBool>,
}
impl RequestAnalytics {
    pub(crate) fn new(
        sink: SharedAnalyticsSink,
        record: AnalyticsRecord,
        stopping: Arc<AtomicBool>,
    ) -> Self {
        Self {
            tracker: Tracker::new(record.protocol),
            sink,
            record,
            stopping,
        }
    }
}
impl Drop for RequestAnalytics {
    fn drop(&mut self) {
        let mut tracker = self.tracker.lock().expect("owned analytics tracker");
        self.record.terminal_at_ms = now_ms();
        self.record.elapsed_ms = tracker.elapsed();
        self.record.first_output_ms = tracker.first_output_ms;
        self.record.terminal_elapsed_ms = tracker.terminal_elapsed_ms;
        self.record.status = tracker.status;
        self.record.usage = tracker.metrics.usage();
        self.record.payload_bytes = tracker.payload_bytes;
        self.record.prompt = tracker.prompt.take();
        self.record.timed_out = Some(tracker.timed_out);
        self.record.usage_reported = tracker.metrics.reported;
        self.record.usage_complete =
            self.record.usage.input.is_some() && self.record.usage.output.is_some();
        self.record.outcome = if tracker.status.is_some_and(|s| !(200..300).contains(&s)) {
            AnalyticsOutcome::Failed
        } else {
            match tracker.metrics.terminal {
                Some(ModelTerminal::Completed) => AnalyticsOutcome::Completed,
                Some(ModelTerminal::Incomplete) => AnalyticsOutcome::Incomplete,
                Some(ModelTerminal::Failed) => AnalyticsOutcome::Failed,
                None if self.stopping.load(Ordering::Acquire)
                    || tracker.transport_outcome.is_none() =>
                {
                    AnalyticsOutcome::Cancelled
                }
                None => match tracker.transport_outcome {
                    Some(AnalyticsOutcome::Completed) => AnalyticsOutcome::Incomplete,
                    Some(value) => value,
                    None => AnalyticsOutcome::Cancelled,
                },
            }
        };
        if tracker.metrics.degraded {
            tracing::warn!(
                event = "analytics_protocol_observation_degraded",
                request_id = self.record.request_id
            );
        }
        self.sink.record(self.record.clone());
    }
}
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|v| i64::try_from(v.as_millis()).ok())
        .unwrap_or(0)
}
