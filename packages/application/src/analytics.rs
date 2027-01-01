use rusqlite::Connection;
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use velune_gateway::{AnalyticsRecord, AnalyticsSink};

mod rates;
mod reads;
mod schema;
mod writes;

pub(crate) use reads::{
    count_unlinked_turns_in_tx, has_earlier_user_turn_in_tx, read_linked_turns,
    read_requests_for_turns_in_tx, scoped_requests, session_ids_in_tx, session_turns_in_tx,
    visit_turns_in_tx,
};
use schema::prepare_schema;
use writes::{insert, insert_turn};
const QUEUE: usize = 256;
const WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
pub(crate) enum AnalyticsOpenError {
    #[error("analytics database open failed: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("analytics database filesystem operation failed: {0}")]
    Filesystem(#[from] io::Error),
    #[error("unsupported analytics database schema {version} at {path:?}; data was preserved")]
    UnsupportedSchema { path: PathBuf, version: u32 },
}

enum QueueItem {
    Record(Box<AnalyticsRecord>),
    Turn(Box<TurnAnalyticsRecord>),
    Flush(SyncSender<()>),
}
pub(crate) struct AnalyticsStore {
    path: PathBuf,
    sender: Option<SyncSender<QueueItem>>,
    worker: Option<JoinHandle<()>>,
    warning: Arc<Mutex<Option<String>>>,
    dropped: Arc<AtomicU64>,
    stopping: Arc<AtomicBool>,
}
#[derive(Debug, Clone)]
pub(crate) struct AnalyticsRow {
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
    pub provider_id: String,
    pub provider_name: String,
    pub model_record_key: String,
    pub provider_model_id: String,
    pub protocol: String,
    pub started_at_ms: i64,
    pub terminal_at_ms: i64,
    pub elapsed_ms: u64,
    pub first_output_ms: Option<u64>,
    pub terminal_elapsed_ms: Option<u64>,
    pub status: Option<u16>,
    pub outcome: String,
    pub input_tokens: Option<u64>,
    pub uncached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_creation_input_tokens: Option<u64>,
    pub usage_reported: bool,
    pub usage_complete: bool,
    pub project_id: Option<String>,
    pub estimated_cost_micros: Option<u64>,
    pub cost_currency: Option<String>,
    pub cost_rate_version: Option<String>,
    pub system_tool_bytes: Option<u64>,
    pub current_input_bytes: Option<u64>,
    pub history_bytes: Option<u64>,
    pub tool_result_bytes: Option<u64>,
    pub timed_out: Option<bool>,
    pub prompt_json: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnRow {
    pub turn_id: String,
    pub activity_id: String,
    pub execution_id: String,
    pub conversation_id: String,
    pub runtime_id: String,
    pub runtime_name: String,
    pub runtime_kind: String,
    pub execution_location: String,
    pub execution_kind: String,
    pub model_source: String,
    pub model_record_key: Option<String>,
    pub model_label: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub wall_duration_ms: u64,
    pub human_wait_ms: u64,
    pub observed_tool_active_ms: Option<u64>,
    pub human_wait_intervals_json: String,
    pub tool_intervals_json: String,
    pub outcome: String,
    pub tool_call_count: u32,
    pub tool_failed_count: u32,
    pub compaction_count: u32,
    pub runtime_failure_count: u32,
    pub runtime_retry_count: u32,
    pub sub_agent_count: u32,
    pub background_task_count: u32,
    pub harness_input_tokens: Option<u64>,
    pub harness_output_tokens: Option<u64>,
    pub harness_cache_read_tokens: Option<u64>,
    pub harness_cache_write_tokens: Option<u64>,
    pub harness_reasoning_tokens: Option<u64>,
    pub harness_context_tokens: Option<u64>,
    pub harness_context_window: Option<u64>,
    pub harness_session_cost_micro_usd: Option<u64>,
    pub gateway_correlation_gap: Option<String>,
    pub project_id: Option<String>,
}

pub(crate) struct TurnAnalyticsRecord {
    pub turn: TurnRow,
    pub activities: Vec<TurnActivityRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnActivityRecord {
    pub seq: u32,
    pub kind: String,
    pub label: String,
    pub status: String,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub duration_ms: Option<u64>,
    pub reference_id: Option<String>,
    pub output_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnActivityRow {
    pub turn_id: String,
    pub seq: u32,
    pub kind: String,
    pub label: String,
    pub status: String,
    pub started_at_ms: i64,
    pub ended_at_ms: Option<i64>,
    pub duration_ms: Option<u64>,
    pub reference_id: Option<String>,
    pub output_bytes: Option<u64>,
}

pub(crate) type RequestDetail = (
    AnalyticsRow,
    Vec<AnalyticsRow>,
    Option<(String, Option<u64>)>,
);
pub(crate) type TurnDetail = (TurnRow, Vec<TurnActivityRow>, Vec<AnalyticsRow>);

#[derive(Debug, Default)]
pub(crate) struct TurnFilter {
    pub conversation_id: Option<String>,
    pub runtime_id: Option<String>,
}

impl AnalyticsStore {
    pub(crate) fn open(home: &Path) -> Result<Self, AnalyticsOpenError> {
        let path = home.join("analytics.sqlite");
        prepare_schema(home, &path)?;
        let (sender, receiver) = mpsc::sync_channel(QUEUE);
        let warning = Arc::new(Mutex::new(None));
        let dropped = Arc::new(AtomicU64::new(0));
        let stopping = Arc::new(AtomicBool::new(false));
        let worker_stopping = stopping.clone();
        let worker_warning = warning.clone();
        let worker_dropped = dropped.clone();
        let worker_path = path.clone();
        let rates = rates::Rates::load(home);
        let dispatcher = tracing::dispatcher::get_default(Clone::clone);
        let worker = thread::Builder::new()
            .name("velune-analytics".into())
            .spawn(move || {
                tracing::dispatcher::with_default(&dispatcher, || {
                    let mut db = match Connection::open(worker_path).and_then(|db| {
                        db.busy_timeout(WAIT)?;
                        db.pragma_update(None, "synchronous", "NORMAL")?;
                        Ok(db)
                    }) {
                        Ok(db) => db,
                        Err(error) => {
                            warn(&worker_warning, format!("分析存储打开失败：{error}"));
                            return;
                        }
                    };
                    while let Ok(item) = receiver.recv() {
                        if worker_stopping.load(Ordering::Acquire) {
                            worker_dropped.fetch_add(
                                u64::from(matches!(
                                    item,
                                    QueueItem::Record(_) | QueueItem::Turn(_)
                                )),
                                Ordering::Relaxed,
                            );
                            continue;
                        }
                        let result = match item {
                            QueueItem::Record(record) => insert(&db, &record, &rates),
                            QueueItem::Turn(record) => insert_turn(&mut db, &record),
                            QueueItem::Flush(done) => {
                                let _ = done.try_send(());
                                continue;
                            }
                        };
                        if let Err(error) = result {
                            worker_dropped.fetch_add(1, Ordering::Relaxed);
                            warn(&worker_warning, format!("分析记录保存失败：{error}"));
                        }
                    }
                });
            })?;
        Ok(Self {
            path,
            sender: Some(sender),
            worker: Some(worker),
            warning,
            dropped,
            stopping,
        })
    }
    pub(crate) fn unavailable(home: &Path, error: impl std::fmt::Display) -> Self {
        let warning = Arc::new(Mutex::new(None));
        warn(&warning, format!("分析存储不可用：{error}"));
        Self {
            path: home.join("analytics.sqlite"),
            sender: None,
            worker: None,
            warning,
            dropped: Arc::new(AtomicU64::new(0)),
            stopping: Arc::new(AtomicBool::new(false)),
        }
    }
    pub(crate) fn is_unavailable(&self) -> bool {
        self.sender.is_none()
    }
    pub(crate) fn warning(&self) -> Option<String> {
        self.warning.lock().expect("analytics warning").clone()
    }
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
    pub(crate) fn record_turn(&self, record: TurnAnalyticsRecord) {
        self.enqueue(QueueItem::Turn(Box::new(record)));
    }
    fn enqueue(&self, item: QueueItem) {
        if self
            .sender
            .as_ref()
            .is_none_or(|sender| sender.try_send(item).is_err())
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            warn(&self.warning, "分析记录未保存：队列已满或存储不可用".into());
        }
    }
    pub(crate) fn barrier(&self) -> Result<(), crate::Error> {
        let Some(sender) = &self.sender else {
            return Ok(());
        };
        let (done, wait) = mpsc::sync_channel(1);
        let deadline = std::time::Instant::now() + WAIT;
        let mut item = QueueItem::Flush(done);
        loop {
            match sender.try_send(item) {
                Ok(()) => break,
                Err(mpsc::TrySendError::Full(value)) if std::time::Instant::now() < deadline => {
                    item = value;
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => {
                    let detail = format!("分析存储同步失败：{error}");
                    warn(&self.warning, detail.clone());
                    return Err(crate::Error::invalid_message(detail));
                }
            }
        }
        wait.recv_timeout(WAIT).map_err(|error| {
            let detail = format!("分析存储同步失败：{error}");
            warn(&self.warning, detail.clone());
            crate::Error::invalid_message(detail)
        })
    }
}

impl AnalyticsSink for AnalyticsStore {
    fn record(&self, record: AnalyticsRecord) {
        self.enqueue(QueueItem::Record(Box::new(record)));
    }
}
impl Drop for AnalyticsStore {
    fn drop(&mut self) {
        if self.barrier().is_err() {
            self.stopping.store(true, Ordering::Release);
        }
        self.sender.take();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            warn(&self.warning, "分析存储线程异常结束".into());
        }
    }
}
fn warn(warning: &Mutex<Option<String>>, detail: String) {
    tracing::warn!(event = "analytics_storage_failed", detail);
    *warning.lock().expect("analytics warning") = Some(detail);
}
#[cfg(test)]
mod schema_tests;
