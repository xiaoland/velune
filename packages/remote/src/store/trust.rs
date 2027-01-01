use super::*;

impl DeviceStore {
    pub fn bind_trust_identity(&self, key: &iroh::SecretKey) -> Result<()> {
        let mut signer = self
            .signing_key
            .lock()
            .map_err(|_| RemoteError::IdentityStorage)?;
        if signer
            .as_ref()
            .is_some_and(|old| old.public() != key.public())
        {
            return Err(RemoteError::PeerMismatch);
        }
        let issuer = key.public().to_string();
        self.change_signed(Some(key), |state| {
            if let Some(existing) = &state.trust.issuer {
                if existing != &issuer {
                    return Err(RemoteError::PeerMismatch);
                }
            } else {
                state.trust.issuer = Some(issuer);
            }
            state.trust.membership_initialized = true;
            Ok(())
        })?;
        *signer = Some(key.clone());
        Ok(())
    }

    pub fn initialize_trust(&self, identity: &DeviceIdentity) -> Result<()> {
        self.bind_trust_identity(&identity.key)
    }

    pub fn export_trust_bundle(&self, local: Option<&EndpointDescriptor>) -> Result<TrustBundle> {
        let state = self.state.lock().map_err(|_| RemoteError::StateStorage)?;
        self.ensure_healthy()?;
        let issuer = state
            .trust
            .issuer
            .as_deref()
            .ok_or(RemoteError::IdentityStorage)?;
        let mut bundle = TrustBundle {
            statements: state.trust.statements.values().cloned().collect(),
            memberships: state.trust.memberships.values().cloned().collect(),
            contacts: state
                .contacts
                .values()
                .filter(|contact| {
                    state.trust.is_member(&contact.peer_id).unwrap_or(false)
                        && matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
                })
                .map(|contact| TrustContact {
                    peer_id: contact.peer_id.clone(),
                    name: contact.name.clone(),
                    locator: contact.locator.clone(),
                    can_execute: execution_hint(&state, &contact.peer_id),
                })
                .collect(),
            ..TrustBundle::default()
        };
        if let Some(local) = local {
            local.validate(issuer)?;
            bundle.contacts.push(TrustContact {
                peer_id: issuer.into(),
                name: local.name.clone(),
                can_execute: state.trust.local_execution_capability,
                locator: DeviceLocator {
                    relay_urls: local.relay_urls.clone(),
                    direct_addresses: local.direct_addresses.clone(),
                    lookup_urls: local.lookup_urls.clone(),
                },
            });
        }
        bundle.validate()?;
        Ok(bundle)
    }

    pub fn merge_trust_bundle(&self, authenticated_peer: &str, bundle: &TrustBundle) -> Result<()> {
        parse_peer(authenticated_peer)?;
        bundle.validate()?;
        self.change(|state| {
            if state
                .contacts
                .get(authenticated_peer)
                .is_some_and(|c| c.paused)
            {
                return Err(RemoteError::Unauthorized);
            }
            let mut merged = state.trust.clone();
            merged.merge(&bundle.statements)?;
            merged.merge_memberships(&bundle.memberships)?;
            if !merged.is_member(authenticated_peer)? {
                return Err(RemoteError::Unauthorized);
            }
            merged.retain_network(&state.trust)?;
            state.trust = merged;
            for contact in &bundle.contacts {
                if state.trust.is_member(&contact.peer_id)? {
                    import_verified_contact(
                        state,
                        &contact.peer_id,
                        contact.name.clone(),
                        contact.locator.clone(),
                        authenticated_peer,
                    )?;
                    if let Some(can_execute) = contact.can_execute {
                        let self_reported = contact.peer_id == authenticated_peer;
                        let old = state.trust.execution_capabilities.get(&contact.peer_id);
                        if self_reported || old.is_none_or(|old| !old.self_reported) {
                            state.trust.execution_capabilities.insert(
                                contact.peer_id.clone(),
                                ExecutionCapability {
                                    can_execute,
                                    self_reported,
                                },
                            );
                        }
                    }
                }
            }
            Ok(())
        })
    }

    pub(crate) fn control_ingress(&self) -> Result<bool> {
        Ok(self.lock_state()?.control_ingress)
    }

