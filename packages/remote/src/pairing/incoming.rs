use super::*;
use crate::{paths::ConnectionSlot, service::ServiceState};
use std::{collections::BTreeMap, sync::Weak};

struct Window {
    offer: PairingOffer,
    deadline: Instant,
    challenges: u8,
}
struct Candidate {
    status: PairingStatus,
    contact: Option<TrustContact>,
    challenge: [u8; 32],
    deadline: Instant,
    generation: u64,
    connection_id: u64,
    connection: Weak<ConnectionSlot>,
}
impl Candidate {
    fn is_pending(&self) -> bool {
        matches!(
            self.status.phase,
            PairingPhase::AwaitingReady | PairingPhase::AwaitingApproval
        )
    }
}
#[derive(Default)]
pub(crate) struct PairingRegistry {
    window: Option<Window>,
    candidates: BTreeMap<String, Candidate>,
}
impl PairingRegistry {
    fn granted_status(&self, grant: IncomingControlGrant) -> PairingStatus {
        let verification_code = self
            .candidates
            .get(&grant.attempt_id)
            .and_then(|candidate| candidate.status.verification_code.clone());
        PairingStatus {
            attempt_id: grant.attempt_id,
            peer_id: grant.peer_id,
            name: grant.name,
            phase: PairingPhase::Granted,
            verification_code,
            expires_at_unix_seconds: 0,
        }
    }

