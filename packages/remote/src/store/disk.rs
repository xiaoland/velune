use super::{
    ContactConfirmation, IncomingControlGrant, MAX_PENDING, PairingPermission, StoredState,
    TrustState, exclude_member, issuer_owned, parse_peer, refresh_hosts_sessions,
};
use crate::{
    RemoteError, Result,
    identity::{read_private, validate_name},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) const VERSION: u16 = 8;

const MAX_CONTACTS: usize = 256;
const MAX_STATE_BYTES: usize = 1024 * 1024;

pub(super) fn load(path: &Path) -> Result<(StoredState, bool)> {
    let bytes = match read_private(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((StoredState::default(), true));
        }
        Err(_) => return Err(RemoteError::StateStorage),
    };
    let mut json: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| RemoteError::StateStorage)?;
    let version = json
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u16::try_from(v).ok())
        .ok_or(RemoteError::StateStorage)?;
    let mut state = match version {
        VERSION => serde_json::from_value(json).map_err(|_| RemoteError::StateStorage)?,
        7 => {
            take_legacy_hosts(&mut json["contacts"])?;
            json["version"] = serde_json::json!(VERSION);
            serde_json::from_value(json).map_err(|_| RemoteError::StateStorage)?
        }
        3..=6 => migrate(json, version)?,
        _ => return Err(RemoteError::StateStorage),
    };
    refresh_hosts_sessions(&mut state);
    validate_state(&state)?;
    if version != VERSION {
        backup_state(path, &bytes, version)?;
    }
    Ok((state, version != VERSION))
}

fn migrate(mut json: serde_json::Value, version: u16) -> Result<StoredState> {
    if version == 3 {
        validate_v3_shape(&json)?;
        for contact in json["contacts"]
            .as_object_mut()
            .ok_or(RemoteError::StateStorage)?
            .values_mut()
        {
            contact["control_authorized"] = serde_json::json!(true);
            contact["pairing_permission"] = serde_json::json!("control");
        }
        json["profile_grants"] = serde_json::json!({});
        json["pending_pairings"] = serde_json::json!({});
    }
    if version < 5 {
        if json.get("trust").is_some() {
            return Err(RemoteError::StateStorage);
        }
        json["trust"] =
            serde_json::to_value(TrustState::default()).map_err(|_| RemoteError::StateStorage)?;
    } else if version == 5 {
        upgrade_membership_schema(&mut json)?;
    }
    let profile_grants = serde_json::from_value(
        json.as_object_mut()
            .and_then(|fields| fields.remove("profile_grants"))
            .ok_or(RemoteError::StateStorage)?,
    )
    .map_err(|_| RemoteError::StateStorage)?;
    let legacy_hosts = take_legacy_hosts(&mut json["contacts"])?;
    let profile_contacts = take_profile_peers(&mut json["contacts"], "pairing_permission")?;
    let profile_pending = take_profile_peers(&mut json["pending_pairings"], "permission")?;
    if json.get("control_ingress").is_some() {
        return Err(RemoteError::StateStorage);
    }
    json["control_ingress"] = serde_json::json!(true);
    json["version"] = serde_json::json!(VERSION);
    let mut state: StoredState =
        serde_json::from_value(json).map_err(|_| RemoteError::StateStorage)?;

    // Verify the original receipts, signatures and grants before dropping retired fields.
    validate_common(&state)?;
    validate_grants(
        &state,
        PairingPermission::TelemetryProfileRead,
        &profile_grants,
    )?;
    if version < 6 {
        migrate_direct_members(&mut state, version, &legacy_hosts, &profile_contacts);
    }
    state
        .trust
        .statements
        .retain(|_, edge| edge.permission == PairingPermission::Control);
    for peer in profile_pending {
        state.pending_pairings.remove(&peer);
    }
    for peer in profile_contacts {
        retire_profile_contact(&mut state, &peer)?;
    }
    Ok(state)
}

/// Before v8 every contact persisted `control_authorized`; it is now derived.
fn take_legacy_hosts(contacts: &mut serde_json::Value) -> Result<BTreeSet<String>> {
    let contacts = contacts.as_object_mut().ok_or(RemoteError::StateStorage)?;
    let mut hosts = BTreeSet::new();
    for (peer, contact) in contacts {
        let value = contact
            .as_object_mut()
            .and_then(|fields| fields.remove("control_authorized"))
            .and_then(|value| value.as_bool())
            .ok_or(RemoteError::StateStorage)?;
        if value {
            hosts.insert(peer.clone());
        }
    }
    Ok(hosts)
}

