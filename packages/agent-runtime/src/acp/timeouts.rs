//! Timing policy for the ACP connection. The client is a synchronous,
//! deadline-driven poll loop over a threaded transport, so this is a plain
//! policy table consumed by the existing deadlines. A `tokio::time`/`tower`
//! timeout layer would need the whole transport rewritten as async futures;
//! tokio is only used by the Cloudflare executor here, so it is not adopted.

use crate::native::rpc::CONTROL_TIMEOUT;

/// How long an agent may stay silent after `session/cancel` before the
/// connection is force-ended. Agents that honour cancel answer within about a
/// second (Kimi and Grok in the oar references); 10 s leaves slack for slow
/// tool teardown without leaving the turn "Stopping" indefinitely.
pub(super) const CANCEL_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

/// `initialize` and `session/load` (history replay): 60 s in the oar Kimi and
/// Grok references.
pub(super) const SLOW_START_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// `session/new` and `session/resume` may run the agent's SessionStart hooks
/// (up to 600 s in Kimi); the oar reference allows 630 s.
pub(super) const SESSION_OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(630);

/// Deadline for one ACP request. Ordinary control requests keep
/// `CONTROL_TIMEOUT`; only the methods that legitimately take longer get more.
pub(crate) fn request_timeout(method: &str) -> std::time::Duration {
    match method {
        "initialize" | "session/load" => SLOW_START_TIMEOUT,
        "session/new" | "session/resume" => SESSION_OPEN_TIMEOUT,
        _ => CONTROL_TIMEOUT,
    }
}
