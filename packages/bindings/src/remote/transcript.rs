use crate::BindingError;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, MutexGuard},
};
use velune_application_api::{
    ChangeNotice, ClientViewId, Command, ConversationChange, DeliveredSnapshot,
    MAX_WATCHED_CONVERSATIONS, Response, SnapshotUpdate, TranscriptCursor,
    transcript_wire::{FULL_SNAPSHOT, WireUpdate},
};

#[cfg(feature = "local-runtime")]
use velune_application_api::transcript_wire::{WireChange, WireNotice};

mod state;
use state::State;

const MAX_CACHED_VIEWS: usize = 32;
const MAX_CACHED_BYTES: usize = 32 * 1024 * 1024;

/// Decoding bases only. A controller may keep this in memory across endpoint
/// shutdowns without retaining a connection, an editor revision or permission.
#[derive(Default, uniffi::Object)]
pub struct VeluneTranscriptCache {
    inner: Mutex<Cache>,
}

#[uniffi::export]
impl VeluneTranscriptCache {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn forget(&self, peer_id: String) -> Result<(), BindingError> {
        self.lock()?.forget(&peer_id);
        Ok(())
    }
}

impl VeluneTranscriptCache {
    pub(super) fn lock(&self) -> Result<MutexGuard<'_, Cache>, BindingError> {
        self.inner.lock().map_err(|_| BindingError::unavailable())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum View {
    #[cfg(feature = "local-runtime")]
    Host(ClientViewId),
    Controller {
        local: String,
        peer: String,
        incarnation: String,
        view: ClientViewId,
    },
}

#[derive(Clone, PartialEq, Eq)]
struct Key {
    view: View,
    runtime: String,
    conversation: String,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: VecDeque<CachedView>,
}

struct CachedView {
    key: Key,
    current: Arc<State>,
    previous: Option<Arc<State>>,
}

/// A control reply can carry a newer full snapshot. Keep it as a decoding
/// base without turning a write into a replayable transcript read.
pub(super) struct Receipt(Key);

impl Receipt {
    pub(super) fn prepare(command: &Command, view: impl FnOnce() -> View) -> Option<Self> {
        let (runtime, conversation) = match command {
            Command::CancelObservedTurn {
                runtime_id,
                conversation_id,
                ..
            }
            | Command::ReplyRuntimeInteraction {
                runtime_id,
                conversation_id,
                ..
            } => (runtime_id, conversation_id),
            _ => return None,
        };
        Some(Self(Key {
            view: view(),
            runtime: runtime.clone(),
            conversation: conversation.clone(),
        }))
    }

    fn prior(&self, cache: &Cache) -> Option<Arc<State>> {
        Some(cache.get(&self.0)?.current.clone())
    }

    pub(super) fn retained(
        &self,
        cache: &VeluneTranscriptCache,
    ) -> Option<velune_remote::RetainedMessages> {
        let state = self.prior(&*cache.lock().ok()?)?;
        state.retained()
    }

    pub(super) fn record(self, cache: &VeluneTranscriptCache, response: &Response) {
        let result = match response {
            Response::Cancel(result) | Response::ReplyRuntimeInteraction(result) => result,
            _ => return,
        };
        let Some(snapshot) = &result.snapshot else {
            return;
        };
        // An evicted view must not return because a late reply arrived.
        // Never turn a successful command into a failure if caching fails.
        if snapshot.conversation.id == self.0.conversation
            && snapshot.conversation.runtime_id == self.0.runtime
            && let Some((state, _)) = State::record(snapshot, None, false)
            && let Ok(mut cache) = cache.lock()
            && cache.get(&self.0).is_some()
        {
            cache.install(self.0, state);
        }
    }
}

impl Cache {
    pub(super) fn forget(&mut self, peer_id: &str) {
        self.entries.retain(|entry| {
            !matches!(
                &entry.key.view, View::Controller { peer, .. } if peer == peer_id
            )
        });
    }

    fn get(&self, key: &Key) -> Option<&CachedView> {
        self.entries.iter().find(|entry| entry.key == *key)
    }

