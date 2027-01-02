use super::{
    failure::FailureOrigin,
    wire::{WireEvent, failure_response},
};
use serde_json::Value;
use std::time::{Duration, SystemTime};
use tokio::sync::mpsc;
use velune_ai::{
    Payload, Protocol,
    http::{Header, ResponseMeta},
};

pub(super) enum AttemptEnd {
    Completed,
    Settled,
    Failed(PendingFailure),
}
pub(super) struct PendingFailure {
    pub(super) meta: Option<ResponseMeta>,
    pub(super) body: Option<Payload<Vec<u8>>>,
    pub(super) status: u16,
    pub(super) message: Option<&'static str>,
    pub(super) next: NextCandidate,
    pub(super) authentication: bool,
}
pub(super) enum NextCandidate {
    Stop { cooldown: Option<Duration> },
    Allowed { cooldown: Option<Duration> },
}
impl NextCandidate {
    pub(super) fn cooldown(&self) -> Option<Duration> {
        match self {
            Self::Stop { cooldown } | Self::Allowed { cooldown } => *cooldown,
        }
    }
}
impl PendingFailure {
    pub(super) async fn send(
        self,
        sender: &mpsc::Sender<WireEvent>,
        protocol: Protocol,
        retry: Option<Duration>,
    ) {
        let mut failure = failure_response(
            protocol,
            self.meta,
            self.body,
            self.status,
            self.message,
            FailureOrigin::Gateway,
        );
        if let Some(delay) = retry {
            failure.add_retry_after(delay);
        }
        let _ = sender.send(WireEvent::Failure(failure)).await;
    }

    pub(super) fn new(status: u16, message: &'static str, next: NextCandidate) -> Self {
        Self {
            meta: None,
            body: None,
            status,
            message: Some(message),
            next,
            authentication: false,
        }
    }
}

const DEFAULT_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_COOLDOWN: Duration = Duration::from_secs(24 * 60 * 60);

pub(super) fn next_candidate(
    rate_limited: bool,
    cancelled: bool,
    transport_failure: bool,
    status: Option<u16>,
    headers: &[Header],
) -> NextCandidate {
    if cancelled {
        return NextCandidate::Stop { cooldown: None };
    }
    match status {
        _ if rate_limited || status == Some(429) => NextCandidate::Allowed {
            cooldown: Some(
                headers
                    .iter()
                    .find(|header| header.name.eq_ignore_ascii_case("retry-after"))
                    .and_then(|header| retry_after(header.value.trim(), SystemTime::now()))
                    .unwrap_or(DEFAULT_COOLDOWN)
                    .min(MAX_COOLDOWN),
            ),
        },
        Some(403) => NextCandidate::Allowed { cooldown: None },
        None if transport_failure => NextCandidate::Allowed {
            cooldown: Some(Duration::from_secs(5)),
        },
        Some(status) if status >= 500 => NextCandidate::Allowed {
            cooldown: Some(Duration::from_secs(5)),
        },
        _ => NextCandidate::Stop { cooldown: None },
    }
}

fn retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(date.duration_since(now).unwrap_or_default())
}

pub(super) fn structured_quota_error(body: Option<&Vec<u8>>) -> bool {
    let Some(value) = body.and_then(|body| serde_json::from_slice::<Value>(body).ok()) else {
        return false;
    };
    [
        value["error"]["code"].as_str(),
        value["error"]["type"].as_str(),
    ]
    .into_iter()
    .flatten()
    .any(|code| {
        matches!(
            code,
            "insufficient_quota" | "usage_limit_reached" | "quota_exceeded"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_accepts_delay_seconds_and_http_dates() {
        let now = httpdate::parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT").unwrap();
        assert_eq!(retry_after("5", now), Some(Duration::from_secs(5)));
        assert_eq!(
            retry_after("Sun, 06 Nov 1994 08:51:37 GMT", now),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            retry_after("Sun, 06 Nov 1994 08:49:32 GMT", now),
            Some(Duration::ZERO)
        );
        assert_eq!(retry_after("invalid", now), None);
    }
}
