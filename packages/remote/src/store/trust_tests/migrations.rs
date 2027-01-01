use super::*;

#[test]
fn v5_migration_signs_only_completed_local_direct_control_and_keeps_exact_backup() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let (local, old) = device("Local");
    let (direct, sd) = device("Direct");
    let (introduced, _) = device("Introduced");
    let (profile, _) = device("Profile");
    let (incoming, _) = device("Incoming");
    pair((&local, &old), (&direct, &sd));
    grant(&old, &incoming);
    let edge = TrustStatement::issue(
        &introduced.key,
        &direct.id(),
        PairingPermission::Control,
        1,
        false,
    )
    .unwrap();
    let mut state = old.state.lock().unwrap().clone();
    state.trust.paired_controls.clear();
    let remote = TrustStatement::issue(
        &direct.key,
        &local.id(),
        PairingPermission::Control,
        1,
        false,
    )
    .unwrap();
    state
        .trust
        .statements
        .insert(remote.grant_id.clone(), remote);
    state.contacts.insert(
        introduced.id(),
        DeviceContact {
            peer_id: introduced.id(),
            name: "Introduced".into(),
            locator: DeviceLocator::default(),
            confirmation: ContactConfirmation::Confirmed {
                attempt_id: edge.grant_id[..32].into(),
            },
            paused: false,
            locator_source: LocatorSource::AuthenticatedPeer,
            hosts_sessions: true,
        },
    );
    state.trust.introduced_via.insert(
        introduced.id(),
        std::collections::BTreeSet::from([direct.id()]),
    );
    state.trust.statements.insert(edge.grant_id.clone(), edge);
    let mut old = legacy_v5(&state);
    legacy_profile_contact(&mut old, &profile);
    let bytes = serde_json::to_vec(&old).unwrap();
    atomic_write(&path, &bytes).unwrap();
    let store = DeviceStore::open(&path).unwrap();
    assert_eq!(
        std::fs::read(path.with_file_name("state.before-v5.json")).unwrap(),
        bytes
    );
    store.initialize_trust(&local).unwrap();
    let proof = store.export_trust_bundle(None).unwrap();
    assert_eq!(proof.memberships.len(), 2);
    assert!(
        proof
            .memberships
            .iter()
            .all(|s| s.issuer == local.id() && s.revision == 1 && !s.revoked)
    );
    assert!(store.is_member(&direct.id()).unwrap());
    assert!(store.is_member(&incoming.id()).unwrap());
    assert!(!store.is_member(&introduced.id()).unwrap());
    assert!(!store.is_member(&profile.id()).unwrap());
    assert!(!store.contact(&introduced.id()).unwrap().hosts_sessions);
    assert!(store.contact(&direct.id()).unwrap().hosts_sessions);
    drop(store);
    let reopened = DeviceStore::open(&path).unwrap();
    reopened.initialize_trust(&local).unwrap();
    assert_eq!(
        reopened.export_trust_bundle(None).unwrap().memberships,
        proof.memberships
    );
}

#[test]
fn ambiguous_v5_control_then_telemetry_history_is_preserved_and_explicit_repair_recovers() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let (a, sa) = device("A");
    let (b, sb) = device("B");
    pair((&a, &sa), (&b, &sb));
    sa.merge_trust_bundle(
        &b.id(),
        &sb.export_trust_bundle(Some(&descriptor(&b))).unwrap(),
    )
    .unwrap();
    let mut old = legacy_v5(&sa.state.lock().unwrap());
    old["contacts"][b.id()]["pairing_permission"] = serde_json::json!("telemetryProfileRead");
    let bytes = serde_json::to_vec(&old).unwrap();
    atomic_write(&path, &bytes).unwrap();
    let store = DeviceStore::open(&path).unwrap();
    store.initialize_trust(&a).unwrap();
    assert!(!store.is_member(&b.id()).unwrap());
    assert!(!store.is_pinned(&b.id()).unwrap());
    assert!(
        store
            .export_trust_bundle(None)
            .unwrap()
            .statements
            .iter()
            .any(|s| s.issuer == b.id())
    );
    assert_eq!(
        std::fs::read(path.with_file_name("state.before-v5.json")).unwrap(),
        bytes
    );
    pin_attempt(&store, &b, 'd');
    assert!(store.is_member(&b.id()).unwrap());
    assert!(store.contact(&b.id()).unwrap().hosts_sessions);
}

