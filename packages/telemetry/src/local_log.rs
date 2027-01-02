mod files;
use files::{JournalStart, LogFiles};
pub(crate) use files::{lock_directory, logical_log_path, ordered_logs, read_archive, read_log};

use std::{
    borrow::Cow,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const QUEUE_RECORDS: usize = 512;
const QUEUE_BYTES: usize = 2 * 1024 * 1024;
const RECORD_BYTES: usize = 256 * 1024;
const FILE_BYTES: u64 = 8 * 1024 * 1024;
const RETAIN_FILES: usize = 7;
const RETAIN_BYTES: u64 = FILE_BYTES * RETAIN_FILES as u64;
const RECEIPT_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalLogHealth {
    pub queued_records: u64,
    pub queued_bytes: u64,
    pub dropped_records: u64,
    pub failed_writes: u64,
    pub closed: bool,
}

#[derive(Default)]
struct Health {
    records: AtomicUsize,
    bytes: AtomicUsize,
    dropped: AtomicU64,
    failures: AtomicU64,
    closed: AtomicBool,
    completion: Mutex<Option<bool>>,
    completed: Condvar,
}
struct WorkerCompletion {
    health: Arc<Health>,
    success: bool,
}
impl Drop for WorkerCompletion {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.health.failures.fetch_add(1, Ordering::Relaxed);
        }
        self.health.closed.store(true, Ordering::Release);
        *self
            .health
            .completion
            .lock()
            .unwrap_or_else(|error| error.into_inner()) =
            Some(self.success && !std::thread::panicking());
        self.health.completed.notify_all();
    }
}
struct Reservation {
    health: Arc<Health>,
    bytes: usize,
    has_record: bool,
    saved: bool,
}
impl Reservation {
    fn grow(&mut self, bytes: usize) -> io::Result<()> {
        self.health
            .bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used.saturating_add(bytes) <= QUEUE_BYTES).then_some(used + bytes)
            })
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "local diagnostics byte queue full",
                )
            })?;
        self.bytes += bytes;
        Ok(())
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if self.has_record && !self.saved {
            self.health.dropped.fetch_add(1, Ordering::Relaxed);
        }
        self.health.bytes.fetch_sub(self.bytes, Ordering::Relaxed);
        self.health.records.fetch_sub(1, Ordering::Relaxed);
    }
}
/// Once an append has begun, the caller must never automatically replay it.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    #[error("journal queue full")]
    Busy,
    #[error("journal record not written")]
    NotWritten(#[from] io::Error),
    #[error("journal persistence not confirmed")]
    Unconfirmed(io::Error),
}

impl JournalError {
    pub fn kind(&self) -> io::ErrorKind {
        match self {
            Self::Busy => io::ErrorKind::WouldBlock,
            Self::NotWritten(e) | Self::Unconfirmed(e) => e.kind(),
        }
    }
}

enum Receipt {
    Flush(mpsc::SyncSender<io::Result<()>>),
    Durable(tokio::sync::oneshot::Sender<Result<(), JournalError>>),
    Observe(Box<dyn FnOnce(io::ErrorKind) + Send>),
}
struct Job {
    bytes: Vec<u8>,
    receipt: Option<Receipt>,
    reservation: Reservation,
}
struct Inner {
    admission: Mutex<Option<mpsc::SyncSender<Job>>>,
    health: Arc<Health>,
}
#[derive(Clone)]
pub(crate) struct LocalWriter(Arc<Inner>);

impl LocalWriter {
    pub(crate) fn new(directory: PathBuf) -> io::Result<Self> {
        Self::spawn(LogFiles::diagnostics(directory)?)
    }

    fn spawn(files: LogFiles) -> io::Result<Self> {
        let health = Arc::new(Health::default());
        let worker_health = health.clone();
        let (sender, receiver) = mpsc::sync_channel::<Job>(QUEUE_RECORDS);
        std::thread::Builder::new()
            .name("velune-local-logs".into())
            .spawn(move || own_disk(receiver, files, worker_health))?;
        Ok(Self(Arc::new(Inner {
            health,
            admission: Mutex::new(Some(sender)),
        })))
    }