fn take_profile_peers(entries: &mut serde_json::Value, field: &str) -> Result<BTreeSet<String>> {
    let entries = entries.as_object_mut().ok_or(RemoteError::StateStorage)?;
    let mut peers = BTreeSet::new();
    for (peer, entry) in entries {
        let value = entry
            .as_object_mut()
            .and_then(|fields| fields.remove(field))
            .ok_or(RemoteError::StateStorage)?;
        let permission: PairingPermission =
            serde_json::from_value(value).map_err(|_| RemoteError::StateStorage)?;
        if permission == PairingPermission::TelemetryProfileRead {
            peers.insert(peer.clone());
        }
    }
    Ok(peers)
}

fn retire_profile_contact(state: &mut StoredState, peer: &str) -> Result<()> {
    // A later profile pairing could replace the receipt of an existing control member.
    // Only an independently established membership may keep its confirmed contact.
    let contact = state
        .contacts
        .get_mut(peer)
        .ok_or(RemoteError::StateStorage)?;
    if state.trust.membership_initialized && state.trust.is_member(peer)? {
        contact.confirmation = state.trust.member_confirmation(peer)?;
    } else if state.trust.direct_members.contains(peer) {
        if let Some(grant) = state.grants.get(peer) {
            contact.confirmation = ContactConfirmation::Confirmed {
                attempt_id: grant.attempt_id.clone(),
            };
        }
    } else if let Some(pending) = state.pending_pairings.get(peer) {
        contact.confirmation = ContactConfirmation::Pending {
            attempt_id: pending.attempt_id.clone(),
        };
    } else {
        state.contacts.remove(peer);
        state.trust.paired_controls.remove(peer);
        state.trust.introduced_via.remove(peer);
        state.trust.introduced_locators.remove(peer);
        state.trust.execution_capabilities.remove(peer);
    }
    Ok(())
}

pub(super) fn encode(state: &StoredState) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(state).map_err(|_| RemoteError::StateStorage)?;
    if bytes.len() > MAX_STATE_BYTES {
        return Err(RemoteError::Capacity);
    }
    Ok(bytes)
}

fn upgrade_membership_schema(json: &mut serde_json::Value) -> Result<()> {
    let trust = json
        .get_mut("trust")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or(RemoteError::StateStorage)?;
    let old_fields = [
        "issuer",
        "statements",
        "paired_controls",
        "introduced_via",
        "introduced_locators",
        "forgotten_contacts",
    ];
    if trust.len() != old_fields.len() || trust.keys().any(|k| !old_fields.contains(&k.as_str())) {
        return Err(RemoteError::StateStorage);
    }
    let defaults =
        serde_json::to_value(TrustState::default()).map_err(|_| RemoteError::StateStorage)?;
    for (key, value) in defaults.as_object().ok_or(RemoteError::StateStorage)? {
        if !old_fields.contains(&key.as_str()) {
            trust.insert(key.clone(), value.clone());
        }
    }
    Ok(())
}

fn migrate_direct_members(
    state: &mut StoredState,
    source_version: u16,
    legacy_hosts: &BTreeSet<String>,
    profile_contacts: &BTreeSet<String>,
) {
    for contact in state.contacts.values() {
        let ContactConfirmation::Confirmed { attempt_id } = &contact.confirmation else {
            continue;
        };
        let synthetic = state.trust.statements.values().any(|edge| {
            edge.issuer == contact.peer_id
                && edge.permission == PairingPermission::Control
                && edge.grant_id.starts_with(attempt_id)
        });
        let direct = if source_version < 5 {
            legacy_hosts.contains(&contact.peer_id)
        } else {
            state.trust.paired_controls.contains(&contact.peer_id)
                || (!profile_contacts.contains(&contact.peer_id) && !synthetic)
        };
        if direct {
            state.trust.direct_members.insert(contact.peer_id.clone());
            state
                .trust
                .direct_control_pins
                .insert(contact.peer_id.clone());
        }
    }
    state
        .trust
        .direct_members
        .extend(state.grants.keys().cloned());
    state.trust.forgotten_contacts.extend(
        state
            .trust
            .statements
            .values()
            .filter(|edge| {
                Some(edge.issuer.as_str()) == state.trust.issuer.as_deref()
                    && edge.permission == PairingPermission::Control
                    && edge.revoked
            })
            .map(|edge| edge.subject.clone()),
    );
    let exclusions = state.trust.forgotten_contacts.clone();
    for peer in exclusions {
        exclude_member(state, &peer);
    }
}

