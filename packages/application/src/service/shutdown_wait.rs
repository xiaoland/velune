use super::closed;
use crate::Failure;
use std::sync::Mutex;
use tokio::sync::{oneshot, watch};
use velune_application_api::ShutdownImpact;

pub(super) struct ShutdownImpactWatch {
    pub previous: ShutdownImpact,
    pub reply: oneshot::Sender<ShutdownImpact>,
}

/// A single notification of an impact different from the caller's snapshot.
pub struct ShutdownImpactWait {
    reply: Mutex<Option<oneshot::Receiver<ShutdownImpact>>>,
    cancelled: watch::Sender<bool>,
}

impl ShutdownImpactWait {
    pub(super) fn new(reply: oneshot::Receiver<ShutdownImpact>) -> Self {
        let (cancelled, _) = watch::channel(false);
        Self {
            reply: Mutex::new(Some(reply)),
            cancelled,
        }
    }

    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    pub async fn next(&self) -> Result<Option<ShutdownImpact>, Failure> {
        let Some(reply) = self.reply.lock().unwrap().take() else {
            return Ok(None);
        };
        let mut cancelled = self.cancelled.subscribe();
        tokio::select! {
            biased;
            _ = cancelled.wait_for(|value| *value) => Ok(None),
            impact = reply => impact.map(Some).map_err(|_| closed()),
        }
    }
}