    fn reserve(&self, bytes: usize, has_record: bool) -> io::Result<Reservation> {
        let _admission = self.0.admission.lock().unwrap_or_else(|e| e.into_inner());
        let health = &self.0.health;
        let result = (|| {
            if health.closed.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "local diagnostics writer closed",
                ));
            }
            if bytes > RECORD_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "local diagnostic record exceeds byte budget",
                ));
            }
            health
                .records
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                    (used < QUEUE_RECORDS).then_some(used + 1)
                })
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "local diagnostics record queue full",
                    )
                })?;
            let mut reservation = Reservation {
                health: health.clone(),
                bytes: 0,
                has_record: false,
                saved: false,
            };
            reservation.grow(bytes)?;
            reservation.has_record = has_record;
            Ok(reservation)
        })();
        if result.is_err() && has_record {
            health.dropped.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    fn enqueue(&self, bytes: Vec<u8>, receipt: Option<Receipt>) -> io::Result<()> {
        let reservation = self.reserve(bytes.capacity(), !bytes.is_empty())?;
        self.submit(Job {
            bytes,
            receipt,
            reservation,
        })
    }

    fn submit(&self, job: Job) -> io::Result<()> {
        let admission = self.0.admission.lock().unwrap_or_else(|e| e.into_inner());
        let sender = admission
            .as_ref()
            .filter(|_| !self.0.health.closed.load(Ordering::Acquire))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::BrokenPipe, "local diagnostics writer closed")
            })?;
        sender.try_send(job).map_err(|error| {
            io::Error::new(
                match error {
                    mpsc::TrySendError::Full(_) => io::ErrorKind::WouldBlock,
                    mpsc::TrySendError::Disconnected(_) => io::ErrorKind::BrokenPipe,
                },
                "local diagnostics queue unavailable",
            )
        })
    }

    pub(crate) fn persist(&self, bytes: Vec<u8>) -> io::Result<()> {
        let (sender, receiver) = mpsc::sync_channel(1);
        self.enqueue(bytes, Some(Receipt::Flush(sender)))?;
        receiver.recv_timeout(RECEIPT_TIMEOUT).map_err(|error| {
            io::Error::new(
                match error {
                    mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
                    mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
                },
                "local diagnostic persistence was not confirmed; not retried",
            )
        })?
    }
    pub(crate) fn flush(&self) -> io::Result<()> {
        self.persist(Vec::new())
    }
    pub(crate) fn close(&self) {
        let mut admission = self.0.admission.lock().unwrap_or_else(|e| e.into_inner());
        self.0.health.closed.store(true, Ordering::Release);
        admission.take();
    }
    pub(crate) fn shutdown(&self) -> io::Result<()> {
        self.close();
        let health = &self.0.health;
        let completion = health.completion.lock().unwrap_or_else(|e| e.into_inner());
        let (completion, _) = health
            .completed
            .wait_timeout_while(completion, RECEIPT_TIMEOUT, |completed| completed.is_none())
            .unwrap_or_else(|e| e.into_inner());
        match *completion {
            Some(true) => Ok(()),
            Some(false) => Err(io::Error::other("local diagnostic disk owner failed")),
            None => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "local diagnostic shutdown not confirmed; owner retained",
            )),
        }
    }
    pub(crate) fn health(&self) -> LocalLogHealth {
        let h = &self.0.health;
        LocalLogHealth {
            queued_records: h.records.load(Ordering::Relaxed) as u64,
            queued_bytes: h.bytes.load(Ordering::Relaxed) as u64,
            dropped_records: h.dropped.load(Ordering::Relaxed),
            failed_writes: h.failures.load(Ordering::Relaxed),
            closed: h.closed.load(Ordering::Acquire),
        }
    }
    pub(crate) fn record(&self) -> Record {
        Record {
            writer: self.clone(),
            bytes: Vec::new(),
            reservation: None,
            rejected: false,
        }
    }
}