    fn install(&mut self, key: Key, state: State) {
        let mut previous = None;
        if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
            let current = self.entries[index].current.cursor;
            if (current.generation, current.sequence)
                > (state.cursor.generation, state.cursor.sequence)
            {
                return;
            }
            let old = self
                .entries
                .remove(index)
                .expect("cached transcript position");
            // An update and a long poll can leave with the same cursor but reach
            // the host in either order. A window change invalidates both bases.
            if current.generation == state.cursor.generation {
                previous = if current == state.cursor {
                    old.previous
                } else {
                    Some(old.current)
                };
            }
        }
        if state.bytes > MAX_CACHED_BYTES {
            return;
        }
        self.entries.push_front(CachedView {
            key,
            current: Arc::new(state),
            previous,
        });
        self.entries.truncate(MAX_CACHED_VIEWS);

        // Current bases keep priority. The second cursor uses only spare space
        // inside the same byte budget, even when payloads share allocations.
        let mut remaining = MAX_CACHED_BYTES;
        let mut reserve = |bytes| {
            let Some(left) = remaining.checked_sub(bytes) else {
                return false;
            };
            remaining = left;
            true
        };
        self.entries.retain(|entry| reserve(entry.current.bytes));
        for entry in &mut self.entries {
            entry.previous.take_if(|base| !reserve(base.bytes));
        }
    }
}

struct Watch {
    key: Key,
    requested: TranscriptCursor,
    sent: TranscriptCursor,
    base: Option<Arc<State>>,
}

pub(super) struct Exchange {
    watches: Vec<Watch>,
    seed: Option<Key>,
}

pub(super) fn tracks(command: &Command) -> bool {
    match command {
        Command::AwaitChanges { conversations, .. } => {
            (1..=MAX_WATCHED_CONVERSATIONS).contains(&conversations.len())
        }
        Command::ReadSnapshotUpdate { .. }
        | Command::ReadConversation { .. }
        | Command::OpenConversation { .. }
        | Command::ReadSnapshot { .. }
        | Command::ReadConversationHistoryPage { retain: true, .. } => true,
        _ => false,
    }
}

impl Exchange {
    pub(super) fn prepare(
        cache: &Cache,
        view: &View,
        command: &mut Command,
        force_full: bool,
    ) -> Self {
        let mut watches = Vec::new();
        let mut seed = None;
        let key = |runtime: &str, conversation: &str| Key {
            view: view.clone(),
            runtime: runtime.into(),
            conversation: conversation.into(),
        };
        let mut watch = |runtime: &str, conversation: &str, since: &mut TranscriptCursor| {
            let key = key(runtime, conversation);
            let base = if force_full {
                None
            } else {
                cache.get(&key).and_then(|entry| {
                    std::iter::once(&entry.current)
                        .chain(&entry.previous)
                        .find(|state| state.cursor == *since)
                        .cloned()
                })
            };
            let requested = *since;
            *since = base.as_ref().map_or(FULL_SNAPSHOT, |state| state.cursor);
            watches.push(Watch {
                key,
                requested,
                sent: *since,
                base,
            });
        };
        match command {
            Command::AwaitChanges { conversations, .. } => {
                for query in conversations {
                    watch(&query.runtime_id, &query.conversation_id, &mut query.since);
                }
            }
            Command::ReadSnapshotUpdate {
                runtime_id,
                conversation_id,
                since,
            } => {
                watch(runtime_id, conversation_id, since);
            }
            Command::ReadConversation {
                runtime_id,
                conversation_id,
            }
            | Command::OpenConversation {
                runtime_id,
                conversation_id,
            }
            | Command::ReadSnapshot {
                runtime_id,
                conversation_id,
            }
            | Command::ReadConversationHistoryPage {
                runtime_id,
                conversation_id,
                retain: true,
                ..
            } => {
                seed = Some(key(runtime_id, conversation_id));
            }
            _ => {}
        }
        Self { watches, seed }
    }

    fn take_watch(
        &mut self,
        runtime: &str,
        conversation: &str,
        sent: TranscriptCursor,
    ) -> Option<Watch> {
        let index = self.watches.iter().position(|watch| {
            watch.key.runtime == runtime
                && watch.key.conversation == conversation
                && watch.sent == sent
        })?;
        Some(self.watches.remove(index))
    }

