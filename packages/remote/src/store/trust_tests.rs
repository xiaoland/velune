use super::*;
use crate::trust::{MembershipStatement, TrustStatement};
use sha2::{Digest, Sha256};

mod migrations;
mod revocation;

fn device(name: &str) -> (DeviceIdentity, DeviceStore) {
    let identity = DeviceIdentity::generate(name.into()).unwrap();
    let store = DeviceStore::memory();
    store.initialize_trust(&identity).unwrap();
    store.set_local_execution_capability(true).unwrap();
    (identity, store)
}
fn grant_attempt(store: &DeviceStore, peer: &DeviceIdentity, attempt: char) {
    store
        .commit_grant(
            IncomingControlGrant {
                peer_id: peer.id(),
                name: peer.name().into(),
                attempt_id: attempt.to_string().repeat(32),
            },
            None,
        )
        .unwrap();
}
fn grant(store: &DeviceStore, peer: &DeviceIdentity) {
    grant_attempt(store, peer, 'a');
}
fn pin_attempt(store: &DeviceStore, peer: &DeviceIdentity, attempt: char) {
    store
        .save_pin(DeviceContact {
            peer_id: peer.id(),
            name: peer.name().into(),
            locator: DeviceLocator::default(),
            confirmation: ContactConfirmation::Pending {
                attempt_id: attempt.to_string().repeat(32),
            },
            paused: false,
            locator_source: LocatorSource::PairingOffer,
            hosts_sessions: false,
        })
        .unwrap();
    store
        .confirm_pin(&peer.id(), &attempt.to_string().repeat(32), None)
        .unwrap();
}
fn pin(store: &DeviceStore, peer: &DeviceIdentity) {
    pin_attempt(store, peer, 'b');
}
fn pair(controller: (&DeviceIdentity, &DeviceStore), target: (&DeviceIdentity, &DeviceStore)) {
    pin(controller.1, target.0);
    grant(target.1, controller.0);
}
fn descriptor(peer: &DeviceIdentity) -> EndpointDescriptor {
    EndpointDescriptor {
        version: PROTOCOL_VERSION,
        endpoint_id: peer.id(),
        name: peer.name().into(),
        incarnation: "f".repeat(32),
        relay_urls: vec![],
        direct_addresses: vec![],
        lookup_urls: vec![],
    }
}
fn contact(peer: &DeviceIdentity, can_execute: Option<bool>) -> TrustContact {
    TrustContact {
        peer_id: peer.id(),
        name: peer.name().into(),
        locator: DeviceLocator::default(),
        can_execute,
    }
}
fn bundle(stores: &[&DeviceStore]) -> TrustBundle {
    let mut statements = BTreeMap::new();
    let mut memberships = BTreeMap::new();
    for store in stores {
        let b = store.export_trust_bundle(None).unwrap();
        for s in b.statements {
            statements.insert(s.grant_id.clone(), s);
        }
        for s in b.memberships {
            memberships.insert(s.membership_id.clone(), s);
        }
    }
    TrustBundle {
        statements: statements.into_values().collect(),
        memberships: memberships.into_values().collect(),
        ..Default::default()
    }
}
fn legacy_v6(state: &StoredState) -> serde_json::Value {
    let mut value = serde_json::to_value(state).unwrap();
    value["version"] = serde_json::json!(6);
    value.as_object_mut().unwrap().remove("control_ingress");
    value["profile_grants"] = serde_json::json!({});
    for (peer, contact) in value["contacts"].as_object_mut().unwrap() {
        contact["pairing_permission"] = serde_json::json!("control");
        contact["control_authorized"] = serde_json::json!(state.contacts[peer].hosts_sessions);
    }
    for pending in value["pending_pairings"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        pending["permission"] = serde_json::json!("control");
    }
    value
}
fn legacy_v5(state: &StoredState) -> serde_json::Value {
    let mut value = legacy_v6(state);
    value["version"] = serde_json::json!(5);
    let trust = value["trust"].as_object_mut().unwrap();
    for field in [
        "memberships",
        "direct_members",
        "direct_control_pins",
        "membership_initialized",
        "local_execution_capability",
        "execution_capabilities",
    ] {
        trust.remove(field);
    }
    value
}

