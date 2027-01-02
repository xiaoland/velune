use crate::{
    identity::atomic_write,
    trust::{ExecutionCapability, TrustBundle, TrustContact, TrustState},
    *,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use velune_application_api::{CommandKind, ExecutionContext};

mod trust;
use trust::{
    exclude_member, issuer_owned, member_projection, reconcile_local_trust, refresh_hosts_sessions,
};

mod disk;
mod pending;
pub(crate) use disk::backup_state;

const MAX_PENDING: usize = 256;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DeviceLocator {
    pub relay_urls: Vec<String>,
    pub direct_addresses: Vec<std::net::SocketAddr>,
    pub lookup_urls: Vec<String>,
}
impl DeviceLocator {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.relay_urls.len() > 16
            || self.direct_addresses.len() > 32
            || self.lookup_urls.len() > 4
        {
            return Err(RemoteError::Configuration);
        }
        for url in self.relay_urls.iter().chain(self.lookup_urls.iter()) {
            crate::endpoint::validate_relay_url(url)?;
        }
        Ok(())
    }
    pub(crate) fn address(&self, peer: &str) -> Result<iroh::EndpointAddr> {
        self.validate()?;
        let mut address = iroh::EndpointAddr::new(parse_peer(peer)?);
        for url in &self.relay_urls {
            address = address.with_relay_url(url.parse().map_err(|_| RemoteError::Configuration)?);
        }
        for ip in &self.direct_addresses {
            address = address.with_ip_addr(*ip);
        }
        Ok(address)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "state", rename_all = "camelCase", deny_unknown_fields)]
