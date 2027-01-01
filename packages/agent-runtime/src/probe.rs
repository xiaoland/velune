use crossbeam_channel::{Receiver, Sender, TryRecvError};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// A cancellation signal shared by synchronous work and its owner. Closing the
/// channel wakes every waiter, including receivers cloned after cancellation.
#[derive(Clone, Debug)]
pub struct ProbeCancellation {
    sender: Arc<Mutex<Option<Sender<()>>>>,
    receiver: Receiver<()>,
}

impl Default for ProbeCancellation {
    fn default() -> Self {
        let (sender, receiver) = crossbeam_channel::bounded(0);
        Self {
            sender: Arc::new(Mutex::new(Some(sender))),
            receiver,
        }
    }
}

impl ProbeCancellation {
    pub fn cancel(&self) {
        self.sender
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self.receiver.try_recv(), Err(TryRecvError::Disconnected))
    }

    pub(crate) fn receiver(&self) -> &Receiver<()> {
        &self.receiver
    }
}

#[derive(Clone)]
pub struct ProbeBudget {
    deadline: Instant,
    cancelled: ProbeCancellation,
}

impl ProbeBudget {
    pub fn new(timeout: Duration) -> Self {
        Self::with_cancellation(timeout, ProbeCancellation::default())
    }

    pub fn with_cancellation(timeout: Duration, cancelled: ProbeCancellation) -> Self {
        Self {
            deadline: Instant::now() + timeout,
            cancelled,
        }
    }

    pub fn cancel(&self) {
        self.cancelled.cancel();
    }

    pub fn cancelled(&self) -> bool {
        self.cancelled.is_cancelled()
    }

    pub(crate) fn cancellation(&self) -> &ProbeCancellation {
        &self.cancelled
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub(crate) fn limited_to(&self, timeout: Duration) -> Self {
        Self {
            deadline: self.deadline.min(Instant::now() + timeout),
            cancelled: self.cancelled.clone(),
        }
    }

    pub fn finished(&self) -> bool {
        self.cancelled() || self.expired()
    }
}

pub fn capture(
    command: std::process::Command,
    budget: &ProbeBudget,
) -> crate::native::Result<std::process::Output> {
    crate::native::rpc::process_output_status(command, None, None, 32768, budget)
}

#[cfg(all(test, unix))]
mod tests;