fn validate_v3_shape(value: &serde_json::Value) -> Result<()> {
    fn only_keys(value: &serde_json::Value, allowed: &[&str]) -> bool {
        value
            .as_object()
            .is_some_and(|object| object.keys().all(|key| allowed.contains(&key.as_str())))
    }

    if !only_keys(
        value,
        &[
            "version",
            "contacts",
            "grants",
            "pending",
            "reset_notice",
            "legacy_reset_recorded",
        ],
    ) {
        return Err(RemoteError::StateStorage);
    }
    let contacts = value
        .get("contacts")
        .and_then(serde_json::Value::as_object)
        .ok_or(RemoteError::StateStorage)?;
    if contacts.values().any(|contact| {
        !only_keys(
            contact,
            &[
                "peer_id",
                "name",
                "locator",
                "confirmation",
                "paused",
                "locator_source",
            ],
        ) || !contact.get("locator").is_some_and(|locator| {
            only_keys(locator, &["relay_urls", "direct_addresses", "lookup_urls"])
        })
    }) {
        return Err(RemoteError::StateStorage);
    }
    Ok(())
}

pub(crate) fn backup_state(path: &Path, bytes: &[u8], version: u16) -> Result<()> {
    let prefix = if version == 3 {
        "remote-state.before-beta-v3".to_string()
    } else {
        format!(
            "{}.before-v{version}",
            path.file_stem()
                .ok_or(RemoteError::StateStorage)?
                .to_string_lossy()
        )
    };
    let backup = path.with_file_name(format!("{prefix}.json"));
    if matches!(read_private(&backup), Ok(existing) if existing == bytes) {
        sync_backup_directory(&backup).map_err(|_| RemoteError::StateStorage)?;
        return Ok(());
    }
    let backup = if backup.exists() {
        let digest = Sha256::digest(bytes);
        let mut name = format!("{prefix}-");
        for byte in digest {
            use std::fmt::Write as _;
            write!(&mut name, "{byte:02x}").map_err(|_| RemoteError::StateStorage)?;
        }
        name.push_str(".json");
        path.with_file_name(name)
    } else {
        backup
    };
    if matches!(read_private(&backup), Ok(existing) if existing == bytes) {
        sync_backup_directory(&backup).map_err(|_| RemoteError::StateStorage)?;
        return Ok(());
    }

    match crate::identity::publish_new_private(&backup, bytes) {
        Ok(()) => {
            if read_private(&backup).map_err(|_| RemoteError::StateStorage)? != bytes {
                return Err(RemoteError::StateStorage);
            }
            Ok(())
        }
        Err(error)
            if error.kind() == std::io::ErrorKind::AlreadyExists
                && matches!(read_private(&backup), Ok(existing) if existing == bytes) =>
        {
            sync_backup_directory(&backup).map_err(|_| RemoteError::StateStorage)
        }
        Err(_) => Err(RemoteError::StateStorage),
    }
}

#[cfg(unix)]
fn sync_backup_directory(backup: &Path) -> std::io::Result<()> {
    let parent = backup
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::File::open(parent)?.sync_all()
}

#[cfg(not(unix))]
fn sync_backup_directory(_backup: &Path) -> std::io::Result<()> {
    Ok(())
}

pub(super) fn validate_state(state: &StoredState) -> Result<()> {
    if state.version != VERSION
        || state
            .trust
            .statements
            .values()
            .any(|s| s.permission != PairingPermission::Control)
    {
        return Err(RemoteError::StateStorage);
    }
    validate_common(state)
}