fn legacy_profile_contact(source: &mut serde_json::Value, peer: &DeviceIdentity) {
    source["contacts"][peer.id()] = serde_json::json!({
        "peer_id": peer.id(), "name": peer.name(), "paused": false,
        "locator": DeviceLocator::default(), "locator_source": "pairingOffer",
        "confirmation": { "state": "confirmed", "attempt_id": "c".repeat(32) },
        "control_authorized": false, "pairing_permission": "telemetryProfileRead",
    });
}
fn legacy_profile_grant(source: &mut serde_json::Value, peer: &DeviceIdentity) {
    source["profile_grants"][peer.id()] = serde_json::json!({
        "peer_id": peer.id(), "name": peer.name(), "attempt_id": "c".repeat(32),
    });
}

#[test]
fn common_phone_admits_computers_bidirectionally_without_becoming_execution_target() {
    let (p, sp) = device("Phone");
    sp.set_local_execution_capability(false).unwrap();
    let (a, sa) = device("A");
    let (c, sc) = device("C");
    pair((&p, &sp), (&a, &sa));
    pair((&p, &sp), (&c, &sc));
    let mut proof = bundle(&[&sp, &sa, &sc]);
    proof.contacts = vec![
        contact(&p, Some(false)),
        contact(&a, Some(true)),
        contact(&c, Some(true)),
    ];
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    assert_eq!(sa.membership_proof(&c.id()).unwrap().statements.len(), 2);
    sc.merge_trust_bundle(&p.id(), &proof).unwrap();
    assert!(sa.allows_control(&a.id(), &c.id()).unwrap());
    assert!(sc.allows_control(&c.id(), &a.id()).unwrap());
    assert!(sa.is_member(&p.id()).unwrap());
    assert!(sa.active_member(&p.id()).unwrap());
    assert!(!sa.contact(&p.id()).unwrap().hosts_sessions);
    assert!(sa.contact(&c.id()).unwrap().hosts_sessions);
    assert_eq!(sa.introducers_for(&c.id()).unwrap(), vec![p.id()]);
    assert!(
        !sa.snapshot()
            .unwrap()
            .incoming_grants
            .iter()
            .any(|g| g.peer_id == c.id())
    );
    assert!(
        sa.snapshot()
            .unwrap()
            .members
            .iter()
            .any(|m| m.peer_id == c.id() && m.can_execute == Some(true))
    );
    assert!(!sa.allows_control(&c.id(), &a.id()).unwrap());
}

#[test]
fn stranger_reverse_statement_old_control_and_profile_do_not_admit_members() {
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    let (x, sx) = device("X");
    pair((&a, &sa), (&p, &sp));
    grant(&sx, &p);
    let bad = bundle(&[&sx]);
    assert!(sa.merge_trust_bundle(&x.id(), &bad).is_err());
    sa.merge_trust_bundle(&p.id(), &bad).unwrap();
    assert!(!sa.is_member(&x.id()).unwrap());
    assert!(
        sa.export_trust_bundle(None)
            .unwrap()
            .memberships
            .iter()
            .all(|s| s.issuer != x.id())
    );
    let (t, _) = device("Telemetry");
    let mut legacy = TrustBundle::default();
    legacy.statements.push(
        TrustStatement::issue(
            &p.key,
            &t.id(),
            PairingPermission::TelemetryProfileRead,
            1,
            false,
        )
        .unwrap(),
    );
    legacy.statements.push(
        TrustStatement::issue(&p.key, &x.id(), PairingPermission::Control, 1, false).unwrap(),
    );
    sa.merge_trust_bundle(&p.id(), &legacy).unwrap();
    assert!(!sa.is_member(&x.id()).unwrap());
    assert!(!sa.is_member(&t.id()).unwrap());
    assert!(
        sa.export_trust_bundle(None)
            .unwrap()
            .statements
            .iter()
            .all(|s| s.permission == PairingPermission::Control)
    );
}

#[test]
fn membership_signature_authenticates_every_field_and_separates_permission_purpose() {
    let (a, sa) = device("A");
    let (b, _) = device("B");
    let (c, _) = device("C");
    pin(&sa, &b);
    let member = sa.export_trust_bundle(None).unwrap().memberships.remove(0);
    member.verify().unwrap();
    for field in 0..9 {
        let mut changed = member.clone();
        match field {
            0 => changed.version += 1,
            1 => changed.issuer = c.id(),
            2 => changed.subject = c.id(),
            3 => changed.membership_id = "0".repeat(64),
            4 => changed.revision += 1,
            5 => changed.revoked = true,
            6 => changed.signature[0] ^= 1,
            7 => changed.revision = 0,
            _ => {
                changed.signature.pop();
            }
        }
        assert!(changed.verify().is_err(), "field {field}");
    }
    let old = TrustStatement::issue(&a.key, &b.id(), PairingPermission::Control, 1, false).unwrap();
    let mut confused = member;
    confused.signature = old.signature;
    assert!(confused.verify().is_err());
}

