use crate::{
    identity::{random_bytes, random_id, validate_name},
    paths::ObservedConnection,
    protocol::{Reply, Request},
    *,
};
use serde::{Deserialize, Serialize};
mod incoming;
#[cfg(test)]
mod tests;
pub(crate) use incoming::PairingRegistry;
use std::{
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const EXPORTER_LABEL: &[u8] = b"EXPORTER-Velune-Pairing-v3";
const OFFER_LIMIT: usize = 1024;
// Older readers assume every invitation host executes commands. They reject this suffix.
const NO_EXECUTOR_SUFFIX: u8 = 3;
const OFFER_URL_PREFIX: &str = "velune://pair/v3/";
const FOLLOW_INTERVAL: Duration = Duration::from_secs(2);
const FOLLOW_LIMIT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PairingPermission {
    Control,
    // Retired. Only decode old offers and verify historical trust signatures.
    TelemetryProfileRead,
}
impl PairingPermission {
    pub(crate) fn code(self) -> u8 {
        match self {
            Self::Control => 1,
            Self::TelemetryProfileRead => 2,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairingOffer {
    version: u16,
    purpose: String,
    permission: PairingPermission,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    no_executor: bool,
    pub issuer: String,
    pub invite_id: String,
    token: [u8; 32],
    pub expires_at_unix_seconds: u64,
    pub name: String,
    pub locator: DeviceLocator,
}
impl PairingOffer {
    pub fn encode(&self) -> Result<String> {
        self.validate()?;
        let encoded = serde_json::to_string(self).map_err(|_| RemoteError::InvalidInvitation)?;
        if encoded.len() > OFFER_LIMIT {
            return Err(RemoteError::FrameTooLarge);
        }
        Ok(encoded)
    }
    pub fn encode_url(&self) -> Result<String> {
        use base64::Engine as _;
        self.validate()?;
        if self
            .locator
            .relay_urls
            .iter()
            .chain(&self.locator.lookup_urls)
            .any(|url| url.contains('\0'))
        {
            return Err(RemoteError::InvalidInvitation);
        }
        let mut payload = Vec::new();
        payload.extend_from_slice(self.issuer.as_bytes());
        payload.push(0);
        payload.extend_from_slice(self.invite_id.as_bytes());
        payload.push(0);
        payload.extend_from_slice(&self.token);
        payload.push(0);
        payload.extend_from_slice(self.name.as_bytes());
        payload.push(0);
        payload.push(self.locator.relay_urls.len() as u8);
        for url in &self.locator.relay_urls {
            payload.extend_from_slice(url.as_bytes());
            payload.push(0);
        }
        payload.push(self.locator.direct_addresses.len() as u8);
        for addr in &self.locator.direct_addresses {
            payload.extend_from_slice(addr.to_string().as_bytes());
            payload.push(0);
        }
        payload.push(self.locator.lookup_urls.len() as u8);
        for url in &self.locator.lookup_urls {
            payload.extend_from_slice(url.as_bytes());
            payload.push(0);
        }
        payload.push(0);
        payload.extend_from_slice(&self.expires_at_unix_seconds.to_le_bytes());
        if self.no_executor {
            payload.push(NO_EXECUTOR_SUFFIX);
        }
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload);
        if OFFER_URL_PREFIX.len() + encoded.len() > OFFER_LIMIT {
            return Err(RemoteError::FrameTooLarge);
        }
        Ok(format!("{OFFER_URL_PREFIX}{encoded}"))
    }

    pub fn decode(encoded: &str) -> Result<Self> {
        let encoded = encoded.trim();
        if encoded.len() > OFFER_LIMIT {
            return Err(RemoteError::FrameTooLarge);
        }
        if let Some(payload) = encoded.strip_prefix(OFFER_URL_PREFIX) {
            return Self::decode_url_payload(payload);
        }
        let offer: Self =
            serde_json::from_str(encoded).map_err(|_| RemoteError::InvalidInvitation)?;
        offer.validate()?;
        Ok(offer)
    }

    fn decode_url_payload(payload: &str) -> Result<Self> {
        use base64::Engine as _;

        fn take_bytes<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N]> {
            let (value, trailing) = rest
                .split_first_chunk::<N>()
                .ok_or(RemoteError::InvalidInvitation)?;
            *rest = trailing;
            Ok(*value)
        }

        fn take_text(rest: &mut &[u8]) -> Result<String> {
            let end = rest
                .iter()
                .position(|&byte| byte == 0)
                .ok_or(RemoteError::InvalidInvitation)?;
            let (text, trailing) = rest.split_at(end);
            *rest = &trailing[1..];
            std::str::from_utf8(text)
                .map(str::to_owned)
                .map_err(|_| RemoteError::InvalidInvitation)
        }

        fn take_texts(rest: &mut &[u8]) -> Result<Vec<String>> {
            let [count] = take_bytes(rest)?;
            (0..count).map(|_| take_text(rest)).collect()
        }

        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| RemoteError::InvalidInvitation)?;
        let mut rest = bytes.as_slice();
        let issuer = take_text(&mut rest)?;
        let invite_id = take_text(&mut rest)?;
        let token = take_bytes(&mut rest)?;
        if take_bytes::<1>(&mut rest)? != [0] {
            return Err(RemoteError::InvalidInvitation);
        }
        let name = take_text(&mut rest)?;
        let relay_urls = take_texts(&mut rest)?;
        let direct_addresses = take_texts(&mut rest)?
            .into_iter()
            .map(|addr| addr.parse().map_err(|_| RemoteError::InvalidInvitation))
            .collect::<Result<_>>()?;
        let lookup_urls = take_texts(&mut rest)?;
        if take_bytes::<1>(&mut rest)? != [0] {
            return Err(RemoteError::InvalidInvitation);
        }
        let expires_at_unix_seconds = u64::from_le_bytes(take_bytes(&mut rest)?);
        let no_executor = match rest {
            [] => false,
            [NO_EXECUTOR_SUFFIX] => true,
            [code] if *code == PairingPermission::TelemetryProfileRead.code() => {
                return Err(RemoteError::IncompatibleVersion);
            }
            _ => return Err(RemoteError::InvalidInvitation),
        };
        let offer = Self {
            version: PROTOCOL_VERSION,
            purpose: "velunePairing".into(),
            permission: PairingPermission::Control,
            no_executor,
            issuer,
            invite_id,
            token,
            name,
            locator: DeviceLocator {
                relay_urls,
                direct_addresses,
                lookup_urls,
            },
            expires_at_unix_seconds,
        };
        offer.validate()?;
        Ok(offer)
    }
    fn validate(&self) -> Result<()> {
        if self.version != PROTOCOL_VERSION
            || self.purpose != "velunePairing"
            || self.permission != PairingPermission::Control
        {
            return Err(RemoteError::IncompatibleVersion);
        }
        crate::store::parse_peer(&self.issuer)?;
        crate::protocol::validate_id(&self.invite_id)?;
        validate_name(&self.name)?;
        self.locator.validate()?;
        if self.locator.relay_urls.len() > 1 || self.locator.direct_addresses.len() > 2 {
            return Err(RemoteError::InvalidInvitation);
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum PairingPhase {
    AwaitingReady,
    AwaitingApproval,
    Granted,
    Rejected,
    Expired,
    Disconnected,
}
#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
pub struct PairingStatus {
    pub attempt_id: String,
    pub peer_id: String,
    pub name: String,
    pub phase: PairingPhase,
    pub verification_code: Option<String>,
    pub expires_at_unix_seconds: u64,
}
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct PairingWireState {
    pub(crate) permission: PairingPermission,
    // Absence identifies a legacy host. Its strict PairReady schema takes no contact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) can_execute: Option<bool>,
    pub(crate) attempt_id: String,
    pub(crate) phase: PairingPhase,
    pub(crate) challenge: Option<[u8; 32]>,
    pub(crate) expires_at_unix_seconds: u64,
}
pub(crate) struct OutgoingPairing {
    pub(crate) client: Arc<RemoteClient>,
    pub(crate) status: PairingStatus,
    ready_contact: Option<TrustContact>,
    invite_id: String,
}

fn unix_seconds() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .map_err(|_| RemoteError::Unavailable)
}
fn raw_id(id: &str) -> Result<[u8; 16]> {
    crate::protocol::validate_id(id)?;
    let mut bytes = [0; 16];
    for (index, pair) in id.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        bytes[index] = u8::from_str_radix(
            std::str::from_utf8(pair).map_err(|_| RemoteError::Protocol)?,
            16,
        )
        .map_err(|_| RemoteError::Protocol)?;
    }
    Ok(bytes)
}
fn verification_code(
    connection: &ObservedConnection,
    issuer: &str,
    controller: &str,
    invite: &str,
    attempt: &str,
    challenge: [u8; 32],
) -> Result<String> {
    let issuer = crate::store::parse_peer(issuer)?;
    let controller = crate::store::parse_peer(controller)?;
    let mut context = [0u8; 131];
    context[0..2].copy_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    context[2..34].copy_from_slice(issuer.as_bytes());
    context[34..66].copy_from_slice(controller.as_bytes());
    context[66..82].copy_from_slice(&raw_id(invite)?);
    context[82..98].copy_from_slice(&raw_id(attempt)?);
    context[98..130].copy_from_slice(&challenge);
    context[130] = PairingPermission::Control.code();
    let mut output = [0; 32];
    connection
        .export_keying_material(&mut output, EXPORTER_LABEL, &context)
        .map_err(|_| RemoteError::Protocol)?;
    Ok(format!(
        "{:08}",
        u64::from_be_bytes(output[..8].try_into().map_err(|_| RemoteError::Protocol)?)
            % 100_000_000
    ))
}
impl RemoteAccessService {
    pub async fn begin_pairing(self: &Arc<Self>, offer: &PairingOffer) -> Result<PairingStatus> {
        let status = self.begin_pairing_attempt(offer).await?;
        if matches!(
            status.phase,
            PairingPhase::AwaitingReady | PairingPhase::AwaitingApproval
        ) {
            self.follow_pairing(status.peer_id.clone());
        }
        Ok(status)
    }
    pub fn follow_pairing(self: &Arc<Self>, peer: String) {
        let service = Arc::downgrade(self);
        tokio::spawn(async move {
            let deadline = Instant::now() + FOLLOW_LIMIT;
            while Instant::now() < deadline {
                tokio::time::sleep(FOLLOW_INTERVAL).await;
                let Some(service) = service.upgrade() else {
                    return;
                };
                match service.pairing_status(&peer).await {
                    Ok(status)
                        if matches!(
                            status.phase,
                            PairingPhase::AwaitingReady | PairingPhase::AwaitingApproval
                        ) => {}
                    Ok(_)
                    | Err(
                        RemoteError::Closed
                        | RemoteError::PairingUnavailable
                        | RemoteError::Unauthorized,
                    ) => return,
                    Err(_) => {}
                }
            }
        });
    }
    pub fn follow_unanswered_pairings(self: &Arc<Self>) -> Result<()> {
        let mut peers: std::collections::BTreeSet<_> = self
            .state
            .store
            .pending_pairing_peers()?
            .into_iter()
            .collect();
        for contact in self.state.store.snapshot()?.contacts {
            if matches!(contact.confirmation, ContactConfirmation::Pending { .. }) {
                peers.insert(contact.peer_id);
            }
        }
        for peer in peers {
            self.follow_pairing(peer);
        }
        Ok(())
    }
    async fn begin_pairing_attempt(&self, offer: &PairingOffer) -> Result<PairingStatus> {
        let _begin = self.pairing_begin.lock().await;
        offer.validate()?;
        if offer.issuer == self.state.identity.id() {
            return Err(RemoteError::InvalidInvitation);
        }
        if let Some(existing) = self
            .state
            .outgoing
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .get(&offer.issuer)
            && existing.invite_id == offer.invite_id
            && !existing.client.connection_status().closed
            && matches!(
                existing.status.phase,
                PairingPhase::AwaitingReady
                    | PairingPhase::AwaitingApproval
                    | PairingPhase::Granted
            )
        {
            return Ok(existing.status.clone());
        }
        let client = Arc::new(
            self.dial_locator(
                &offer.issuer,
                offer.name.clone(),
                &offer.locator,
                ClientSession::new()?,
                false,
            )
            .await?,
        );
        let Reply::Pairing(challenge) = client
            .rpc(Request::PairBegin {
                invite_id: offer.invite_id.clone(),
                token: offer.token,
                name: self.state.identity.name.clone(),
                permission: offer.permission,
            })
            .await?
        else {
            return Err(RemoteError::Protocol);
        };
        if challenge.permission != offer.permission
            || challenge.can_execute.unwrap_or(true) == offer.no_executor
        {
            return Err(RemoteError::Protocol);
        }
        let ready_contact = if challenge.can_execute.is_some() {
            let descriptor = self.descriptor()?;
            Some(TrustContact {
                peer_id: descriptor.endpoint_id,
                name: descriptor.name,
                locator: DeviceLocator {
                    relay_urls: descriptor.relay_urls,
                    direct_addresses: descriptor.direct_addresses,
                    lookup_urls: descriptor.lookup_urls,
                },
                can_execute: Some(self.state.can_execute()),
            })
        } else {
            None
        };
        let native = client.connection.native().ok_or(RemoteError::Closed)?;
        let code = verification_code(
            &native,
            &offer.issuer,
            &self.state.identity.id(),
            &offer.invite_id,
            &challenge.attempt_id,
            challenge.challenge.ok_or(RemoteError::Protocol)?,
        )?;
        drop(native);
        let status = PairingStatus {
            attempt_id: challenge.attempt_id.clone(),
            peer_id: offer.issuer.clone(),
            name: offer.name.clone(),
            phase: challenge.phase,
            verification_code: Some(code),
            expires_at_unix_seconds: challenge.expires_at_unix_seconds,
        };
        {
            let _access = self.state.access()?;
            self.state.store.save_pin(DeviceContact {
                peer_id: offer.issuer.clone(),
                name: offer.name.clone(),
                locator: offer.locator.clone(),
                confirmation: ContactConfirmation::Pending {
                    attempt_id: challenge.attempt_id.clone(),
                },
                paused: false,
                locator_source: LocatorSource::PairingOffer,
                hosts_sessions: false,
            })?;
            self.state
                .outgoing
                .lock()
                .map_err(|_| RemoteError::Unavailable)?
                .insert(
                    offer.issuer.clone(),
                    OutgoingPairing {
                        client: client.clone(),
                        status,
                        ready_contact: ready_contact.clone(),
                        invite_id: offer.invite_id.clone(),
                    },
                );
        }
        let Reply::Pairing(ready) = client
            .rpc(Request::PairReady {
                attempt_id: challenge.attempt_id,
                contact: ready_contact,
            })
            .await?
        else {
            return Err(RemoteError::Protocol);
        };
        self.finish_pairing_status(&offer.issuer, ready)
    }
    fn finish_pairing_status(&self, peer: &str, wire: PairingWireState) -> Result<PairingStatus> {
        let _access = self.state.access()?;
        let mut outgoing = self
            .state
            .outgoing
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        let contact = self.state.store.contact(peer)?;
        let pending = self.state.store.pending_pairing(peer)?;
        let attempt = pending
            .as_ref()
            .map(|p| &p.attempt_id)
            .or_else(|| outgoing.get(peer).map(|p| &p.status.attempt_id))
            .unwrap_or(match &contact.confirmation {
                ContactConfirmation::Pending { attempt_id }
                | ContactConfirmation::Confirmed { attempt_id } => attempt_id,
            });
        if attempt != &wire.attempt_id || wire.permission != PairingPermission::Control {
            return Err(RemoteError::PairingUnavailable);
        }
        if wire.phase == PairingPhase::Granted
            && pending.is_none()
            && outgoing.get(peer).is_some_and(|p| {
                matches!(
                    p.status.phase,
                    PairingPhase::Rejected | PairingPhase::Expired | PairingPhase::Disconnected
                )
            })
        {
            return Err(RemoteError::PairingUnavailable);
        }
        if wire.phase == PairingPhase::Granted {
            self.state
                .store
                .confirm_pin(peer, &wire.attempt_id, wire.can_execute)?;
            if (pending.is_some()
                || matches!(contact.confirmation, ContactConfirmation::Pending { .. }))
                && let Some(controller) = self
                    .controllers
                    .lock()
                    .map_err(|_| RemoteError::Unavailable)?
                    .get(peer)
            {
                controller.pairing_confirmed()?;
            }
        }
        if matches!(
            wire.phase,
            PairingPhase::Rejected | PairingPhase::Expired | PairingPhase::Disconnected
        ) {
            self.state
                .store
                .finish_ungranted_pairing(peer, &wire.attempt_id)?;
        }
        let status = PairingStatus {
            attempt_id: wire.attempt_id,
            peer_id: peer.into(),
            name: contact.name,
            phase: wire.phase,
            verification_code: outgoing
                .get(peer)
                .and_then(|pairing| pairing.status.verification_code.clone()),
            expires_at_unix_seconds: wire.expires_at_unix_seconds,
        };
        if let Some(pairing) = outgoing.get_mut(peer) {
            pairing.status = status.clone();
        }
        self.state.store.touch();
        Ok(status)
    }
    pub async fn pairing_status(&self, peer: &str) -> Result<PairingStatus> {
        self.outgoing_pairing_request(peer, false).await
    }
    pub async fn cancel_pairing(&self, peer: &str) -> Result<PairingStatus> {
        self.outgoing_pairing_request(peer, true).await
    }
    async fn outgoing_pairing_request(&self, peer: &str, cancel: bool) -> Result<PairingStatus> {
        let contact = self.state.store.contact(peer)?;
        let active = self
            .state
            .outgoing
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .get(peer)
            .map(|pairing| {
                (
                    pairing.client.clone(),
                    pairing.status.attempt_id.clone(),
                    pairing.status.phase,
                    pairing.ready_contact.clone(),
                )
            });
        let (client, attempt_id, phase, contact) = if let Some(active) =
            active.filter(|(client, ..)| !client.connection_status().closed)
        {
            active
        } else {
            let attempt = if let Some(pending) = self.state.store.pending_pairing(peer)? {
                pending.attempt_id
            } else {
                match &contact.confirmation {
                    ContactConfirmation::Pending { attempt_id: id }
                    | ContactConfirmation::Confirmed { attempt_id: id } => id.clone(),
                }
            };
            (
                Arc::new(
                    self.dial_locator(
                        peer,
                        contact.name.clone(),
                        &contact.locator,
                        ClientSession::new()?,
                        false,
                    )
                    .await?,
                ),
                attempt,
                PairingPhase::Disconnected,
                None,
            )
        };
        let request = if cancel {
            Request::PairCancel { attempt_id }
        } else if phase == PairingPhase::AwaitingReady {
            Request::PairReady {
                attempt_id,
                contact,
            }
        } else {
            Request::PairStatus { attempt_id }
        };
        let Reply::Pairing(status) = client.rpc(request).await? else {
            return Err(RemoteError::Protocol);
        };
        self.finish_pairing_status(peer, status)
    }
}