fn validate_common(state: &StoredState) -> Result<()> {
    if state.mcp_gateway_identity_revision > state.mcp_gateway_revision
        || (state.mcp_gateway_revision > 0 && state.mcp_gateway_identity_revision == 0)
    {
        return Err(RemoteError::StateStorage);
    }
    if let Some(config) = &state.mcp_gateway
        && (state.mcp_gateway_revision == 0
            || config
                .clone()
                .validated(state.trust.issuer.as_deref())
                .as_ref()
                != Ok(config))
    {
        return Err(RemoteError::StateStorage);
    }
    state.trust.validate()?;
    if state.trust.membership_initialized {
        let issuer = issuer_owned(state)?;
        for edge in state
            .trust
            .memberships
            .values()
            .filter(|s| s.issuer == issuer)
        {
            if edge.revoked == state.trust.direct_members.contains(&edge.subject) {
                return Err(RemoteError::StateStorage);
            }
        }
        for peer in &state.trust.direct_members {
            if !state
                .trust
                .memberships
                .values()
                .any(|s| s.issuer == issuer && &s.subject == peer && !s.revoked)
            {
                return Err(RemoteError::StateStorage);
            }
        }
    } else if !state.trust.memberships.is_empty() {
        return Err(RemoteError::StateStorage);
    }
    if state
        .trust
        .direct_control_pins
        .iter()
        .any(|p| !state.contacts.contains_key(p) || !state.trust.direct_members.contains(p))
    {
        return Err(RemoteError::StateStorage);
    }
    if state
        .trust
        .paired_controls
        .iter()
        .any(|peer| !state.contacts.contains_key(peer))
        || state.trust.introduced_locators.iter().any(|peer| {
            !state.contacts.contains_key(peer) || !state.trust.introduced_via.contains_key(peer)
        })
        || state
            .trust
            .introduced_via
            .keys()
            .any(|peer| !state.contacts.contains_key(peer))
    {
        return Err(RemoteError::StateStorage);
    }
    validate_grants(state, PairingPermission::Control, &state.grants)?;
    if state.contacts.len() > MAX_CONTACTS
        || state.pending_pairings.len() > MAX_CONTACTS
        || state.pending.len() > MAX_PENDING
    {
        return Err(RemoteError::Capacity);
    }
    for (id, contact) in &state.contacts {
        if id != &contact.peer_id {
            return Err(RemoteError::StateStorage);
        }
        parse_peer(id)?;
        validate_name(&contact.name)?;
        contact.locator.validate()?;
        match &contact.confirmation {
            ContactConfirmation::Pending { attempt_id: id }
            | ContactConfirmation::Confirmed { attempt_id: id } => {
                crate::protocol::validate_id(id)?
            }
        }
    }
    for (peer, pending) in &state.pending_pairings {
        if !state.contacts.contains_key(peer) {
            return Err(RemoteError::StateStorage);
        }
        crate::protocol::validate_id(&pending.attempt_id)?;
    }
    for pending in &state.pending {
        parse_peer(&pending.peer_id)?;
        crate::protocol::validate_request_id(&pending.request_id, &pending.request_id.incarnation)?;
        if pending.view.is_empty() || pending.view.len() > 128 {
            return Err(RemoteError::StateStorage);
        }
    }
    if let Some(notice) = &state.reset_notice {
        crate::protocol::validate_id(&notice.id)?;
    }
    Ok(())
}

fn validate_grants(
    state: &StoredState,
    permission: PairingPermission,
    grants: &BTreeMap<String, IncomingControlGrant>,
) -> Result<()> {
    if grants.len() > MAX_CONTACTS {
        return Err(RemoteError::Capacity);
    }
    for (id, grant) in grants {
        if id != &grant.peer_id {
            return Err(RemoteError::StateStorage);
        }
        parse_peer(id)?;
        validate_name(&grant.name)?;
        crate::protocol::validate_id(&grant.attempt_id)?;
    }
    let Some(issuer) = &state.trust.issuer else {
        return Ok(());
    };
    let revoked = |peer: &str| {
        permission == PairingPermission::Control
            && state.trust.membership_initialized
            && state.trust.forgotten_contacts.contains(peer)
    };
    for edge in state
        .trust
        .statements
        .values()
        .filter(|edge| &edge.issuer == issuer && edge.permission == permission)
    {
        let active = grants.contains_key(&edge.subject) && !revoked(&edge.subject);
        if edge.revoked == active {
            return Err(RemoteError::StateStorage);
        }
    }
    for subject in grants.keys() {
        if state
            .trust
            .statement(issuer, subject, permission)?
            .is_none_or(|edge| edge.revoked != revoked(subject))
        {
            return Err(RemoteError::StateStorage);
        }
    }
    Ok(())
}
