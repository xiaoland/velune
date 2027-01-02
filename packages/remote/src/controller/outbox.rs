//! Commands accepted by the controller before a connection exists. The host's
//! request ledger, not a second send with a fresh ID, owns replay protection.
use super::*;
use crate::identity::{atomic_write, random_id, read_private};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use velune_application_api::{ComposedTurn, SendQueueOperation};

mod delivery;

const LIMIT: usize = 128;
const ATTEMPTS: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum OutboxKind {
    Send,
    Queue,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum OutboxPhase {
    Waiting,
    Delivering,
    Retrying,
    Rejected,
    Uncertain,
}

#[derive(Clone, uniffi::Record)]
pub struct OutboxItem {
    pub id: String,
    pub peer_id: String,
    pub conversation_id: String,
    pub title: String,
    pub kind: OutboxKind,
    pub phase: OutboxPhase,
    pub preview: String,
    pub detail: Option<String>,
    pub attempts: u8,
    pub max_attempts: u8,
    pub can_cancel: bool,
    pub needs_attention: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Entry {
    id: String,
    peer: String,
    pairing: ContactConfirmation,
    title: String,
    command: Command,
    request: Option<RequestId>,
    attempts: u8,
    phase: OutboxPhase,
    detail: Option<String>,
}

struct Action<'a> {
    conversation: &'a str,
    kind: OutboxKind,
    turn: Option<&'a ComposedTurn>,
}

fn action(command: &Command) -> Result<Action<'_>> {
    let (conversation, kind, turn) = match command {
        Command::SendTurn {
            conversation_id,
            turn,
            submission_id: None,
            ..
        } => (conversation_id, OutboxKind::Send, Some(turn)),
        Command::EditSendQueue {
            conversation_id,
            operation: SendQueueOperation::Add { turn, .. },
            submission_id: None,
            ..
        } => (conversation_id, OutboxKind::Queue, Some(turn)),
        Command::CancelObservedTurn {
            conversation_id,
            turn_id,
            ..
        } if !turn_id.is_empty() => (conversation_id, OutboxKind::Stop, None),
        _ => return Err(RemoteError::Configuration),
    };
    if conversation.is_empty()
        || turn.is_some_and(|t| {
            t.text.trim().is_empty() && t.attachments.is_empty()
                || t.attachments.iter().any(|a| !a.starts_with("composer:"))
        })
    {
        return Err(RemoteError::Configuration);
    }
    Ok(Action {
        conversation,
        kind,
        turn,
    })
}

impl Entry {
    fn action(&self) -> Action<'_> {
        action(&self.command).expect("validated outbox command")
    }
    fn terminal(&self) -> bool {
        matches!(self.phase, OutboxPhase::Rejected | OutboxPhase::Uncertain)
    }
    fn item(&self) -> OutboxItem {
        let action = self.action();
        OutboxItem {
            id: self.id.clone(),
            peer_id: self.peer.clone(),
            conversation_id: action.conversation.into(),
            title: self.title.clone(),
            kind: action.kind,
            phase: self.phase,
            preview: action
                .turn
                .map(|t| t.text.chars().take(160).collect())
                .unwrap_or_default(),
            detail: self.detail.clone(),
            attempts: self.attempts,
            max_attempts: ATTEMPTS,
            can_cancel: self.request.is_none() && !self.terminal(),
            needs_attention: self.terminal(),
        }
    }
}

// Keep prompts out of the pairing file, state exports, logs and diagnostics.
// Publish a new list only after the private file has been atomically replaced.
pub(crate) struct Outbox {
    path: Option<PathBuf>,
    entries: Mutex<Result<Vec<Entry>>>,
}

impl Outbox {
    pub(crate) fn open(state: Option<&Path>) -> Self {
        let path = state.map(|p| p.as_os_str().to_owned()).map(|mut raw| {
            raw.push(".outbox");
            PathBuf::from(raw)
        });
        let entries = path.as_deref().map_or_else(|| Ok(vec![]), Self::load);
        Self {
            path,
            entries: Mutex::new(entries),
        }
    }

    fn load(path: &Path) -> Result<Vec<Entry>> {
        let bytes = match read_private(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(_) => return Err(RemoteError::StateStorage),
        };
        let mut entries: Vec<Entry> =
            serde_json::from_slice(&bytes).map_err(|_| RemoteError::StateStorage)?;
        for entry in &mut entries {
            action(&entry.command)?;
            if entry.phase == OutboxPhase::Delivering {
                entry.phase = if entry.attempts >= ATTEMPTS {
                    OutboxPhase::Uncertain
                } else {
                    OutboxPhase::Retrying
                };
            }
        }
        Ok(entries)
    }