#[test]
fn capability_self_report_beats_forwarded_hints_and_survives_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let a = DeviceIdentity::generate("A".into()).unwrap();
    let sa = DeviceStore::open(&path).unwrap();
    sa.initialize_trust(&a).unwrap();
    let (p, sp) = device("Phone");
    let (b, sb) = device("B");
    pair((&a, &sa), (&p, &sp));
    pair((&a, &sa), (&b, &sb));
    assert!(sa.contact(&p.id()).unwrap().hosts_sessions);
    sp.set_local_execution_capability(false).unwrap();
    let self_bundle = sp.export_trust_bundle(Some(&descriptor(&p))).unwrap();
    sa.merge_trust_bundle(&p.id(), &self_bundle).unwrap();
    assert!(sa.is_member(&p.id()).unwrap());
    assert!(sa.active_member(&p.id()).unwrap());
    assert!(!sa.contact(&p.id()).unwrap().hosts_sessions);
    let mut hint = TrustBundle::default();
    hint.contacts.push(contact(&p, Some(true)));
    sa.merge_trust_bundle(&b.id(), &hint).unwrap();
    assert!(!sa.contact(&p.id()).unwrap().hosts_sessions);
    assert_eq!(
        sa.snapshot()
            .unwrap()
            .members
            .iter()
            .find(|m| m.peer_id == p.id())
            .unwrap()
            .can_execute,
        Some(false)
    );
    assert!(
        sa.export_trust_bundle(None)
            .unwrap()
            .contacts
            .iter()
            .any(|m| m.peer_id == p.id() && m.can_execute == Some(false))
    );
    drop(sa);
    let sa = DeviceStore::open(&path).unwrap();
    sa.initialize_trust(&a).unwrap();
    sa.merge_trust_bundle(&b.id(), &hint).unwrap();
    assert!(!sa.contact(&p.id()).unwrap().hosts_sessions);
    sp.set_local_execution_capability(true).unwrap();
    sa.merge_trust_bundle(
        &p.id(),
        &sp.export_trust_bundle(Some(&descriptor(&p))).unwrap(),
    )
    .unwrap();
    assert!(sa.contact(&p.id()).unwrap().hosts_sessions);
}

#[test]
fn unknown_introduced_target_is_member_but_not_automatic_execution_target() {
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    let (c, sc) = device("C");
    pair((&a, &sa), (&p, &sp));
    pair((&p, &sp), (&c, &sc));
    let mut proof = bundle(&[&sp]);
    proof.contacts.push(contact(&c, None));
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    assert!(sa.is_member(&c.id()).unwrap());
    assert!(!sa.contact(&c.id()).unwrap().hosts_sessions);
    assert_eq!(sa.introducers_for(&c.id()).unwrap(), vec![p.id()]);
    sa.merge_trust_bundle(
        &c.id(),
        &sc.export_trust_bundle(Some(&descriptor(&c))).unwrap(),
    )
    .unwrap();
    assert!(sa.contact(&c.id()).unwrap().hosts_sessions);
}

#[test]
fn member_projection_includes_grant_only_members_without_fabricated_pairing_attempts() {
    let (a, sa) = device("A");
    let (p, _) = device("Phone");
    grant(&sa, &p);
    let snapshot = sa.snapshot().unwrap();
    assert!(snapshot.contacts.is_empty());
    assert!(sa.active_member(&p.id()).unwrap());
    assert_eq!(snapshot.members.len(), 1);
    assert_eq!(snapshot.members[0].name, "Phone");
    assert_eq!(snapshot.members[0].can_execute, None);
    assert_eq!(snapshot.incoming_grants[0].attempt_id, "a".repeat(32));
    sa.revoke_grant(&p.id()).unwrap();
    assert!(sa.snapshot().unwrap().members.is_empty());
    assert!(!sa.active_member(&p.id()).unwrap());
    assert_eq!(
        sa.snapshot().unwrap().incoming_grants[0].attempt_id,
        "a".repeat(32)
    );
    assert!(
        sa.pairing_grant(&p.id(), &"a".repeat(32))
            .unwrap()
            .is_none()
    );
    assert!(!sa.allows_control(&a.id(), &p.id()).unwrap());
}

