use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::sync::Mutex as AsyncMutex;
use velune_ai::InvalidContract;

use crate::executor::Executor;

use super::{ClaudeCodeConfig, cache, process::RunControl, run::Run};

const IDLE: Duration = Duration::from_secs(600);

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotStatus {
    Ready,
    AwaitingTools,
    Cancelled,
}

pub(super) struct Slot {
    pub(super) run: AsyncMutex<Option<Run>>,
    stop: tokio::sync::watch::Sender<bool>,
    status: AtomicU8,
    control: Mutex<Option<RunControl>>,
    session: Option<String>,
    calls: Mutex<HashSet<String>>,
    invalid_results: Arc<Mutex<HashMap<String, HashSet<String>>>>,
}

impl Slot {
    pub(super) fn cancellation(&self) -> tokio::sync::watch::Receiver<bool> {
        self.stop.subscribe()
    }

    pub(super) fn lease(&self, control: RunControl) -> Lease<'_> {
        *self.control.lock().unwrap() = Some(control);
        Lease {
            slot: self,
            completed: false,
        }
    }

    fn is(&self, status: SlotStatus) -> bool {
        self.status.load(Ordering::Acquire) == status as u8
    }

    pub(super) fn record_call(&self, id: String) -> Result<(), ()> {
        let mut calls = self.calls.lock().unwrap();
        if self.is(SlotStatus::Cancelled) {
            return Err(());
        }
        calls.insert(id);
        Ok(())
    }

    fn set_status(&self, status: SlotStatus) -> Result<(), ()> {
        self.status
            .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current != SlotStatus::Cancelled as u8).then_some(status as u8)
            })
            .map(|_| ())
            .map_err(|_| ())
    }

    pub(super) fn await_tools(&self) -> Result<(), ()> {
        self.set_status(SlotStatus::AwaitingTools)
    }

    pub(super) fn stop(&self) {
        self.status
            .store(SlotStatus::Cancelled as u8, Ordering::Release);
        self.stop.send_replace(true);
        if let Some(session) = &self.session {
            let mut calls = self.calls.lock().unwrap();
            if !calls.is_empty() {
                self.invalid_results
                    .lock()
                    .unwrap()
                    .entry(session.clone())
                    .or_default()
                    .extend(calls.drain());
            }
        }
        if let Some(control) = self.control.lock().unwrap().as_ref() {
            control.stop();
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Continuation {
    None,
    Pinned {
        binding: String,
        model: Option<String>,
    },
    Invalidated,
}
pub struct ClaudeCodePool {
    pub(super) cache: Option<Arc<cache::Cache>>,
    sessions: Mutex<HashMap<(String, String), Arc<Slot>>>,
    pub(super) executor: Executor,
    closed: AtomicBool,
    invalid_results: Arc<Mutex<HashMap<String, HashSet<String>>>>,
}

impl Default for ClaudeCodePool {
    fn default() -> Self {
        Self::with_cache(None)
    }
}

impl ClaudeCodePool {
    fn with_cache(cache: Option<Arc<cache::Cache>>) -> Self {
        Self {
            cache,
            sessions: Mutex::new(HashMap::new()),
            executor: Executor::new("velune-claude-code"),
            closed: AtomicBool::new(false),
            invalid_results: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl ClaudeCodePool {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_cache_directory(directory: PathBuf) -> Self {
        Self::with_cache(Some(Arc::new(cache::Cache::new(directory))))
    }
    pub fn fork(&self) -> Self {
        Self::with_cache(self.cache.clone())
    }
    pub fn begin_user_turn(&self, session: &str) -> Result<(), InvalidContract> {
        if self.closed.load(Ordering::Acquire) {
            return Err(InvalidContract("Claude Code pool is closed"));
        }
        let mut sessions = self.sessions.lock().unwrap();
        for ((_, id), slot) in sessions.iter() {
            if id == session && (slot.is(SlotStatus::AwaitingTools) || slot.run.try_lock().is_err())
            {
                return Err(InvalidContract("Claude Code session still has active work"));
            }
        }
        sessions.retain(|(_, id), slot| id != session || !slot.is(SlotStatus::Cancelled));
        Ok(())
    }
    pub fn finish_user_turn(&self, session: &str) {
        for ((_, id), slot) in self.sessions.lock().unwrap().iter() {
            if id != session {
                continue;
            }
            match slot.run.try_lock() {
                Ok(mut run) => {
                    if slot.is(SlotStatus::AwaitingTools) {
                        slot.stop();
                        *run = None;
                    }
                }
                Err(_) => slot.stop(),
            }
        }
    }
    pub fn cancel_session(&self, session: &str) {
        for ((_, id), slot) in self.sessions.lock().unwrap().iter() {
            if id == session {
                slot.stop();
                if let Ok(mut run) = slot.run.try_lock() {
                    *run = None;
                }
            }
        }
    }
    pub fn validate_result_ids(
        &self,
        session: &str,
        ids: &[String],
    ) -> Result<(), InvalidContract> {
        if self
            .invalid_results
            .lock()
            .unwrap()
            .get(session)
            .is_some_and(|invalid| ids.iter().any(|id| invalid.contains(id)))
        {
            Err(InvalidContract(
                "Claude Code tool continuation was cancelled",
            ))
        } else {
            Ok(())
        }
    }
    pub fn continuation(&self, session: &str) -> Continuation {
        let sessions = self.sessions.lock().unwrap();
        for ((binding, id), slot) in sessions.iter() {
            if id == session && slot.is(SlotStatus::AwaitingTools) {
                return Continuation::Pinned {
                    binding: binding.clone(),
                    model: None,
                };
            }
        }
        if sessions
            .iter()
            .any(|((_, id), slot)| id == session && slot.is(SlotStatus::Cancelled))
        {
            Continuation::Invalidated
        } else {
            Continuation::None
        }
    }
    pub fn invalidate(&self, binding: &str) {
        for ((key, _), slot) in self.sessions.lock().unwrap().iter() {
            if key == binding {
                slot.stop();
                if let Ok(mut run) = slot.run.try_lock() {
                    *run = None;
                }
            }
        }
    }
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        for slot in self.sessions.lock().unwrap().values() {
            slot.stop();
            if let Ok(mut run) = slot.run.try_lock() {
                *run = None;
            }
        }
    }
    pub(super) fn slot(&self, config: &ClaudeCodeConfig) -> Result<Arc<Slot>, ()> {
        if self.closed.load(Ordering::Acquire) {
            return Err(());
        }
        let mut sessions = self.sessions.lock().unwrap();
        let key = (
            config.binding.clone(),
            config.session.clone().unwrap_or_default(),
        );
        if let Some(slot) = sessions.get(&key) {
            return Ok(slot.clone());
        }
        sessions.retain(|_, slot| match slot.run.try_lock() {
            Ok(run) => run.is_some() || slot.is(SlotStatus::Cancelled),
            Err(_) => true,
        });
        let retained = sessions
            .values()
            .filter(|slot| {
                !slot.is(SlotStatus::Cancelled)
                    && match slot.run.try_lock() {
                        Ok(run) => run.is_some(),
                        Err(_) => true,
                    }
            })
            .count();
        if retained >= 64 {
            return Err(());
        }
        let (stop, _) = tokio::sync::watch::channel(false);
        let slot = Arc::new(Slot {
            run: AsyncMutex::new(None),
            stop,
            status: AtomicU8::new(SlotStatus::Ready as u8),
            control: Mutex::new(None),
            session: config.session.clone(),
            calls: Mutex::new(HashSet::new()),
            invalid_results: self.invalid_results.clone(),
        });
        let weak = Arc::downgrade(&slot);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(IDLE).await;
                let Some(slot) = weak.upgrade() else {
                    break;
                };
                if let Ok(mut run) = slot.run.try_lock()
                    && run.as_ref().is_some_and(|run| run.idle_for(IDLE))
                {
                    if slot.is(SlotStatus::AwaitingTools) {
                        slot.stop();
                    }
                    *run = None;
                }
            }
        });
        if config.session.is_some() {
            sessions.insert(key, slot.clone());
        }
        Ok(slot)
    }
}
impl Drop for ClaudeCodePool {
    fn drop(&mut self) {
        self.shutdown();
    }
}
pub(super) struct Lease<'a> {
    slot: &'a Slot,
    completed: bool,
}
impl Lease<'_> {
    pub(super) fn complete(&mut self, awaiting_tools: bool) -> Result<(), ()> {
        self.slot.set_status(if awaiting_tools {
            SlotStatus::AwaitingTools
        } else {
            SlotStatus::Ready
        })?;
        self.completed = true;
        Ok(())
    }
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.slot.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_cannot_be_overwritten_by_a_late_tool_or_completion() {
        let pool = ClaudeCodePool::new();
        let slot = pool
            .slot(&ClaudeCodeConfig {
                executable: PathBuf::from("unused"),
                config_dir: None,
                session: Some("session".into()),
                binding: "binding".into(),
                cache_scope: None,
            })
            .unwrap();
        slot.record_call("call".into()).unwrap();
        pool.cancel_session("session");

        assert!(slot.await_tools().is_err());
        assert!(slot.set_status(SlotStatus::Ready).is_err());
        assert_eq!(pool.continuation("session"), Continuation::Invalidated);
        assert!(
            pool.validate_result_ids("session", &["call".into()])
                .is_err()
        );
    }
}
