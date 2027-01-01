//! Whether the last turn of a listed conversation failed.
//!
//! The answer comes from the tail of a native session file, so the owner never
//! computes it. Page builds read the flags the history worker last observed and
//! note the conversations they still lack. Once the list changes, the same
//! conversations are read again.

use super::*;
use crate::service::WorkerContext;
use std::sync::Mutex;
use velune_agent_runtime::activity::{
    self, LastTurnFailure, SessionFormat, SessionStore, Signature,
};

type Signatures = Arc<Mutex<BTreeMap<PathBuf, (Signature, LastTurnFailure)>>>;

#[derive(Default)]
pub(super) struct TurnFailures {
    /// `None` marks a conversation whose session file cannot be located.
    flags: HashMap<String, Option<LastTurnFailure>>,
    /// The native address of every conversation asked for, read or not.
    addresses: HashMap<String, (String, String)>,
    wanted: BTreeSet<String>,
    signatures: Signatures,
    /// The list changed after the flags were read.
    stale: bool,
    in_flight: bool,
}

struct TurnItem {
    conversation_id: String,
    native_id: String,
    pi_path: Option<PathBuf>,
}

struct RuntimeTurns {
    store: SessionStore,
    items: Vec<TurnItem>,
}

pub(crate) struct TurnFailureRead {
    runtimes: Vec<RuntimeTurns>,
    signatures: Signatures,
}

pub(crate) struct LoadedTurnFailures {
    flags: Vec<(String, Option<LastTurnFailure>)>,
}

impl TurnFailureRead {
    pub(crate) fn load(self, _: &WorkerContext) -> LoadedTurnFailures {
        let mut flags = Vec::new();
        for RuntimeTurns { store, items } in self.runtimes {
            let paths = if store.format == SessionFormat::Pi {
                HashMap::new()
            } else {
                store.paths()
            };
            for item in items {
                let path = match store.format {
                    SessionFormat::Pi => item.pi_path,
                    _ => paths.get(&item.native_id).cloned(),
                };
                let failed = path.and_then(|path| {
                    let signature = activity::signature(&path)?;
                    let mut known = self.signatures.lock().expect("turn failure signatures");
                    Some(match known.get(&path) {
                        Some((at, scan)) if *at == signature => scan.clone(),
                        _ => {
                            let scan = activity::scan_last_turn_failure(store.format, &path);
                            known.insert(path, (signature, scan.clone()));
                            scan
                        }
                    })
                });
                flags.push((item.conversation_id, failed));
            }
        }
        LoadedTurnFailures { flags }
    }
}

impl CoreRuntime {
    /// The worker's last tail-scan answer: outer `None` means not read yet,
    /// inner `None` means the file could not be located.
    pub(super) fn turn_failure_scan(
        &self,
        conversation_id: &str,
    ) -> Option<Option<LastTurnFailure>> {
        self.turn_failures
            .borrow()
            .flags
            .get(conversation_id)
            .cloned()
    }

    /// Failure flags already observed for these conversations. The rest are noted
    /// for the next read.
    pub(super) fn observed_failed_turns<'a>(
        &self,
        conversations: impl Iterator<Item = &'a ConversationSummary>,
    ) -> HashMap<String, bool> {
        let mut found = HashMap::new();
        for conversation in conversations {
            if let Some(current) = self.listed_failure_is_current(conversation) {
                found.insert(conversation.id.clone(), current);
                continue;
            }
            let flag = self
                .turn_failures
                .borrow()
                .flags
                .get(&conversation.id)
                .cloned();
            match flag {
                Some(Some(scan)) => {
                    found.insert(conversation.id.clone(), scan.failed);
                }
                Some(None) => {}
                None => {
                    let address = self.native_segment(conversation);
                    let mut turns = self.turn_failures.borrow_mut();
                    if turns.wanted.insert(conversation.id.clone()) {
                        turns.addresses.insert(conversation.id.clone(), address);
                    }
                }
            }
        }
        found
    }

    /// The list was read again, so earlier flags may be out of date.
    pub(crate) fn mark_turn_failures_stale(&self) {
        self.turn_failures.borrow_mut().stale = true;
    }

    pub(crate) fn prepare_turn_failure_read(&self) -> Option<TurnFailureRead> {
        let mut turns = self.turn_failures.borrow_mut();
        if turns.in_flight || (!turns.stale && turns.wanted.is_empty()) {
            return None;
        }
        let addresses: Vec<_> = turns
            .addresses
            .iter()
            .map(|(id, address)| (id.clone(), address.clone()))
            .collect();
        turns.wanted.clear();
        turns.stale = false;
        drop(turns);
        let mut stores = BTreeMap::<String, Option<RuntimeTurns>>::new();
        let mut unlocated = Vec::new();
        for (id, (runtime_id, native_id)) in addresses {
            let Some(turns) = stores
                .entry(runtime_id.clone())
                .or_insert_with(|| {
                    let runtime = self
                        .resolve_runtime_address(&runtime_id)
                        .configured_instance()
                        .ok()?;
                    Some(RuntimeTurns {
                        store: self.session_store(runtime)?,
                        items: Vec::new(),
                    })
                })
                .as_mut()
            else {
                unlocated.push(id);
                continue;
            };
            let pi_path = (turns.store.format == SessionFormat::Pi)
                .then(|| {
                    let runtime = self
                        .resolve_runtime_address(&runtime_id)
                        .configured_instance()
                        .ok()?;
                    let reference = format!("{runtime_id}:{native_id}");
                    match self.indexed_pi_path(runtime, &reference) {
                        Some(path) => Some(path),
                        None if history::pi_session_id(&native_id).is_none() => {
                            Some(PathBuf::from(&native_id))
                        }
                        None => None,
                    }
                })
                .flatten();
            turns.items.push(TurnItem {
                conversation_id: id,
                native_id,
                pi_path,
            });
        }
        let runtimes: Vec<_> = stores.into_values().flatten().collect();
        let mut turns = self.turn_failures.borrow_mut();
        turns
            .flags
            .extend(unlocated.into_iter().map(|id| (id, None)));
        if runtimes.is_empty() {
            return None;
        }
        turns.in_flight = true;
        Some(TurnFailureRead {
            runtimes,
            signatures: turns.signatures.clone(),
        })
    }

    /// Records what the worker read. Returns whether any flag a page shows changed.
    pub(crate) fn install_turn_failures(&self, loaded: LoadedTurnFailures) -> bool {
        let mut turns = self.turn_failures.borrow_mut();
        turns.in_flight = false;
        let mut changed = false;
        for (id, scan) in loaded.flags {
            turns.wanted.remove(&id);
            changed |= turns.flags.insert(id, scan.clone()) != Some(scan);
        }
        changed
    }

    pub(crate) fn abandon_turn_failure_read(&self) {
        let mut turns = self.turn_failures.borrow_mut();
        turns.in_flight = false;
        turns.stale = true;
    }

    pub(crate) fn turn_failures_pending(&self) -> bool {
        let turns = self.turn_failures.borrow();
        !turns.in_flight && (turns.stale || !turns.wanted.is_empty())
    }
}
