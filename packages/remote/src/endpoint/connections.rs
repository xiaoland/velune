use crate::{
    RemoteError, Result,
    paths::{ConnectionSlot, ObservedConnection},
};
use iroh::endpoint::Connection;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

struct RegisteredConnection {
    incoming: bool,
    mesh: bool,
    slot: Arc<ConnectionSlot>,
}
pub(super) struct Connections {
    entries: Mutex<HashMap<u64, RegisteredConnection>>,
    next_id: AtomicU64,
}

impl Default for Connections {
    fn default() -> Self {
        Self {
            entries: Mutex::default(),
            next_id: AtomicU64::new(1),
        }
    }
}

impl Connections {
    pub(super) fn register(
        &self,
        connection: Connection,
        incoming: bool,
        mesh: bool,
    ) -> Result<(u64, Arc<ConnectionSlot>)> {
        let mut connections = self.entries.lock().map_err(|_| RemoteError::Unavailable)?;
        if connections.len() >= 128 {
            connection.close(2u8.into(), b"capacity");
            return Err(RemoteError::Capacity);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let slot = ConnectionSlot::new(ObservedConnection::new(connection));
        connections.insert(
            id,
            RegisteredConnection {
                incoming,
                mesh,
                slot: slot.clone(),
            },
        );
        Ok((id, slot))
    }
    pub(super) fn remove(&self, id: u64) {
        if let Ok(mut connections) = self.entries.lock() {
            connections.remove(&id);
        }
    }
    #[cfg(all(feature = "diagnostics", debug_assertions))]
    pub(super) fn traffic_slots(&self) -> Vec<(u64, bool, bool, Arc<ConnectionSlot>)> {
        self.entries
            .lock()
            .map(|entries| {
                entries
                    .iter()
                    .map(|(&id, entry)| (id, entry.incoming, entry.mesh, entry.slot.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }
    pub(super) fn close_incoming(&self) {
        if let Ok(connections) = self.entries.lock() {
            for connection in connections
                .values()
                .filter(|value| value.incoming && !value.mesh)
            {
                connection.slot.close(b"ingress closed");
            }
        }
    }
    pub(super) fn revoke_member(&self, peer: &str) {
        if let Ok(connections) = self.entries.lock() {
            for connection in connections
                .values()
                .filter(|value| value.slot.status().peer_id == peer)
            {
                connection.slot.close(b"authorization revoked");
            }
        }
    }
    #[cfg(test)]
    pub(super) fn block_outgoing_for_test(&self, peer: &str) -> Result<()> {
        let connections = self.entries.lock().map_err(|_| RemoteError::Unavailable)?;
        for registered in connections
            .values()
            .filter(|entry| !entry.incoming && entry.slot.status().peer_id == peer)
        {
            registered.slot.close(b"synthetic source topology block");
        }
        Ok(())
    }

    pub(super) fn close_all(&self) {
        if let Ok(connections) = self.entries.lock() {
            for connection in connections.values() {
                connection.slot.close(b"network generation closed");
            }
        }
    }
    pub(super) fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clear();
    }
}