    pub(crate) fn set_control_ingress(&self, enabled: bool) -> Result<()> {
        self.change(|state| {
            state.control_ingress = enabled;
            Ok(())
        })
    }

    pub(crate) fn set_port_forward_ingress(&self, enabled: bool) -> Result<()> {
        self.change(|state| {
            state.port_forward_ingress = enabled;
            Ok(())
        })
    }

    pub(crate) fn port_forward_ingress(&self) -> Result<bool> {
        Ok(self.lock_state()?.port_forward_ingress)
    }

    pub fn set_local_execution_capability(&self, can_execute: bool) -> Result<()> {
        self.change(|state| {
            state.trust.local_execution_capability = Some(can_execute);
            Ok(())
        })
    }

    pub fn is_member(&self, peer: &str) -> Result<bool> {
        self.lock_state()?.trust.is_member(peer)
    }

    pub(crate) fn local_revocation(
        &self,
        peer: &str,
    ) -> Result<Option<crate::MembershipStatement>> {
        let state = self.lock_state()?;
        let id = crate::trust::membership_id(issuer_owned(&state)?, peer)?;
        Ok(state
            .trust
            .memberships
            .get(&id)
            .filter(|statement| statement.revoked)
            .cloned())
    }

    pub(crate) fn active_member(&self, peer: &str) -> Result<bool> {
        let state = self.lock_state()?;
        active_member(&state, peer)
    }

    #[cfg(test)]
    pub(crate) fn membership_proof(&self, peer: &str) -> Result<crate::trust::MembershipProof> {
        self.lock_state()?.trust.membership_proof(peer)
    }

    pub fn allows_control(&self, target: &str, operator: &str) -> Result<bool> {
        parse_peer(target)?;
        parse_peer(operator)?;
        let state = self.lock_state()?;
        if target != issuer_owned(&state)? {
            return Ok(false);
        }
        active_member(&state, operator)
    }

    pub fn introducers_for(&self, peer: &str) -> Result<Vec<String>> {
        parse_peer(peer)?;
        let state = self.state.lock().map_err(|_| RemoteError::StateStorage)?;
        self.ensure_healthy()?;
        let Some(contact) = state.contacts.get(peer) else {
            return Ok(Vec::new());
        };
        if !state.trust.is_member(peer)? || contact.paused {
            return Ok(Vec::new());
        }
        let mut sources = Vec::new();
        if let Some(introducers) = state.trust.introduced_via.get(peer) {
            for source in introducers {
                if source != peer && active_member(&state, source)? {
                    sources.push(source.clone());
                }
            }
        }
        Ok(sources)
    }

    pub(crate) fn mcp_gateway(&self) -> Result<(Option<crate::McpGatewayConfig>, u64, u64)> {
        let state = self.lock_state()?;
        Ok((
            state.mcp_gateway.clone(),
            state.mcp_gateway_revision,
            state.mcp_gateway_identity_revision,
        ))
    }
}

pub(super) fn issuer_owned(state: &StoredState) -> Result<&str> {
    state
        .trust
        .issuer
        .as_deref()
        .ok_or(RemoteError::IdentityStorage)
}

fn active_member(state: &StoredState, source: &str) -> Result<bool> {
    if state
        .contacts
        .get(source)
        .is_some_and(|contact| contact.paused)
    {
        return Ok(false);
    }
    state.trust.is_member(source)
}

pub(super) fn exclude_member(state: &mut StoredState, peer: &str) {
    state.trust.direct_members.remove(peer);
    state.trust.direct_control_pins.remove(peer);
    state.trust.paired_controls.remove(peer);
    state.pending_pairings.remove(peer);
    state.trust.forgotten_contacts.insert(peer.into());
}

fn execution_hint(state: &StoredState, peer: &str) -> Option<bool> {
    state
        .trust
        .execution_capabilities
        .get(peer)
        .map(|c| c.can_execute)
        .or_else(|| {
            state
                .trust
                .direct_control_pins
                .contains(peer)
                .then_some(true)
        })
}