    fn seed(&self, cache: &mut Cache, response: &Response) {
        let Some(key) = &self.seed else { return };
        let snapshot = match response {
            Response::ReadConversation(result)
            | Response::OpenConversation(result)
            | Response::ReadSnapshot(result) => result.snapshot.as_ref(),
            Response::ReadConversationHistoryPage(page) => page.as_ref().map(|page| &page.snapshot),
            _ => None,
        };
        if let Some((state, _)) = snapshot.and_then(|snapshot| State::record(snapshot, None, false))
        {
            cache.install(key.clone(), state);
        }
    }

    #[cfg(feature = "local-runtime")]
    pub(super) fn encode(mut self, cache: &mut Cache, response: Response) -> Option<Response> {
        Some(match response {
            Response::ReadSnapshotUpdate(update) => {
                Response::ReadRemoteSnapshotUpdate(self.watches.pop()?.encode(cache, update))
            }
            Response::AwaitChanges(notice) => {
                let mut conversations = Vec::with_capacity(notice.conversations.len());
                for change in notice.conversations {
                    let watch =
                        self.take_watch(&change.runtime_id, &change.conversation_id, change.since)?;
                    let update = watch.encode(cache, change.update);
                    conversations.push(WireChange {
                        runtime_id: change.runtime_id,
                        conversation_id: change.conversation_id,
                        since: watch.requested,
                        update,
                        observation: change.observation,
                    });
                }
                Response::AwaitRemoteChanges(WireNotice {
                    list: notice.list,
                    composer: notice.composer,
                    conversations,
                    topics: notice.topics,
                })
            }
            response => {
                self.seed(cache, &response);
                response
            }
        })
    }

    pub(super) fn decode(mut self, cache: &mut Cache, response: Response) -> Option<Response> {
        Some(match response {
            Response::ReadRemoteSnapshotUpdate(update) => {
                Response::ReadSnapshotUpdate(self.watches.pop()?.decode(cache, update)?)
            }
            Response::AwaitRemoteChanges(notice) => {
                let mut conversations = Vec::with_capacity(notice.conversations.len());
                for change in notice.conversations {
                    let watch =
                        self.take_watch(&change.runtime_id, &change.conversation_id, change.since)?;
                    let update = watch.decode(cache, change.update)?;
                    conversations.push(ConversationChange {
                        runtime_id: change.runtime_id,
                        conversation_id: change.conversation_id,
                        since: watch.requested,
                        update,
                        observation: change.observation,
                    });
                }
                Response::AwaitChanges(ChangeNotice {
                    list: notice.list,
                    composer: notice.composer,
                    conversations,
                    topics: notice.topics,
                })
            }
            response => {
                self.seed(cache, &response);
                response
            }
        })
    }
}

impl Watch {
    #[cfg(feature = "local-runtime")]
    fn encode(&self, cache: &mut Cache, update: SnapshotUpdate) -> WireUpdate {
        if let SnapshotUpdate::Changed { snapshot } = &update
            && let Some((state, delta)) = State::record(snapshot, self.base.as_deref(), true)
        {
            cache.install(self.key.clone(), state);
            if let Some(delta) = delta {
                return WireUpdate::Delta(Box::new(delta));
            }
        }
        WireUpdate::Snapshot(Box::new(update))
    }

    fn decode(&self, cache: &mut Cache, update: WireUpdate) -> Option<SnapshotUpdate> {
        match update {
            WireUpdate::Snapshot(update) => {
                if let SnapshotUpdate::Changed { snapshot } = update.as_ref() {
                    self.record(cache, snapshot)?;
                }
                Some(*update)
            }
            WireUpdate::Delta(delta) => {
                let (state, snapshot) = self.base.as_ref()?.apply(*delta)?;
                cache.install(self.key.clone(), state);
                Some(SnapshotUpdate::Changed { snapshot })
            }
        }
    }

    fn record(&self, cache: &mut Cache, snapshot: &DeliveredSnapshot) -> Option<()> {
        let (state, _) = State::record(snapshot, self.base.as_deref(), false)?;
        cache.install(self.key.clone(), state);
        Some(())
    }
}

#[cfg(all(test, feature = "local-runtime"))]
pub(super) mod tests;