#[test]
fn v5_revoke_and_forget_survive_migration_and_cannot_be_reversed_by_legacy_statements() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    let (c, sc) = device("C");
    pair((&a, &sa), (&p, &sp));
    pair((&p, &sp), (&c, &sc));
    grant(&sa, &c);
    sa.revoke_grant(&c.id()).unwrap();
    let mut state = sa.state.lock().unwrap().clone();
    state.grants.remove(&c.id());
    state.trust.forgotten_contacts.clear();
    let bytes = serde_json::to_vec(&legacy_v5(&state)).unwrap();
    atomic_write(&path, &bytes).unwrap();
    let store = DeviceStore::open(&path).unwrap();
    store.initialize_trust(&a).unwrap();
    store.merge_trust_bundle(&p.id(), &bundle(&[&sp])).unwrap();
    assert!(!store.is_member(&c.id()).unwrap());
    assert!(store.is_member(&p.id()).unwrap());
}

#[test]
fn v5_forgotten_peer_with_incoming_grant_is_migrated_without_restoring_membership() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let (a, sa) = device("A");
    let (p, _) = device("P");
    grant(&sa, &p);
    let mut state = sa.state.lock().unwrap().clone();
    state.trust.forgotten_contacts.insert(p.id());
    let bytes = serde_json::to_vec(&legacy_v5(&state)).unwrap();
    atomic_write(&path, &bytes).unwrap();
    let store = DeviceStore::open(&path).unwrap();
    store.initialize_trust(&a).unwrap();
    assert!(!store.is_member(&p.id()).unwrap());
    assert!(store.snapshot().unwrap().members.is_empty());
    assert_eq!(
        std::fs::read(path.with_file_name("state.before-v5.json")).unwrap(),
        bytes
    );
    drop(store);
    let store = DeviceStore::open(&path).unwrap();
    store.initialize_trust(&a).unwrap();
    assert!(!store.is_member(&p.id()).unwrap());
}

#[test]
fn v6_retires_profile_only_peers_without_losing_members_revocations_or_control_retries() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let (local, store) = device("Local");
    let (direct, bridge) = device("Direct");
    let (introduced, target) = device("Introduced");
    let (revoked, _) = device("Revoked");
    let (retired, _) = device("Profile only");
    let (retry, _) = device("Control retry");
    pair((&local, &store), (&direct, &bridge));
    pair((&direct, &bridge), (&introduced, &target));
    let mut proof = bundle(&[&bridge]);
    proof.contacts.push(contact(&introduced, Some(false)));
    store.merge_trust_bundle(&direct.id(), &proof).unwrap();
    store.pause(&introduced.id(), true).unwrap();
    grant(&store, &revoked);
    store.revoke_grant(&revoked.id()).unwrap();
    let before = store.export_trust_bundle(None).unwrap();
    let mut old = legacy_v6(&store.state.lock().unwrap());
    for peer in [&direct, &introduced] {
        old["contacts"][peer.id()]["pairing_permission"] =
            serde_json::json!("telemetryProfileRead");
    }
    for peer in [&revoked, &retired, &retry] {
        legacy_profile_contact(&mut old, peer);
        legacy_profile_grant(&mut old, peer);
        let edge = TrustStatement::issue(
            &local.key,
            &peer.id(),
            PairingPermission::TelemetryProfileRead,
            1,
            false,
        )
        .unwrap();
        old["trust"]["statements"][&edge.grant_id] = serde_json::json!(edge);
    }
    old["contacts"][retired.id()]["confirmation"]["state"] = serde_json::json!("pending");
    for peer in [&retired, &direct] {
        old["pending_pairings"][peer.id()] = serde_json::json!({
            "permission": "telemetryProfileRead", "attempt_id": "c".repeat(32),
        });
    }
    old["pending_pairings"][retry.id()] = serde_json::json!({
        "permission": "control", "attempt_id": "e".repeat(32),
    });
    let source = serde_json::to_vec(&old).unwrap();
    atomic_write(&path, &source).unwrap();
    for _ in 0..2 {
        let store = DeviceStore::open(&path).unwrap();
        store.initialize_trust(&local).unwrap();
        assert!(store.control_ingress().unwrap());
        let after = store.export_trust_bundle(None).unwrap();
        assert_eq!(after.memberships, before.memberships);
        assert_eq!(after.statements, before.statements);
        assert!(store.active_member(&direct.id()).unwrap());
        assert!(store.contact(&direct.id()).unwrap().hosts_sessions);
        assert!(store.is_member(&introduced.id()).unwrap());
        assert!(!store.active_member(&introduced.id()).unwrap());
        assert!(!store.contact(&introduced.id()).unwrap().hosts_sessions);
        assert_eq!(store.pending_pairing_peers().unwrap(), vec![retry.id()]);
        assert!(matches!(store.contact(&retry.id()).unwrap().confirmation,
            ContactConfirmation::Pending { attempt_id } if attempt_id == "e".repeat(32)));
        for peer in [&revoked, &retired, &retry] {
            assert!(
                store
                    .confirm_pin(&peer.id(), &"c".repeat(32), Some(true))
                    .is_err()
            );
            assert!(!store.is_member(&peer.id()).unwrap());
            assert!(
                store
                    .pairing_grant(&peer.id(), &"c".repeat(32))
                    .unwrap()
                    .is_none()
            );
        }
        assert!(!store.is_pinned(&retired.id()).unwrap());
        assert_eq!(
            std::fs::read(path.with_file_name("state.before-v6.json")).unwrap(),
            source
        );
        let migrated = std::fs::read_to_string(&path).unwrap();
        for removed in [
            "profile_grants",
            "pairing_permission",
            "telemetryProfileRead",
        ] {
            assert!(!migrated.contains(removed));
        }
    }
    let store = DeviceStore::open(&path).unwrap();
    store.initialize_trust(&local).unwrap();
    store
        .confirm_pin(&retry.id(), &"e".repeat(32), Some(false))
        .unwrap();
    assert!(store.active_member(&retry.id()).unwrap());
    assert!(!store.contact(&retry.id()).unwrap().hosts_sessions);
}

