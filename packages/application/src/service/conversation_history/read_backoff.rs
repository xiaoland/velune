use super::*;
use crate::local::conversation_history::HistoryReadIdentity;
use std::time::Duration;

const INITIAL_RETRY: Duration = Duration::from_secs(2);
const MAX_RETRY: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct ReadBackoff {
    failures: BTreeMap<(String, String), FailedRead>,
}

struct FailedRead {
    identity: HistoryReadIdentity,
    failure: Failure,
    retry_after: Instant,
    interval: Duration,
}

impl ReadBackoff {
    pub(super) fn blocked(
        &mut self,
        purpose: &HistoryPurpose,
        runtime: &str,
        id: &str,
        identity: Option<&HistoryReadIdentity>,
        now: Instant,
    ) -> Option<Failure> {
        if !automatic(purpose) {
            return None;
        }
        let identity = identity?;
        let key = (runtime.to_owned(), id.to_owned());
        let previous = self.failures.get(&key)?;
        if previous.identity != *identity {
            self.failures.remove(&key);
            return None;
        }
        (now < previous.retry_after).then(|| previous.failure.clone())
    }

    pub(super) fn settle(
        &mut self,
        runtime: String,
        id: String,
        identity: HistoryReadIdentity,
        result: &Result<ApplicationReply, Failure>,
        now: Instant,
    ) {
        let key = (runtime, id);
        let interval = self
            .failures
            .get(&key)
            .filter(|failed| failed.identity == identity)
            .map_or(INITIAL_RETRY, |failed| (failed.interval * 2).min(MAX_RETRY));
        if let Err(failure) = result
            && failure.code == "timeout"
        {
            // Keep active outages through the longest retry window. The next
            // request verifies the source again if nobody has read it recently.
            self.failures
                .retain(|_, failed| now.saturating_duration_since(failed.retry_after) <= MAX_RETRY);
            self.failures.insert(
                key,
                FailedRead {
                    identity,
                    failure: failure.clone(),
                    retry_after: now + interval,
                    interval,
                },
            );
        } else {
            self.failures.remove(&key);
        }
    }
}

impl HistoryPurpose {
    pub(super) fn read_backoff_identity(
        &self,
        request: &crate::local::conversation_history::ConversationHistoryRequest,
    ) -> Option<HistoryReadIdentity> {
        matches!(
            self,
            Self::ReadConversation
                | Self::Refresh
                | Self::FollowSource(_)
                | Self::Retry(_)
                | Self::BrowsePage { .. }
        )
        .then(|| request.read_identity())
        .flatten()
    }
}

/// Only reads nobody asked for may wait out an earlier timeout. Sending,
/// opening, paging and explicit refreshes always reach the source.
fn automatic(purpose: &HistoryPurpose) -> bool {
    match purpose {
        HistoryPurpose::FollowSource(_) => true,
        HistoryPurpose::Retry(command) => {
            command.delivery_class() != velune_application_api::DeliveryClass::Effect
        }
        HistoryPurpose::ReadConversation
        | HistoryPurpose::BrowsePage { .. }
        | HistoryPurpose::Refresh
        | HistoryPurpose::Submit(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_timeout_never_blocks_a_user_read() {
        for purpose in [
            HistoryPurpose::ReadConversation,
            HistoryPurpose::BrowsePage {
                before: None,
                retain: false,
            },
            HistoryPurpose::Refresh,
        ] {
            assert!(!automatic(&purpose));
        }
        assert!(automatic(&HistoryPurpose::FollowSource(1)));
    }
}