pub(crate) struct Record {
    writer: LocalWriter,
    bytes: Vec<u8>,
    reservation: Option<Reservation>,
    rejected: bool,
}
impl Write for Record {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() || self.rejected {
            return Ok(bytes.len());
        }
        if self.reservation.is_none() {
            match self.writer.reserve(0, true) {
                Ok(reservation) => self.reservation = Some(reservation),
                Err(_) => {
                    self.rejected = true;
                    return Ok(bytes.len());
                }
            }
        }
        let length = self.bytes.len().saturating_add(bytes.len());
        let additional = length.saturating_sub(self.bytes.capacity());
        if self.writer.0.health.closed.load(Ordering::Acquire)
            || length > RECORD_BYTES
            || self.reservation.as_mut().unwrap().grow(additional).is_err()
        {
            self.rejected = true;
            self.bytes = Vec::new();
            self.reservation.take();
        } else {
            self.bytes.reserve_exact(bytes.len());
            let excess = self
                .bytes
                .capacity()
                .saturating_sub(self.reservation.as_ref().unwrap().bytes);
            if self.bytes.capacity() > RECORD_BYTES
                || self.reservation.as_mut().unwrap().grow(excess).is_err()
            {
                self.rejected = true;
                self.bytes = Vec::new();
                self.reservation.take();
            } else {
                self.bytes.extend_from_slice(bytes);
            }
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Drop for Record {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        if let Some(reservation) = self.reservation.take() {
            let _ = self.writer.submit(Job {
                bytes: std::mem::take(&mut self.bytes),
                receipt: None,
                reservation,
            });
        }
    }
}

fn own_disk(receiver: mpsc::Receiver<Job>, files: LogFiles, health: Arc<Health>) {
    let mut completion = WorkerCompletion {
        health: health.clone(),
        success: false,
    };
    completion.success = run_owner(receiver, files, &health);
}

fn run_owner(receiver: mpsc::Receiver<Job>, mut files: LogFiles, health: &Health) -> bool {
    while let Ok(mut job) = receiver.recv() {
        let result = files.append(&job.bytes, job.receipt.as_ref());
        let failed = result.is_err();
        job.reservation.saved = !failed;
        if failed {
            health.failures.fetch_add(1, Ordering::Relaxed);
            if !files.recovers_after_failure() {
                health.closed.store(true, Ordering::Release);
            }
        }
        if let Some(receipt) = job.receipt.take() {
            match receipt {
                Receipt::Observe(report) => {
                    if let Err(error) = result {
                        report(error.kind());
                    }
                }
                Receipt::Flush(tx) => {
                    let _ = tx.send(result.map_err(|e| io::Error::new(e.kind(), e)));
                }
                Receipt::Durable(tx) => {
                    let _ = tx.send(result);
                }
            }
        }
        if failed && !files.recovers_after_failure() {
            return false;
        }
    }
    if files.awaiting_reopen() {
        return false;
    }
    if files.flush().is_err() {
        health.failures.fetch_add(1, Ordering::Relaxed);
        return false;
    }
    true
}

/// A private JSONL stream independent of any export configuration.
/// Open and shutdown perform synchronous filesystem work off the request path.
#[derive(Clone)]
pub struct LocalJournal(LocalWriter);
impl LocalJournal {
    pub fn open(directory: &Path) -> io::Result<Self> {
        let files = LogFiles::journal(directory, JournalStart::RequireStorage)?;
        Ok(Self(LocalWriter::spawn(files)?))
    }

    /// Keep an owner even when storage is initially unavailable. Only newly
    /// admitted records can trigger a reopen, on the disk thread.
    pub fn recovering(directory: &Path) -> io::Result<Self> {
        let files = LogFiles::journal(directory, JournalStart::AllowOffline)?;
        Ok(Self(LocalWriter::spawn(files)?))
    }

    fn line(record: &serde_json::Value) -> io::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(record)?;
        bytes.push(b'\n');
        if bytes.len() > 32 * 1024 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(bytes)
    }
    pub fn try_append(&self, record: &serde_json::Value) -> io::Result<()> {
        self.0.enqueue(Self::line(record)?, None)
    }
    /// The callback runs on the writer thread only for a disk error after admission.
    pub fn try_append_observed(
        &self,
        record: &serde_json::Value,
        report: impl FnOnce(io::ErrorKind) + Send + 'static,
    ) -> io::Result<()> {
        self.0.enqueue(
            Self::line(record)?,
            Some(Receipt::Observe(Box::new(report))),
        )
    }
    /// A timeout or lost acknowledgement must not trigger automatic replay.
    pub async fn persist_durable(&self, record: &serde_json::Value) -> Result<(), JournalError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.0
            .enqueue(Self::line(record)?, Some(Receipt::Durable(tx)))
            .map_err(|e| {
                if e.kind() == io::ErrorKind::WouldBlock {
                    JournalError::Busy
                } else {
                    JournalError::NotWritten(e)
                }
            })?;
        tokio::time::timeout(RECEIPT_TIMEOUT, rx)
            .await
            .map_err(|_| JournalError::Unconfirmed(io::ErrorKind::TimedOut.into()))?
            .map_err(|_| JournalError::Unconfirmed(io::ErrorKind::TimedOut.into()))?
    }
    pub fn health(&self) -> LocalLogHealth {
        self.0.health()
    }
    pub fn shutdown(&self) -> io::Result<()> {
        self.0.shutdown()
    }
}

#[cfg(test)]
mod journal_tests;
#[cfg(test)]
mod tests;
