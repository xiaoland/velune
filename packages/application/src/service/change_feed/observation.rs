use super::*;
use velune_application_api::ConversationObservation;

const FIRST_RETRY: Duration = Duration::from_secs(2);
const MAX_RETRY: Duration = Duration::from_secs(60);

pub(super) struct ColdCheck {
    pub(super) source: SourceVersion,
    pub(super) receiver: mpsc::Receiver<Result<ApplicationReply, Failure>>,
}

/// The status survives individual waits and transcript cursor advances. A reader
/// acknowledges it independently, including when the transcript has not changed.
pub(super) struct WatchObservation {
    cursor: u64,
    known: bool,
    failure: Option<Failure>,
    retry_at: Option<Instant>,
    retry_interval: Duration,
}

impl Default for WatchObservation {
    fn default() -> Self {
        Self {
            cursor: 0,
            known: false,
            failure: None,
            retry_at: None,
            retry_interval: FIRST_RETRY,
        }
    }
}

impl WatchObservation {
    pub(super) fn settle(&mut self, failure: Option<Failure>) {
        self.known = true;
        if self.failure.is_some() != failure.is_some() {
            use std::sync::{
                OnceLock,
                atomic::{AtomicU64, Ordering},
            };
            static NEXT: OnceLock<AtomicU64> = OnceLock::new();
            self.cursor = NEXT
                .get_or_init(|| {
                    AtomicU64::new(
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(1, |elapsed| elapsed.as_nanos() as u64),
                    )
                })
                .fetch_add(1, Ordering::Relaxed);
            self.failure = failure;
        }
        if self.failure.is_none() {
            self.retry_at = None;
            self.retry_interval = FIRST_RETRY;
        }
    }

    pub(super) fn cold_failed(&mut self, now: Instant) {
        self.retry_at = Some(now + self.retry_interval);
        self.retry_interval = (self.retry_interval * 2).min(MAX_RETRY);
    }

    pub(super) fn cold_retry_pending(&self) -> bool {
        self.retry_at.is_some()
    }

    pub(super) fn source_owns_retry(&mut self) {
        self.retry_at = None;
        self.retry_interval = FIRST_RETRY;
    }

    pub(super) fn retry_ready(&self, now: Instant) -> bool {
        self.retry_at.is_none_or(|at| at <= now)
    }

    pub(super) fn change_since(&self, cursor: u64) -> Option<ConversationObservation> {
        (self.known && cursor != self.cursor).then(|| ConversationObservation {
            cursor: self.cursor,
            failure: self.failure.clone(),
        })
    }
}