    fn read<T>(&self, f: impl FnOnce(&[Entry]) -> T) -> Result<T> {
        let lock = self.entries.lock().map_err(|_| RemoteError::StateStorage)?;
        Ok(f(lock.as_ref().map_err(|e| *e)?))
    }

    fn update<T>(
        &self,
        store: &DeviceStore,
        f: impl FnOnce(&mut Vec<Entry>) -> Result<T>,
    ) -> Result<T> {
        let mut lock = self.entries.lock().map_err(|_| RemoteError::StateStorage)?;
        let entries = lock.as_mut().map_err(|e| *e)?;
        let mut next = entries.clone();
        let result = f(&mut next)?;
        if let Some(path) = &self.path {
            let bytes = serde_json::to_vec(&next).map_err(|_| RemoteError::StateStorage)?;
            if bytes.len() > 1024 * 1024 {
                return Err(RemoteError::Capacity);
            }
            atomic_write(path, &bytes).map_err(|_| RemoteError::StateStorage)?;
        }
        *entries = next;
        drop(lock);
        store.touch();
        Ok(result)
    }

    pub(crate) fn items(&self) -> Vec<OutboxItem> {
        self.read(|entries| entries.iter().map(Entry::item).collect())
            .unwrap_or_default()
    }

    pub(crate) fn revoke(&self, store: &DeviceStore, peer: &str) -> Result<()> {
        if self.read(|entries| entries.iter().any(|e| e.peer == peer && !e.terminal()))? {
            self.update(store, |entries| {
                for entry in entries
                    .iter_mut()
                    .filter(|e| e.peer == peer && !e.terminal())
                {
                    entry.phase = if entry.request.is_some() {
                        OutboxPhase::Uncertain
                    } else {
                        OutboxPhase::Rejected
                    };
                    entry.detail = Some("设备配对已更改".into());
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(crate) fn forget(&self, store: &DeviceStore, peer: &str) -> Result<()> {
        if self.read(|entries| entries.iter().any(|e| e.peer == peer))? {
            self.update(store, |entries| {
                entries.retain(|e| e.peer != peer);
                Ok(())
            })?;
        }
        Ok(())
    }
}

impl RemoteAccessService {
    pub fn enqueue_operation(
        self: &Arc<Self>,
        peer: &str,
        title: String,
        command: Command,
    ) -> Result<String> {
        let controller = self.controller(peer)?;
        let access = self.state.access()?;
        let store = &self.state.store;
        let contact = store.contact(peer)?;
        if access.closed
            || contact.paused
            || !contact.hosts_sessions
            || !store.is_member(peer)?
            || !matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
            || controller.status()?.phase == ControllerPhase::Blocked
        {
            return Err(RemoteError::Unauthorized);
        }
        let conversation = action(&command)?.conversation.to_owned();
        let id = random_id()?;
        store.outbox.update(store, |entries| {
            if let Command::CancelObservedTurn { turn_id, .. } = &command &&
                entries.iter().any(|entry| entry.peer == peer && !entry.terminal() &&
                    entry.action().conversation == conversation &&
                    matches!(&entry.command, Command::CancelObservedTurn { turn_id: prior, .. } if prior == turn_id)) {
                return Err(RemoteError::RequestIdConflict);
            }
            if entries.len() >= LIMIT { return Err(RemoteError::Capacity); }
            entries.push(Entry {
                id: id.clone(), peer: peer.into(), pairing: contact.confirmation,
                title: title.chars().take(120).collect(), command, request: None,
                attempts: 0, phase: OutboxPhase::Waiting, detail: None,
            });
            // Reserve space for recovery IDs and diagnostics before accepting input.
            if serde_json::to_vec(&entries).map_err(|_| RemoteError::StateStorage)?.len() > 512 * 1024 {
                return Err(RemoteError::Capacity);
            }
            Ok(())
        })?;
        drop(access);
        controller.schedule_outbox();
        Ok(id)
    }

    pub fn remove_outbox_item(&self, id: &str) -> Result<()> {
        let store = &self.state.store;
        store.outbox.update(store, |entries| {
            let index = entries
                .iter()
                .position(|e| e.id == id)
                .ok_or(RemoteError::InvalidRequestId)?;
            let entry = &entries[index];
            if entry.request.is_some() && !entry.terminal() {
                return Err(RemoteError::RequestIdConflict);
            }
            entries.remove(index);
            Ok(())
        })
    }

    pub fn outbox_text(&self, id: &str) -> Result<String> {
        self.state.store.outbox.read(|entries| {
            entries
                .iter()
                .find(|e| e.id == id)
                .and_then(|e| e.action().turn)
                .map(|t| t.text.clone())
                .ok_or(RemoteError::InvalidRequestId)
        })?
    }
}