    pub(crate) fn invalidate(&mut self, phase: PairingPhase) {
        self.window = None;
        for candidate in self.candidates.values_mut() {
            if candidate.is_pending() {
                candidate.status.phase = phase;
            }
        }
    }
    pub(crate) fn revoke(&mut self, peer: &str) {
        self.candidates.retain(|_, c| c.status.peer_id != peer);
    }
    fn refresh(&mut self) -> bool {
        let mut changed = false;
        let now = Instant::now();
        for candidate in self.candidates.values_mut() {
            if candidate.is_pending() {
                if candidate.deadline <= now {
                    candidate.status.phase = PairingPhase::Expired;
                    changed = true;
                } else if candidate
                    .connection
                    .upgrade()
                    .is_none_or(|slot| slot.status().closed)
                {
                    candidate.status.phase = PairingPhase::Disconnected;
                    changed = true;
                }
            }
        }
        changed
    }
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.candidates
            .values()
            .filter(|candidate| candidate.is_pending())
            .map(|candidate| candidate.deadline)
            .min()
    }
    pub(crate) fn statuses(&mut self) -> (Vec<PairingStatus>, bool) {
        let changed = self.refresh();
        (
            self.candidates
                .values()
                .map(|candidate| candidate.status.clone())
                .collect(),
            changed,
        )
    }
    pub(crate) fn disconnected(&mut self, connection_id: u64) {
        for candidate in self
            .candidates
            .values_mut()
            .filter(|candidate| candidate.connection_id == connection_id)
        {
            if candidate.is_pending() {
                candidate.status.phase = PairingPhase::Disconnected;
            }
        }
    }
}
impl ServiceState {
    pub(crate) fn pairing_disconnected(&self, id: u64) {
        if let Ok(mut access) = self.access() {
            access.pairing.disconnected(id);
            self.store.touch();
        }
    }
    pub(crate) fn dispatch_pairing(
        &self,
        generation: u64,
        connection: &ObservedConnection,
        slot: &Arc<ConnectionSlot>,
        request: Request,
    ) -> Reply {
        self.try_dispatch_pairing(generation, connection, slot, request)
            .unwrap_or_else(Reply::Error)
    }
    fn try_dispatch_pairing(
        &self,
        generation: u64,
        connection: &ObservedConnection,
        slot: &Arc<ConnectionSlot>,
        request: Request,
    ) -> Result<Reply> {
        let peer = connection.remote_id().to_string();
        let mut access = self.access()?;
        Self::check_generation(&access, generation)?;
        if !access.ingress {
            return Err(RemoteError::Closed);
        }
        if access.pairing.refresh() {
            self.store.touch();
        }
        if let Request::PairBegin {
            invite_id,
            token,
            name,
            permission,
        } = request
        {
            validate_name(&name)?;
            if permission != PairingPermission::Control {
                return Err(RemoteError::IncompatibleVersion);
            }
            if let Some(candidate) = access.pairing.candidates.values().find(|candidate| {
                candidate.connection_id == slot.status().connection_id && candidate.is_pending()
            }) {
                return Ok(Reply::Pairing(PairingWireState {
                    can_execute: Some(self.can_execute()),
                    permission,
                    attempt_id: candidate.status.attempt_id.clone(),
                    phase: candidate.status.phase,
                    challenge: Some(candidate.challenge),
                    expires_at_unix_seconds: candidate.status.expires_at_unix_seconds,
                }));
            }
            let window = access
                .pairing
                .window
                .as_mut()
                .ok_or(RemoteError::InvalidInvitation)?;
            if window.deadline <= Instant::now() {
                return Err(RemoteError::ExpiredInvitation);
            }
            if window.offer.invite_id != invite_id
                || window
                    .offer
                    .token
                    .iter()
                    .zip(token)
                    .fold(0u8, |difference, (left, right)| difference | (left ^ right))
                    != 0
            {
                return Err(RemoteError::InvalidInvitation);
            }
            if window.challenges >= 5 {
                return Err(RemoteError::Capacity);
            }
            window.challenges += 1;
            let attempt_id = random_id()?;
            let challenge = random_bytes()?;
            let status = PairingStatus {
                verification_code: Some(verification_code(
                    connection,
                    &self.identity.id(),
                    &peer,
                    &invite_id,
                    &attempt_id,
                    challenge,
                )?),
                attempt_id: attempt_id.clone(),
                peer_id: peer,
                name,
                phase: PairingPhase::AwaitingReady,
                expires_at_unix_seconds: window.offer.expires_at_unix_seconds,
            };
            let response = PairingWireState {
                can_execute: Some(self.can_execute()),
                permission,
                attempt_id: attempt_id.clone(),
                phase: status.phase,
                challenge: Some(challenge),
                expires_at_unix_seconds: status.expires_at_unix_seconds,
            };
            let deadline = window.deadline;
            access.pairing.candidates.insert(
                attempt_id,
                Candidate {
                    status,
                    contact: None,
                    challenge,
                    deadline,
                    generation,
                    connection_id: slot.status().connection_id,
                    connection: Arc::downgrade(slot),
                },
            );
            self.store.touch();
            return Ok(Reply::Pairing(response));
        }
        let attempt_id = match &request {
            Request::PairReady { attempt_id, .. }
            | Request::PairStatus { attempt_id }
            | Request::PairCancel { attempt_id } => attempt_id.clone(),
            _ => return Err(RemoteError::Protocol),
        };
        crate::protocol::validate_id(&attempt_id)?;
        if self.store.pairing_grant(&peer, &attempt_id)?.is_some() {
            return Ok(Reply::Pairing(PairingWireState {
                can_execute: Some(self.can_execute()),
                permission: PairingPermission::Control,
                attempt_id,
                phase: PairingPhase::Granted,
                challenge: None,
                expires_at_unix_seconds: 0,
            }));
        }
        let candidate = access
            .pairing
            .candidates
            .get_mut(&attempt_id)
            .ok_or(RemoteError::PairingUnavailable)?;
        if candidate.status.peer_id != peer {
            return Err(RemoteError::PairingUnavailable);
        }
        if candidate.status.phase == PairingPhase::Granted {
            return Err(RemoteError::PairingUnavailable);
        }
        if candidate.is_pending()
            && (candidate.generation != generation
                || candidate.connection_id != slot.status().connection_id)
        {
            candidate.status.phase = PairingPhase::Disconnected;
        }
        match request {
            Request::PairReady { contact, .. }
                if candidate.status.phase == PairingPhase::AwaitingReady =>
            {
                if let Some(info) = &contact {
                    if info.peer_id != peer
                        || info.name != candidate.status.name
                        || info.can_execute.is_none()
                    {
                        return Err(RemoteError::Protocol);
                    }
                    info.locator.validate()?;
                } else if !self.can_execute() {
                    return Err(RemoteError::IncompatibleVersion);
                }
                candidate.contact = contact;
                candidate.status.phase = PairingPhase::AwaitingApproval;
            }
            Request::PairCancel { .. } if candidate.is_pending() => {
                candidate.status.phase = PairingPhase::Rejected;
            }
            _ => {}
        }
        self.store.touch();
        Ok(Reply::Pairing(PairingWireState {
            can_execute: Some(self.can_execute()),
            permission: PairingPermission::Control,
            attempt_id,
            phase: candidate.status.phase,
            challenge: None,
            expires_at_unix_seconds: candidate.status.expires_at_unix_seconds,
        }))
    }
}
impl RemoteAccessService {
    pub fn create_invitation(&self, lifetime: Duration) -> Result<PairingOffer> {
        if lifetime.is_zero() || lifetime > Duration::from_secs(600) {
            return Err(RemoteError::Configuration);
        }
        let mut access = self.state.access()?;
        if access.closed || !access.ingress {
            return Err(RemoteError::Closed);
        }
        let endpoint = self.descriptor()?;
        let offer = PairingOffer {
            version: PROTOCOL_VERSION,
            purpose: "velunePairing".into(),
            permission: PairingPermission::Control,
            no_executor: !self.state.can_execute(),
            issuer: endpoint.endpoint_id,
            invite_id: random_id()?,
            token: random_bytes()?,
            expires_at_unix_seconds: unix_seconds()? + lifetime.as_secs(),
            name: endpoint.name,
            locator: DeviceLocator {
                relay_urls: endpoint.relay_urls.into_iter().take(1).collect(),
                direct_addresses: endpoint.direct_addresses.into_iter().take(2).collect(),
                lookup_urls: endpoint.lookup_urls.into_iter().take(1).collect(),
            },
        };
        offer.encode()?;
        offer.encode_url()?;
        access.pairing.invalidate(PairingPhase::Expired);
        access.pairing.candidates.clear();
        access.pairing.window = Some(Window {
            offer: offer.clone(),
            deadline: Instant::now() + lifetime,
            challenges: 0,
        });
        self.state.store.touch();
        Ok(offer)
    }
    pub fn approve_pairing(&self, attempt: &str, peer: &str) -> Result<PairingStatus> {
        let mut access = self.state.access()?;
        if access.closed || !access.ingress {
            return Err(RemoteError::Closed);
        }
        if let Some(grant) = self.state.store.pairing_grant(peer, attempt)? {
            return Ok(access.pairing.granted_status(grant));
        }
        if access.pairing.refresh() {
            self.state.store.touch();
        }
        let candidate = access
            .pairing
            .candidates
            .get(attempt)
            .ok_or(RemoteError::PairingUnavailable)?;
        if candidate.status.peer_id != peer
            || candidate.status.phase != PairingPhase::AwaitingApproval
            || access.generation != Some(candidate.generation)
        {
            return Err(RemoteError::PairingUnavailable);
        }
        let grant = IncomingControlGrant {
            peer_id: peer.into(),
            name: candidate.status.name.clone(),
            attempt_id: attempt.into(),
        };
        self.state
            .store
            .commit_grant(grant, candidate.contact.clone())?;
        access.pairing.invalidate(PairingPhase::Expired);
        let candidate = access
            .pairing
            .candidates
            .get_mut(attempt)
            .ok_or(RemoteError::PairingUnavailable)?;
        candidate.status.phase = PairingPhase::Granted;
        self.state.store.touch();
        Ok(candidate.status.clone())
    }
    pub fn reject_pairing(&self, attempt: &str, peer: &str) -> Result<PairingStatus> {
        let mut access = self.state.access()?;
        if let Some(grant) = self.state.store.pairing_grant(peer, attempt)? {
            return Ok(access.pairing.granted_status(grant));
        }
        if access.pairing.refresh() {
            self.state.store.touch();
        }
        let candidate = access
            .pairing
            .candidates
            .get_mut(attempt)
            .ok_or(RemoteError::PairingUnavailable)?;
        if candidate.status.peer_id != peer || candidate.status.phase == PairingPhase::Granted {
            return Err(RemoteError::PairingUnavailable);
        }
        if candidate.is_pending() {
            candidate.status.phase = PairingPhase::Rejected;
        }
        self.state.store.touch();
        Ok(candidate.status.clone())
    }
}