#[test]
fn locator_priority_pause_pending_pairing_and_invalid_bundle_are_preserved() {
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    let (c, sc) = device("C");
    pair((&a, &sa), (&p, &sp));
    pair((&p, &sp), (&c, &sc));
    sa.save_pin(DeviceContact {
        peer_id: c.id(),
        name: "Pending".into(),
        locator: DeviceLocator::default(),
        confirmation: ContactConfirmation::Pending {
            attempt_id: "d".repeat(32),
        },
        paused: false,
        locator_source: LocatorSource::PairingOffer,
        hosts_sessions: false,
    })
    .unwrap();
    let mut proof = bundle(&[&sp]);
    proof.contacts.push(contact(&c, Some(true)));
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    assert!(sa.pending_pairing(&c.id()).unwrap().is_some());
    assert!(matches!(
        sa.contact(&c.id()).unwrap().confirmation,
        ContactConfirmation::Confirmed { .. }
    ));
    let locator = DeviceLocator {
        direct_addresses: vec!["127.0.0.1:12345".parse().unwrap()],
        ..Default::default()
    };
    sa.update_locator(&c.id(), "C authenticated".into(), locator.clone())
        .unwrap();
    sa.pause(&c.id(), true).unwrap();
    proof.contacts[0].name = "Stale C".into();
    proof.contacts[0].locator = DeviceLocator::default();
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    assert_eq!(
        sa.contact(&c.id()).unwrap().locator.direct_addresses,
        locator.direct_addresses
    );
    assert_eq!(sa.contact(&c.id()).unwrap().name, "C authenticated");
    assert!(sa.introducers_for(&c.id()).unwrap().is_empty());
    let before = sa.version();
    proof.contacts[0]
        .locator
        .relay_urls
        .push("file:///invalid".into());
    assert!(sa.merge_trust_bundle(&p.id(), &proof).is_err());
    assert_eq!(sa.version(), before);
}

#[test]
fn descriptor_export_duplicate_gossip_and_conflicts_are_atomic() {
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    pair((&a, &sa), (&p, &sp));
    let proof = sp.export_trust_bundle(Some(&descriptor(&p))).unwrap();
    assert!(
        proof
            .contacts
            .iter()
            .any(|c| c.peer_id == p.id() && c.can_execute == Some(true))
    );
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    let version = sa.version();
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    assert_eq!(sa.version(), version);
    let mut bad = descriptor(&p);
    bad.endpoint_id = a.id();
    assert!(sp.export_trust_bundle(Some(&bad)).is_err());
    let mut conflict = TrustBundle::default();
    conflict
        .memberships
        .push(MembershipStatement::issue(&p.key, &a.id(), 1, true).unwrap());
    assert!(sa.merge_trust_bundle(&p.id(), &conflict).is_err());
    assert_eq!(sa.version(), version);
    let mut oversized = proof.clone();
    oversized.memberships = vec![proof.memberships[0].clone(); crate::trust::MAX_STATEMENTS + 1];
    assert!(matches!(
        sa.merge_trust_bundle(&p.id(), &oversized),
        Err(RemoteError::Capacity)
    ));
    assert_eq!(sa.version(), version);
}

#[test]
fn foreign_membership_flood_does_not_consume_local_consent_capacity() {
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    pair((&a, &sa), (&p, &sp));
    let mut foreign = TrustBundle::default();
    for _ in 0..=crate::trust::MAX_FOREIGN_STATEMENTS {
        let peer = iroh::SecretKey::generate().public().to_string();
        foreign
            .memberships
            .push(MembershipStatement::issue(&p.key, &peer, 1, false).unwrap());
    }
    assert_eq!(
        sa.merge_trust_bundle(&p.id(), &foreign),
        Err(RemoteError::Capacity)
    );
    assert_eq!(sa.export_trust_bundle(None).unwrap().memberships.len(), 1);
    let (c, _) = device("C");
    grant(&sa, &c);
    assert!(sa.is_member(&c.id()).unwrap());
}

#[test]
fn every_statement_field_and_signature_is_authenticated() {
    let (a, _) = device("A");
    let (b, sb) = device("B");
    let (c, _) = device("C");
    grant(&sb, &a);
    let statement = sb.export_trust_bundle(None).unwrap().statements.remove(0);
    statement.verify().unwrap();
    for field in 0..9 {
        let mut changed = statement.clone();
        match field {
            0 => changed.version += 1,
            1 => changed.issuer = c.id(),
            2 => changed.subject = c.id(),
            3 => changed.permission = PairingPermission::TelemetryProfileRead,
            4 => changed.grant_id = "0".repeat(64),
            5 => changed.revision += 1,
            6 => changed.revoked = true,
            7 => changed.signature[0] ^= 1,
            _ => {
                changed.signature.pop();
            }
        }
        assert!(changed.verify().is_err(), "field {field}");
    }
    assert_eq!(statement.issuer, b.id());
}

