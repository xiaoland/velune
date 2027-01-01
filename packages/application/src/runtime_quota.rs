use crate::native_quota_source::Capture;
use crate::{QuotaFreshness, QuotaObservation, QuotaWindowObservation, RuntimeQuotaStatus};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use velune_agent_runtime::probe::ProbeBudget;
use velune_gateway::QuotaWindow;

const TTL_MS: i64 = 60_000;
const MAX_INFLIGHT: usize = 4;
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

struct Entry {
    capture: Capture,
    token: Arc<()>,
    query: Option<ProbeBudget>,
    windows: Vec<QuotaWindow>,
    retry_at: Instant,
    problem: Option<String>,
}
impl Drop for Entry {
    fn drop(&mut self) {
        if let Some(query) = &self.query {
            query.cancel();
        }
    }
}
impl Entry {
    fn fresh(&self) -> bool {
        let now = crate::local::unix_ms_now();
        self.problem.is_none()
            && !self.windows.is_empty()
            && self
                .windows
                .iter()
                .all(|window| window.observed_at_ms <= now && window.expires_at_ms > now)
    }
    fn status(&self, runtime_id: &str) -> RuntimeQuotaStatus {
        RuntimeQuotaStatus {
            runtime_id: runtime_id.into(),
            observation: QuotaObservation {
                freshness: if self.fresh() {
                    QuotaFreshness::Fresh
                } else if self.windows.is_empty() {
                    QuotaFreshness::Unknown
                } else {
                    QuotaFreshness::Stale
                },
                windows: self
                    .windows
                    .iter()
                    .map(|window| QuotaWindowObservation {
                        policy: None,
                        id: window.id.clone(),
                        model_ids: window.model_ids.clone(),
                        used_percent: window.used_percent,
                        reset_at_ms: window.reset_at_ms,
                        window_ms: window.window_ms,
                        observed_at_ms: Some(window.observed_at_ms),
                        expires_at_ms: Some(window.expires_at_ms),
                        pace: None,
                    })
                    .collect(),
                balances: Vec::new(),
                available: None,
                refreshing: self.query.is_some(),
                problem: self.problem.clone(),
            },
        }
    }
}

#[derive(Default)]
struct State {
    entries: BTreeMap<String, Entry>,
    inflight: usize,
    stopped: bool,
}
pub(crate) struct RuntimeQuota {
    state: Mutex<State>,
    changes: crate::data_changes::DataChanges,
    #[cfg(test)]
    refreshed: std::sync::Condvar,
}
impl RuntimeQuota {
    pub(crate) fn new(changes: crate::data_changes::DataChanges) -> Self {
        Self {
            state: Mutex::default(),
            changes,
            #[cfg(test)]
            refreshed: std::sync::Condvar::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn wait_for_refresh(&self, runtime_id: &str) {
        let state = self.state.lock().expect("runtime quota");
        let (_state, timeout) = self
            .refreshed
            .wait_timeout_while(state, QUERY_TIMEOUT * 2, |state| {
                state
                    .entries
                    .get(runtime_id)
                    .is_some_and(|entry| entry.query.is_some())
            })
            .expect("runtime quota");
        assert!(
            !timeout.timed_out(),
            "runtime quota worker did not complete"
        );
    }

    pub(crate) fn retain(&self, bindings: &BTreeMap<String, Capture>) {
        self.state
            .lock()
            .expect("runtime quota")
            .entries
            .retain(|id, entry| bindings.get(id) == Some(&entry.capture));
    }
    pub(crate) fn stop(&self) {
        let mut state = self.state.lock().expect("runtime quota");
        state.stopped = true;
        state.entries.clear();
    }
    pub(crate) fn query(
        self: &Arc<Self>,
        runtime_id: &str,
        capture: Result<Capture, (QuotaFreshness, String)>,
        refresh: bool,
    ) -> Result<RuntimeQuotaStatus, crate::Error> {
        let mut state = self.state.lock().expect("runtime quota");
        if state.stopped {
            return Err(crate::Error::invalid("应用正在退出"));
        }
        let capture = match capture {
            Ok(capture) => capture,
            Err((freshness, problem)) => {
                state.entries.remove(runtime_id);
                return Ok(RuntimeQuotaStatus {
                    runtime_id: runtime_id.to_owned(),
                    observation: QuotaObservation {
                        freshness,
                        windows: Vec::new(),
                        balances: Vec::new(),
                        available: None,
                        refreshing: false,
                        problem: Some(problem),
                    },
                });
            }
        };
        if state
            .entries
            .get(runtime_id)
            .is_some_and(|entry| entry.capture != capture)
        {
            state.entries.remove(runtime_id);
        }
        let now = Instant::now();
        let available = state.inflight < MAX_INFLIGHT;
        let entry = state
            .entries
            .entry(runtime_id.to_owned())
            .or_insert_with(|| Entry {
                capture: capture.clone(),
                token: Arc::new(()),
                query: None,
                windows: Vec::new(),
                retry_at: now,
                problem: None,
            });
        if entry.query.is_none()
            && available
            && (refresh || (!entry.fresh() && now >= entry.retry_at))
        {
            let budget = ProbeBudget::new(QUERY_TIMEOUT);
            entry.query = Some(budget.clone());
            let token = Arc::clone(&entry.token);
            let id = runtime_id.to_owned();
            let service = Arc::clone(self);
            state.inflight += 1;
            let spawned = std::thread::Builder::new()
                .name("native-login-quota".into())
                .spawn(move || {
                    let result = capture.read(TTL_MS, &budget);
                    let mut state = service.state.lock().expect("runtime quota");
                    state.inflight -= 1;
                    if state.stopped {
                        return;
                    }
                    let Some(entry) = state
                        .entries
                        .get_mut(&id)
                        .filter(|entry| Arc::ptr_eq(&entry.token, &token))
                    else {
                        return;
                    };
                    entry.query = None;
                    match result {
                        Ok(windows) => {
                            entry.windows = windows;
                            entry.problem = None;
                        }
                        Err(()) => {
                            entry.problem = Some("无法读取登录额度，请检查运行时的登录状态".into());
                            entry.retry_at = Instant::now() + Duration::from_secs(30);
                        }
                    }
                    service
                        .changes
                        .publish(velune_application_api::DataTopic::ProviderQuota);
                    #[cfg(test)]
                    service.refreshed.notify_all();
                });
            if spawned.is_err() {
                state.inflight -= 1;
                let entry = state
                    .entries
                    .get_mut(runtime_id)
                    .expect("registered runtime quota");
                entry.query = None;
                entry.problem = Some("无法启动登录额度读取".into());
                entry.retry_at = now + Duration::from_secs(30);
            }
        }
        Ok(state.entries[runtime_id].status(runtime_id))
    }
}