pub enum ContactConfirmation {
    Pending { attempt_id: String },
    Confirmed { attempt_id: String },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum LocatorSource {
    PairingOffer,
    AuthenticatedPeer,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DeviceContact {
    pub peer_id: String,
    pub name: String,
    pub locator: DeviceLocator,
    pub confirmation: ContactConfirmation,
    pub paused: bool,
    pub locator_source: LocatorSource,
    /// Derived, never persisted: the peer is a trust member that hosts agent sessions.
    /// Recomputed by `refresh_hosts_sessions` on every load and change.
    #[serde(skip)]
    pub hosts_sessions: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct IncomingControlGrant {
    pub peer_id: String,
    pub name: String,
    pub attempt_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DeviceMember {
    pub peer_id: String,
    pub name: String,
    pub can_execute: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum PendingStatus {
    Recorded,
    Running,
    Completed,
    BusinessFailed,
    TransportFailed,
    Unknown,
    ResultExpired,
    ServerRestarted,
}
impl PendingStatus {
    pub(crate) fn is_determined(self) -> bool {
        matches!(self, Self::Completed | Self::BusinessFailed)
    }
}
#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct PendingOperation {
    pub peer_id: String,
    pub request_id: RequestId,
    pub view: String,
    pub execution: ExecutionContext,
    pub kind: CommandKind,
    pub runtime_id: Option<String>,
    pub conversation_id: Option<String>,
    pub status: PendingStatus,
}
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct ConfigurationResetNotice {
    pub id: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredState {
    version: u16,
    control_ingress: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    port_forward_ingress: bool,
    contacts: BTreeMap<String, DeviceContact>,
    grants: BTreeMap<String, IncomingControlGrant>,
    pending_pairings: BTreeMap<String, PendingPairing>,
    pending: Vec<PendingOperation>,
    reset_notice: Option<ConfigurationResetNotice>,
    legacy_reset_recorded: bool,
    trust: TrustState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp_gateway: Option<crate::McpGatewayConfig>,
    #[serde(default, skip_serializing_if = "revision_is_zero")]
    mcp_gateway_revision: u64,
    #[serde(default, skip_serializing_if = "revision_is_zero")]
    mcp_gateway_identity_revision: u64,
}

fn revision_is_zero(revision: &u64) -> bool {
    *revision == 0
}
impl Default for StoredState {
    fn default() -> Self {
        Self {
            version: disk::VERSION,
            control_ingress: true,
            port_forward_ingress: false,
            contacts: BTreeMap::new(),
            grants: BTreeMap::new(),
            pending_pairings: BTreeMap::new(),
            pending: Vec::new(),
            reset_notice: None,
            legacy_reset_recorded: false,
            trust: TrustState::default(),
            mcp_gateway: None,
            mcp_gateway_revision: 0,
            mcp_gateway_identity_revision: 0,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PendingPairing {
    pub attempt_id: String,
}
#[derive(Clone)]
pub struct DeviceStoreSnapshot {
    pub port_forward_ingress: bool,
    pub members: Vec<DeviceMember>,
    pub contacts: Vec<DeviceContact>,
    pub incoming_grants: Vec<IncomingControlGrant>,
    pub pending: Vec<PendingOperation>,
    pub reset_notice: Option<ConfigurationResetNotice>,
}
pub struct DeviceStore {
    pub(crate) outbox: Outbox,
    pub(crate) network_settings: crate::settings::SettingsStore,
    path: Option<PathBuf>,
    state: Mutex<StoredState>,
    signing_key: Mutex<Option<iroh::SecretKey>>,
    write_failed: AtomicBool,
    changed: tokio::sync::watch::Sender<u64>,
    trust_changed: tokio::sync::watch::Sender<u64>,
}
impl DeviceStore {
    #[cfg(all(feature = "diagnostics", debug_assertions))]
    pub(crate) fn traffic_probe_path(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .map(|path| path.with_file_name("network-traffic.jsonl"))
    }

    #[cfg(all(feature = "diagnostics", debug_assertions))]
    pub(crate) fn without_relay_address_discovery(&self) -> bool {
        self.path
            .as_ref()
            .is_some_and(|path| path.with_file_name("network-no-qad").is_file())
    }

    #[cfg(test)]
    pub(crate) fn memory() -> Self {
        Self {
            outbox: Outbox::open(None),
            network_settings: crate::settings::SettingsStore::memory(),
            path: None,
            state: Mutex::new(StoredState::default()),
            signing_key: Mutex::new(None),
            write_failed: AtomicBool::new(false),
            changed: tokio::sync::watch::channel(1).0,
            trust_changed: tokio::sync::watch::channel(1).0,
        }
    }
    pub fn open(path: &Path) -> Result<Self> {
        let (state, write) = disk::load(path)?;
        let store = Self {
            outbox: Outbox::open(Some(path)),
            network_settings: crate::settings::SettingsStore::open(path)?,
            path: Some(path.to_owned()),
            state: Mutex::new(state),
            signing_key: Mutex::new(None),
            write_failed: AtomicBool::new(false),
            changed: tokio::sync::watch::channel(1).0,
            trust_changed: tokio::sync::watch::channel(1).0,
        };
        if write {
            let bytes = disk::encode(&*store.state.lock().map_err(|_| RemoteError::StateStorage)?)?;
            atomic_write(path, &bytes).map_err(|_| RemoteError::StateStorage)?;
        }
        Ok(store)
    }
    pub fn snapshot(&self) -> Result<DeviceStoreSnapshot> {
        let state = self.state.lock().map_err(|_| RemoteError::StateStorage)?;
        self.ensure_healthy()?;
        Ok(DeviceStoreSnapshot {
            port_forward_ingress: state.port_forward_ingress,
            members: member_projection(&state)?,
            contacts: state.contacts.values().cloned().collect(),
            incoming_grants: state.grants.values().cloned().collect(),
            pending: state.pending.clone(),
            reset_notice: state.reset_notice.clone(),
        })
    }

    pub(crate) fn save_mcp_gateway(
        &self,
        config: Option<crate::McpGatewayConfig>,
        expected_revision: Option<u64>,
    ) -> Result<(u64, u64)> {
        self.change(|state| {
            let revision = state.mcp_gateway_revision;
            if expected_revision.is_some_and(|expected| expected != revision) {
                return Err(RemoteError::McpGatewayConflict {
                    current_revision: revision,
                });
            }
            if state.mcp_gateway != config {
                state.mcp_gateway_revision =
                    revision.checked_add(1).ok_or(RemoteError::Capacity)?;
                if state.mcp_gateway.as_ref().map(|config| &config.gateway_id)
                    != config.as_ref().map(|config| &config.gateway_id)
                {
                    state.mcp_gateway_identity_revision = state.mcp_gateway_revision;
                }
                state.mcp_gateway = config;
            }
            Ok((
                state.mcp_gateway_revision,
                state.mcp_gateway_identity_revision,
            ))
        })
    }

    pub(crate) fn version(&self) -> u64 {
        *self.changed.borrow()
    }
    pub(crate) fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.changed.subscribe()
    }
    pub(crate) fn subscribe_trust(&self) -> tokio::sync::watch::Receiver<u64> {
        self.trust_changed.subscribe()
    }
    pub(crate) fn touch(&self) {
        self.changed
            .send_modify(|version| *version = version.wrapping_add(1));
    }
    fn change<T>(&self, change: impl FnOnce(&mut StoredState) -> Result<T>) -> Result<T> {
        let key = self
            .signing_key
            .lock()
            .map_err(|_| RemoteError::IdentityStorage)?;
        self.change_signed(key.as_ref(), change)
    }
    fn change_signed<T>(
        &self,
        key: Option<&iroh::SecretKey>,
        change: impl FnOnce(&mut StoredState) -> Result<T>,
    ) -> Result<T> {
        let mut current = self.state.lock().map_err(|_| RemoteError::StateStorage)?;
        self.ensure_healthy()?;
        if current.trust.issuer.is_some() && key.is_none() {
            return Err(RemoteError::IdentityStorage);
        }
        let mut next = current.clone();
        let value = change(&mut next)?;
        if let Some(key) = key {
            reconcile_local_trust(&mut next, key)?;
        }
        refresh_hosts_sessions(&mut next);
        disk::validate_state(&next)?;
        let bytes = disk::encode(&next)?;
        if serde_json::to_vec(&*current).map_err(|_| RemoteError::StateStorage)? == bytes
            && self.path.as_ref().is_none_or(|path| path.exists())
        {
            return Ok(value);
        }
        if let Some(path) = &self.path
            && atomic_write(path, &bytes).is_err()
        {
            self.write_failed.store(true, Ordering::Release);
            return Err(RemoteError::StateStorage);
        }
        let trust_changed = current.trust != next.trust
            || current.contacts != next.contacts
            || current.control_ingress != next.control_ingress
            || current.port_forward_ingress != next.port_forward_ingress;
        *current = next;
        drop(current);
        if trust_changed {
            self.trust_changed
                .send_modify(|version| *version = version.wrapping_add(1));
        }
        self.touch();
        Ok(value)
    }
    fn ensure_healthy(&self) -> Result<()> {
        if self.write_failed.load(Ordering::Acquire) {
            Err(RemoteError::StateStorage)
        } else {
            Ok(())
        }
    }
    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, StoredState>> {
        let state = self.state.lock().map_err(|_| RemoteError::StateStorage)?;
        self.ensure_healthy()?;
        Ok(state)
    }
    pub(crate) fn contact(&self, peer: &str) -> Result<DeviceContact> {
        self.lock_state()?
            .contacts
            .get(peer)
            .cloned()
            .ok_or(RemoteError::Unauthorized)
    }
    pub(crate) fn is_pinned(&self, peer: &str) -> Result<bool> {
        Ok(self.lock_state()?.contacts.contains_key(peer))
    }
    pub(crate) fn pairing_grant(
        &self,
        peer: &str,
        attempt: &str,
    ) -> Result<Option<IncomingControlGrant>> {
        let state = self.lock_state()?;
        Ok(state
            .grants
            .get(peer)
            .filter(|g| g.attempt_id == attempt && !state.trust.forgotten_contacts.contains(peer))
            .cloned())
    }
    pub(crate) fn save_pin(&self, mut contact: DeviceContact) -> Result<()> {
        self.change(|state| {
            let attempt_id = match &contact.confirmation {
                ContactConfirmation::Pending { attempt_id } => attempt_id.clone(),
                _ => return Err(RemoteError::PairingUnavailable),
            };
            state
                .pending_pairings
                .insert(contact.peer_id.clone(), PendingPairing { attempt_id });
            if let Some(existing) = state.contacts.get(&contact.peer_id) {
                contact.paused = existing.paused;
                if matches!(existing.confirmation, ContactConfirmation::Confirmed { .. }) {
                    contact.confirmation = existing.confirmation.clone();
                }
            }
            state.trust.introduced_locators.remove(&contact.peer_id);
            state.contacts.insert(contact.peer_id.clone(), contact);
            Ok(())
        })
    }
    pub(crate) fn confirm_pin(
        &self,
        peer: &str,
        attempt: &str,
        can_execute: Option<bool>,
    ) -> Result<()> {
        self.change(|state| {
            let pending = state
                .pending_pairings
                .get(peer)
                .is_some_and(|pending| pending.attempt_id == attempt);
            let contact = state
                .contacts
                .get_mut(peer)
                .ok_or(RemoteError::Unauthorized)?;
            if !pending {
                match &contact.confirmation {
                    ContactConfirmation::Pending { attempt_id: id }
                        if id == attempt && !state.trust.forgotten_contacts.contains(peer) => {}
                    ContactConfirmation::Confirmed { attempt_id: id } if id == attempt => {
                        return Ok(());
                    }
                    _ => return Err(RemoteError::PairingUnavailable),
                }
            }
            if let Some(can_execute) = can_execute {
                state.trust.execution_capabilities.insert(
                    peer.into(),
                    ExecutionCapability {
                        can_execute,
                        self_reported: true,
                    },
                );
            }
            state.trust.direct_members.insert(peer.into());
            state.trust.direct_control_pins.insert(peer.into());
            state.trust.forgotten_contacts.remove(peer);
            contact.confirmation = ContactConfirmation::Confirmed {
                attempt_id: attempt.into(),
            };
            state.pending_pairings.remove(peer);
            Ok(())
        })
    }
    pub(crate) fn pending_pairing(&self, peer: &str) -> Result<Option<PendingPairing>> {
        Ok(self
            .state
            .lock()
            .map_err(|_| RemoteError::StateStorage)?
            .pending_pairings
            .get(peer)
            .cloned())
    }
    pub(crate) fn pending_pairing_peers(&self) -> Result<Vec<String>> {
        Ok(self
            .state
            .lock()
            .map_err(|_| RemoteError::StateStorage)?
            .pending_pairings
            .keys()
            .cloned()
            .collect())
    }
    pub(crate) fn finish_ungranted_pairing(&self, peer: &str, attempt: &str) -> Result<()> {
        self.change(|state| {
            if state
                .pending_pairings
                .get(peer)
                .is_some_and(|p| p.attempt_id == attempt)
            {
                state.pending_pairings.remove(peer);
            }
            Ok(())
        })
    }
    pub(crate) fn commit_grant(
        &self,
        grant: IncomingControlGrant,
        contact: Option<TrustContact>,
    ) -> Result<()> {
        self.change(|state| {
            if state
                .grants
                .get(&grant.peer_id)
                .is_some_and(|old| old.attempt_id == grant.attempt_id)
            {
                return Ok(());
            }
            state.trust.direct_members.insert(grant.peer_id.clone());
            state.trust.forgotten_contacts.remove(&grant.peer_id);
            if let Some(contact) = contact {
                let peer = &grant.peer_id;
                let can_execute = contact.can_execute.ok_or(RemoteError::Protocol)?;
                let existing = state.contacts.get(peer);
                let confirmation = match existing.map(|c| &c.confirmation) {
                    Some(confirmed @ ContactConfirmation::Confirmed { .. }) => confirmed.clone(),
                    _ => ContactConfirmation::Confirmed {
                        attempt_id: grant.attempt_id.clone(),
                    },
                };
                let paused = existing.is_some_and(|c| c.paused);
                state.contacts.insert(
                    peer.clone(),
                    DeviceContact {
                        peer_id: peer.clone(),
                        name: grant.name.clone(),
                        locator: contact.locator,
                        confirmation,
                        paused,
                        locator_source: LocatorSource::AuthenticatedPeer,
                        hosts_sessions: false,
                    },
                );
                state.trust.introduced_locators.remove(peer);
                state.trust.execution_capabilities.insert(
                    peer.clone(),
                    ExecutionCapability {
                        can_execute,
                        self_reported: true,
                    },
                );
            }
            state.grants.insert(grant.peer_id.clone(), grant);
            Ok(())
        })
    }
    pub(crate) fn update_locator(
        &self,
        peer: &str,
        name: String,
        locator: DeviceLocator,
    ) -> Result<()> {
        self.update_locator_from(peer, name, locator, LocatorSource::AuthenticatedPeer)
    }
    pub(crate) fn update_locator_from(
        &self,
        peer: &str,
        name: String,
        locator: DeviceLocator,
        source: LocatorSource,
    ) -> Result<()> {
        locator.validate()?;
        self.change(|state| {
            let contact = state
                .contacts
                .get_mut(peer)
                .ok_or(RemoteError::Unauthorized)?;
            contact.name = name;
            contact.locator = locator;
            contact.locator_source = source;
            state.trust.introduced_locators.remove(peer);
            Ok(())
        })
    }
    pub(crate) fn revoke_grant(&self, peer: &str) -> Result<()> {
        self.change(|state| {
            parse_peer(peer)?;
            exclude_member(state, peer);
            Ok(())
        })
    }
    /// Removing a device also drops its unconfirmed outcomes: once forgotten it can
    /// never confirm them, and keeping them would make the device impossible to remove.
    pub(crate) fn forget_contact(&self, peer: &str) -> Result<()> {
        self.change(|state| {
            state.pending.retain(|op| op.peer_id != peer);
            state.contacts.remove(peer);
            state.pending_pairings.remove(peer);
            exclude_member(state, peer);
            state.trust.introduced_via.remove(peer);
            state.trust.introduced_locators.remove(peer);
            state.trust.execution_capabilities.remove(peer);
            for sources in state.trust.introduced_via.values_mut() {
                sources.remove(peer);
            }
            Ok(())
        })
    }
    pub(crate) fn pause(&self, peer: &str, paused: bool) -> Result<()> {
        self.change(|state| {
            state
                .contacts
                .get_mut(peer)
                .ok_or(RemoteError::Unauthorized)?
                .paused = paused;
            Ok(())
        })
    }
}

pub(crate) fn parse_peer(peer: &str) -> Result<iroh::EndpointId> {
    {
        let key: iroh::EndpointId = peer.parse().map_err(|_| RemoteError::Configuration)?;
        if key.to_string() != peer {
            return Err(RemoteError::Configuration);
        }
        Ok(key)
    }
}
#[cfg(test)]
mod trust_tests;

#[cfg(test)]
mod version_tests;