#[test]
fn forgetting_drops_the_devices_unconfirmed_outcomes() {
    let (_, sa) = device("A");
    let (c, _) = device("C");
    pin(&sa, &c);
    sa.record_pending(serde_json::from_value(serde_json::json!({
            "peer_id":c.id(), "request_id":{"incarnation":"a".repeat(32),"client":"b".repeat(32),"sequence":1},
            "view":"synthetic-view", "execution":{"expected_revision":null}, "kind":"readComposerOwner",
            "runtime_id":null,"conversation_id":null,"status":"recorded"
        })).unwrap()).unwrap();
    sa.forget_contact(&c.id()).unwrap();
    assert!(!sa.is_pinned(&c.id()).unwrap());
    assert!(sa.snapshot().unwrap().pending.is_empty());
    assert!(
        sa.state
            .lock()
            .unwrap()
            .trust
            .forgotten_contacts
            .contains(&c.id())
    );
}

#[test]
fn recovered_outcomes_survive_restart_and_yield_slots_to_other_devices() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let first = DeviceIdentity::generate("First".into()).unwrap();
    let second = DeviceIdentity::generate("Second".into()).unwrap();
    let operation = |peer: &DeviceIdentity, sequence| PendingOperation {
        peer_id: peer.id(),
        request_id: RequestId {
            incarnation: "a".repeat(32),
            client: "b".repeat(32),
            sequence,
        },
        view: "synthetic-view".into(),
        execution: velune_application_api::ExecutionContext {
            expected_revision: None,
        },
        kind: velune_application_api::CommandKind::ReadComposerOwner,
        runtime_id: None,
        conversation_id: None,
        status: PendingStatus::TransportFailed,
    };
    let store = DeviceStore::open(&path).unwrap();
    store
        .change(|state| {
            state.pending = (1..=MAX_PENDING as u64)
                .map(|id| operation(&first, id))
                .collect();
            Ok(())
        })
        .unwrap();
    assert_eq!(
        store.record_pending(operation(&second, 1)),
        Err(RemoteError::Capacity)
    );
    let recovered = operation(&first, 1).request_id;
    store
        .update_pending(&first.id(), &recovered, PendingStatus::Completed)
        .unwrap();
    store
        .update_pending(&first.id(), &recovered, PendingStatus::Unknown)
        .unwrap();
    drop(store);

    let reopened = DeviceStore::open(&path).unwrap();
    assert_eq!(
        reopened.snapshot().unwrap().pending[0].status,
        PendingStatus::Completed
    );
    reopened.record_pending(operation(&second, 1)).unwrap();
    let pending = reopened.snapshot().unwrap().pending;
    assert_eq!(pending.len(), MAX_PENDING);
    assert!(
        !pending
            .iter()
            .any(|op| op.peer_id == first.id() && op.request_id == recovered)
    );
    assert!(pending.iter().any(|op| op.peer_id == second.id()));
}

#[test]
fn failed_revocation_write_disables_old_authority_until_store_is_reopened() {
    let directory = tempfile::tempdir().unwrap();
    let original = directory.path().join("original");
    std::fs::create_dir(&original).unwrap();
    let path = original.join("state.json");
    let local = DeviceIdentity::generate("Local".into()).unwrap();
    let (a, _) = device("A");
    let store = DeviceStore::open(&path).unwrap();
    store.initialize_trust(&local).unwrap();
    grant(&store, &a);
    let saved = directory.path().join("saved");
    std::fs::rename(&original, &saved).unwrap();
    assert_eq!(store.revoke_grant(&a.id()), Err(RemoteError::StateStorage));
    assert_eq!(
        store.allows_control(&local.id(), &a.id()),
        Err(RemoteError::StateStorage)
    );
    assert!(matches!(
        store.pairing_grant(&a.id(), &"a".repeat(32)),
        Err(RemoteError::StateStorage)
    ));
    assert!(store.export_trust_bundle(None).is_err());
    assert!(store.initialize_trust(&local).is_err());
    let reopened = DeviceStore::open(&saved.join("state.json")).unwrap();
    reopened.initialize_trust(&local).unwrap();
    reopened.revoke_grant(&a.id()).unwrap();
    assert!(!reopened.allows_control(&local.id(), &a.id()).unwrap());
}