#[test]
fn malformed_retired_grants_and_permissions_are_not_silently_dropped() {
    let (local, store) = device("Local");
    let (peer, _) = device("Profile only");
    let mut old = legacy_v6(&store.state.lock().unwrap());
    legacy_profile_contact(&mut old, &peer);
    legacy_profile_grant(&mut old, &peer);
    let edge = TrustStatement::issue(
        &local.key,
        &peer.id(),
        PairingPermission::TelemetryProfileRead,
        1,
        false,
    )
    .unwrap();
    old["trust"]["statements"][&edge.grant_id] = serde_json::json!(edge);
    let mut invalid_permission = old.clone();
    invalid_permission["contacts"][peer.id()]["pairing_permission"] = serde_json::json!("newScope");
    let mut invalid_grant = old.clone();
    invalid_grant["profile_grants"][peer.id()]["extra"] = serde_json::json!(true);
    let mut missing_grant = old.clone();
    missing_grant["profile_grants"] = serde_json::json!({});
    let mut bad_signature = old;
    bad_signature["trust"]["statements"][&edge.grant_id]["signature"] = serde_json::json!([]);
    for value in [
        invalid_permission,
        invalid_grant,
        missing_grant,
        bad_signature,
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.json");
        let source = serde_json::to_vec(&value).unwrap();
        atomic_write(&path, &source).unwrap();
        assert!(DeviceStore::open(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), source);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

#[test]
fn unknown_or_corrupt_v5_v6_never_rewrites_source_or_creates_backup() {
    let (a, sa) = device("A");
    let (p, _) = device("P");
    grant(&sa, &p);
    let current = legacy_v6(&sa.state.lock().unwrap());
    let legacy = legacy_v5(&sa.state.lock().unwrap());
    for valid in [&current, &legacy] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.json");
        atomic_write(&path, &serde_json::to_vec(valid).unwrap()).unwrap();
        drop(DeviceStore::open(&path).unwrap());
    }
    let mut unknown = legacy.clone();
    unknown["trust"]["membership_initialized"] = serde_json::json!(true);
    let mut corrupt = current.clone();
    let signature_byte = &mut corrupt["trust"]["memberships"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()["signature"][0];
    *signature_byte = serde_json::json!(signature_byte.as_u64().unwrap() ^ 1);
    let mut inconsistent = current.clone();
    inconsistent["trust"]["direct_members"] = serde_json::json!([]);
    let mut future = current;
    future["version"] = serde_json::json!(99);
    for (json, expected) in [
        (unknown, RemoteError::StateStorage),
        (corrupt, RemoteError::Unauthorized),
        (inconsistent, RemoteError::StateStorage),
        (future, RemoteError::StateStorage),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.json");
        let bytes = serde_json::to_vec(&json).unwrap();
        atomic_write(&path, &bytes).unwrap();
        assert!(
            matches!(DeviceStore::open(&path), Err(error) if error == expected),
            "invalid state for {} must reach {expected:?}",
            a.id()
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

#[test]
fn v4_migration_preserves_bytes_and_signs_only_local_incoming_decisions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let local = DeviceIdentity::generate("Local".into()).unwrap();
    let (a, _) = device("A");
    let (b, _) = device("B");
    let old = DeviceStore::memory();
    pin(&old, &a);
    grant(&old, &a);
    let mut json = legacy_v6(&old.state.lock().unwrap());
    legacy_profile_grant(&mut json, &b);
    legacy_profile_contact(&mut json, &b);
    json["contacts"][a.id()]["pairing_permission"] = serde_json::json!("telemetryProfileRead");
    // v4 persisted the confirmed pin as authorized before trust was initialized.
    json["contacts"][a.id()]["control_authorized"] = serde_json::json!(true);
    json["version"] = serde_json::json!(4);
    json.as_object_mut().unwrap().remove("trust");
    let bytes = serde_json::to_vec(&json).unwrap();
    atomic_write(&path, &bytes).unwrap();
    let migrated = DeviceStore::open(&path).unwrap();
    assert_eq!(
        std::fs::read(path.with_file_name("state.before-v4.json")).unwrap(),
        bytes
    );
    assert!(migrated.export_trust_bundle(None).is_err());
    migrated.initialize_trust(&local).unwrap();
    let bundle = migrated.export_trust_bundle(None).unwrap();
    assert_eq!(bundle.statements.len(), 1);
    assert_eq!(bundle.statements[0].permission, PairingPermission::Control);
    assert!(!migrated.is_pinned(&b.id()).unwrap());
    assert!(
        bundle
            .statements
            .iter()
            .all(|s| s.issuer == local.id() && s.revision == 1 && !s.revoked)
    );
    assert!(migrated.is_member(&a.id()).unwrap());
    assert!(!migrated.is_member(&b.id()).unwrap());
    assert!(migrated.contact(&a.id()).unwrap().hosts_sessions);
    drop(migrated);
    let reopened = DeviceStore::open(&path).unwrap();
    assert_eq!(
        reopened.initialize_trust(&a),
        Err(RemoteError::PeerMismatch)
    );
    reopened.initialize_trust(&local).unwrap();
    assert_eq!(
        reopened.export_trust_bundle(None).unwrap().statements,
        bundle.statements
    );
}

#[test]
fn v7_drops_persisted_session_hosting_and_rederives_it() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let local = DeviceIdentity::generate("Local".into()).unwrap();
    let (peer, _) = device("Peer");
    let store = DeviceStore::open(&path).unwrap();
    store.initialize_trust(&local).unwrap();
    pin(&store, &peer);
    assert!(store.contact(&peer.id()).unwrap().hosts_sessions);
    drop(store);

    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(json["version"], 8);
    assert!(json["contacts"][peer.id()].get("hosts_sessions").is_none());
    json["version"] = serde_json::json!(7);
    // A stale persisted value must not win over the derived one.
    json["contacts"][peer.id()]["control_authorized"] = serde_json::json!(false);
    let bytes = serde_json::to_vec(&json).unwrap();
    atomic_write(&path, &bytes).unwrap();

    let migrated = DeviceStore::open(&path).unwrap();
    assert_eq!(
        std::fs::read(path.with_file_name("state.before-v7.json")).unwrap(),
        bytes
    );
    assert!(migrated.contact(&peer.id()).unwrap().hosts_sessions);
    let rewritten: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(rewritten["version"], 8);
    assert!(
        rewritten["contacts"][peer.id()]
            .get("control_authorized")
            .is_none()
    );
}

#[test]
fn v4_backup_failure_preserves_source_and_bundle_capacity_rejects_before_mutation() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let mut json = legacy_v6(&StoredState::default());
    json["version"] = serde_json::json!(4);
    json.as_object_mut().unwrap().remove("trust");
    let bytes = serde_json::to_vec(&json).unwrap();
    atomic_write(&path, &bytes).unwrap();
    std::fs::create_dir(path.with_file_name("state.before-v4.json")).unwrap();
    std::fs::create_dir(
        path.with_file_name(format!("state.before-v4-{:x}.json", Sha256::digest(&bytes))),
    )
    .unwrap();
    assert!(DeviceStore::open(&path).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    let (a, sa) = device("A");
    let (b, sb) = device("B");
    pin(&sa, &b);
    grant(&sb, &a);
    let mut proof = sb.export_trust_bundle(None).unwrap();
    proof.statements = vec![proof.statements[0].clone(); crate::trust::MAX_STATEMENTS + 1];
    assert_eq!(
        sa.merge_trust_bundle(&b.id(), &proof),
        Err(RemoteError::Capacity)
    );
    assert!(sa.export_trust_bundle(None).unwrap().statements.is_empty());
}