pub(super) fn member_projection(state: &StoredState) -> Result<Vec<DeviceMember>> {
    if state.trust.issuer.is_none() {
        return Ok(Vec::new());
    }
    let candidates: std::collections::BTreeSet<_> = state
        .trust
        .memberships
        .values()
        .map(|s| s.subject.clone())
        .collect();
    let mut members = Vec::new();
    for peer in candidates {
        if !state.trust.is_member(&peer)? {
            continue;
        }
        let name = state
            .contacts
            .get(&peer)
            .map(|c| c.name.clone())
            .or_else(|| state.grants.get(&peer).map(|g| g.name.clone()))
            .unwrap_or_else(|| peer.clone());
        members.push(DeviceMember {
            can_execute: execution_hint(state, &peer),
            peer_id: peer,
            name,
        });
    }
    Ok(members)
}

impl TrustState {
    pub(super) fn member_confirmation(&self, peer: &str) -> Result<ContactConfirmation> {
        let proof = self.membership_proof(peer)?;
        Ok(ContactConfirmation::Confirmed {
            attempt_id: proof.statements[0].membership_id[..32].to_string(),
        })
    }
}

fn import_verified_contact(
    state: &mut StoredState,
    peer: &str,
    name: String,
    locator: DeviceLocator,
    via: &str,
) -> Result<()> {
    if peer == issuer_owned(state)? || state.trust.forgotten_contacts.contains(peer) {
        return Err(RemoteError::Unauthorized);
    }
    parse_peer(via)?;
    let confirmation = state.trust.member_confirmation(peer)?;
    if let Some(existing) = state.contacts.get_mut(peer) {
        if peer == via || state.trust.introduced_locators.contains(peer) {
            existing.name = name;
            existing.locator = locator;
            existing.locator_source = LocatorSource::AuthenticatedPeer;
        }
        if matches!(existing.confirmation, ContactConfirmation::Pending { .. }) {
            existing.confirmation = confirmation;
        }
    } else {
        state.contacts.insert(
            peer.into(),
            DeviceContact {
                peer_id: peer.into(),
                name,
                locator,
                confirmation,
                paused: false,
                locator_source: LocatorSource::AuthenticatedPeer,
                hosts_sessions: false,
            },
        );
        if peer != via {
            state.trust.introduced_locators.insert(peer.into());
        }
    }
    if peer == via {
        state.trust.introduced_locators.remove(peer);
    }
    state
        .trust
        .introduced_via
        .entry(peer.into())
        .or_default()
        .insert(via.into());
    Ok(())
}

pub(super) fn refresh_hosts_sessions(state: &mut StoredState) {
    let targets: std::collections::BTreeSet<_> = state
        .contacts
        .keys()
        .filter(|peer| {
            state.trust.is_member(peer).unwrap_or(false)
                && execution_hint(state, peer) == Some(true)
        })
        .cloned()
        .collect();
    for contact in state.contacts.values_mut() {
        contact.hosts_sessions = targets.contains(&contact.peer_id);
    }
}

pub(super) fn reconcile_local_trust(state: &mut StoredState, key: &iroh::SecretKey) -> Result<()> {
    let issuer = issuer_owned(state)?.to_string();
    if issuer != key.public().to_string() {
        return Err(RemoteError::PeerMismatch);
    }
    let grant_subjects: std::collections::BTreeSet<_> = state
        .trust
        .statements
        .values()
        .filter(|edge| edge.issuer == issuer)
        .map(|edge| edge.subject.clone())
        .chain(state.grants.keys().cloned())
        .collect();
    for subject in grant_subjects {
        let revoked = !state.grants.contains_key(&subject)
            || state.trust.forgotten_contacts.contains(&subject);
        state.trust.set_local(key, &subject, revoked)?;
    }
    let subjects: std::collections::BTreeSet<_> = state
        .trust
        .memberships
        .values()
        .filter(|s| s.issuer == issuer)
        .map(|s| s.subject.clone())
        .chain(state.trust.direct_members.iter().cloned())
        .chain(state.trust.forgotten_contacts.iter().cloned())
        .collect();
    for subject in subjects {
        let revoked = !state.trust.direct_members.contains(&subject);
        state.trust.set_local_membership(key, &subject, revoked)?;
    }
    Ok(())
}
