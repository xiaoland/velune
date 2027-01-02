use super::*;
use std::{
    sync::LazyLock,
    time::{Duration, Instant},
};

#[derive(serde::Deserialize)]
struct Policy {
    idle_seconds: u64,
    terminal_statuses: Vec<String>,
    background_timeout_ms: String,
}

static POLICY: LazyLock<Policy> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../resources/remote_bootstrap/claude_wakeup_policy.json"
    ))
    .expect("valid Claude wakeup policy")
});

pub(in crate::native) fn idle_duration() -> Duration {
    Duration::from_secs(POLICY.idle_seconds)
}

// Scope timing overrides to a test's unique resources directory. The normal
// build has no override, and parallel application tests use different roots.
#[cfg(feature = "claude-idle-test-support")]
static IDLE_TIMEOUTS: std::sync::Mutex<BTreeMap<PathBuf, Duration>> =
    std::sync::Mutex::new(BTreeMap::new());

#[cfg(feature = "claude-idle-test-support")]
pub struct ClaudeIdleTimeoutOverride(PathBuf);

#[cfg(feature = "claude-idle-test-support")]
impl Drop for ClaudeIdleTimeoutOverride {
    fn drop(&mut self) {
        IDLE_TIMEOUTS.lock().unwrap().remove(&self.0);
    }
}

#[cfg(feature = "claude-idle-test-support")]
pub fn override_claude_idle_timeout_for_test(
    resources: &Path,
    timeout: Duration,
) -> ClaudeIdleTimeoutOverride {
    let previous = IDLE_TIMEOUTS
        .lock()
        .unwrap()
        .insert(resources.into(), timeout);
    assert!(
        previous.is_none(),
        "idle timeout already overridden for this test"
    );
    ClaudeIdleTimeoutOverride(resources.into())
}

pub(in crate::native) fn terminal_status(status: &str) -> bool {
    POLICY.terminal_statuses.iter().any(|value| value == status)
}

pub(in crate::native) fn configure_background_timeout(command: &mut Command) {
    let key = "BASH_DEFAULT_BACKGROUND_TIMEOUT_MS";
    if !command.get_envs().any(|(name, _)| name == key) && std::env::var_os(key).is_none() {
        command.env(key, &POLICY.background_timeout_ms);
    }
}

impl NativeSession {
    /// The bound stream is still the authoritative live conversation, even
    /// when no foreground turn is running.
    pub fn retains_claude_connection(&self) -> bool {
        self.config.kind == NativeKind::ClaudeCode
            && !self.failed
            && !self.process_ended
            && self.native_id.is_some()
            && self.claude.bound_session_id == self.native_id
    }

    fn claude_idle_duration(&self) -> Duration {
        #[cfg(feature = "claude-idle-test-support")]
        if let Some(timeout) = IDLE_TIMEOUTS
            .lock()
            .unwrap()
            .get(&self.config.resources_directory)
        {
            return *timeout;
        }
        idle_duration()
    }

    pub(in crate::native) fn claude_independent_turn(&self) -> bool {
        self.config.kind == NativeKind::ClaudeCode
            && self.turn_running()
            && self.claude.foreground.is_none()
            && self
                .snapshot
                .as_ref()
                .and_then(|s| s.executions.current.as_ref())
                .is_some()
            && self.snapshot.as_ref().is_some_and(|s| {
                s.executions
                    .records
                    .last()
                    .is_some_and(|r| r.kind == ExecutionKind::Independent)
            })
    }

    pub(in crate::native) fn claude_begin_user_execution(&mut self, resume: bool) {
        let independent = self.claude_independent_turn();
        if let Some(snapshot) = &mut self.snapshot {
            if independent && let Some(record) = snapshot.executions.active_record_mut() {
                record.kind = ExecutionKind::UserTurn;
            } else {
                snapshot.executions.begin(ExecutionKind::UserTurn, resume);
            }
        }
    }

    pub(in crate::native) fn claude_mark_idle(&mut self, state: &RunState) {
        if self.config.kind != NativeKind::ClaudeCode {
            return;
        }
        let stopped = self
            .snapshot
            .as_ref()
            .is_some_and(|view| view.run_state == RunState::Stopping);
        if stopped || *state == RunState::Failed {
            self.claude_retire_when_idle();
        } else {
            self.claude.idle_since = Some(Instant::now());
        }
    }

    pub(in crate::native) fn claude_retire_when_idle(&mut self) {
        let now = Instant::now();
        self.claude.idle_since = Some(now.checked_sub(self.claude_idle_duration()).unwrap_or(now));
    }

    pub(in crate::native) fn claude_idle_deadline(&self) -> Option<Instant> {
        if self.process_ended
            || self.turn_running()
            || self.claude.session_state != SessionState::Idle
            || self.has_background_work()
            || self.claude.task_notifications.pending()
            || self.claude.scheduled_work
            || self.claude.unreported_work
            || self.has_pending_requests()
            || self.claude_later_pending()
            || self.claude.task_refresh.is_some()
            || self.dependencies.is_some()
            || self.rpc.has_pending_writes()
            || self.detached.replaying
        {
            return None;
        }
        self.claude
            .idle_since
            .map(|at| at + self.claude_idle_duration())
    }

    pub(in crate::native) fn claude_observe_work_in_flight(&mut self, response: &Value) {
        if let Some(count) = response["work_in_flight"]["session_crons"].as_u64() {
            self.claude.work_probe_capable = true;
            self.claude.scheduled_work = count != 0;
        }
        if let Some(count) = response["work_in_flight"]["background_tasks"].as_u64() {
            self.claude.unreported_work = count != 0;
        }
    }

    pub(in crate::native) fn claude_observe_native_state(&mut self, state: &Value) {
        if state == "running" {
            self.claude.idle_since = None;
            if !self.turn_running()
                && self.claude.foreground.is_none()
                && !self.claude_later_pending()
                && self.claude.bound_session_id.is_some()
            {
                self.claude.result = None;
                self.claude.result_is_terminal = false;
                self.claude.api_failed = false;
                self.claude.safety_stopped = false;
                self.claude.failure_message_id = None;
                self.claude.result_usage = None;
                self.claude.stream_id = None;
                self.claude.response_phases.clear();
                self.turn_id = Some(format!(
                    "{}:{}",
                    self.epoch,
                    self.snapshot.as_ref().map_or(0, |s| s.revision)
                ));
                if let Some(snapshot) = &mut self.snapshot {
                    snapshot.executions.begin(ExecutionKind::Independent, false);
                }
                self.running();
            }
        } else if state == "idle" && !self.turn_running() {
            self.claude.idle_since.get_or_insert_with(Instant::now);
        }
    }

    pub(in crate::native) fn claude_wakeup_exit_notice(&mut self, reason: &str) {
        self.notice(&format!(
            "Claude Code 已收到后台任务通知，但回应尚未完成，连接已中断（{reason}）。"
        ));
    }

    pub(in crate::native) fn claude_pending_wakeup_notice(&mut self, reason: &str) {
        if self.claude.task_notifications.pending() {
            self.claude_wakeup_exit_notice(reason);
        }
    }
}
