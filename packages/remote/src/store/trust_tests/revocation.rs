use super::*;

#[test]
fn revoke_excludes_original_member_and_intermediate_but_preserves_independent_paths() {
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    let (q, sq) = device("Q");
    let (c, sc) = device("C");
    pair((&p, &sp), (&a, &sa));
    pair((&p, &sp), (&c, &sc));
    pair((&q, &sq), (&a, &sa));
    pair((&q, &sq), (&c, &sc));
    let old = bundle(&[&sa, &sp, &sq, &sc]);
    sc.merge_trust_bundle(&p.id(), &old).unwrap();
    sc.revoke_grant(&p.id()).unwrap();
    assert!(!sc.is_member(&p.id()).unwrap());
    assert!(sc.is_member(&a.id()).unwrap());
    assert!(
        sc.membership_proof(&a.id())
            .unwrap()
            .statements
            .iter()
            .all(|s| s.subject != p.id())
    );
    sc.revoke_grant(&a.id()).unwrap();
    assert!(!sc.allows_control(&c.id(), &a.id()).unwrap());
    sc.merge_trust_bundle(&q.id(), &old).unwrap();
    assert!(!sc.is_member(&a.id()).unwrap());
    assert!(sc.is_member(&q.id()).unwrap());
    assert!(
        sc.snapshot()
            .unwrap()
            .members
            .iter()
            .all(|m| m.peer_id != a.id() && m.peer_id != p.id())
    );
    let mut injected = TrustBundle::default();
    injected
        .memberships
        .push(MembershipStatement::issue(&c.key, &a.id(), 99, false).unwrap());
    assert!(sc.merge_trust_bundle(&q.id(), &injected).is_err());
    pin_attempt(&sc, &a, 'e');
    assert!(sc.is_member(&a.id()).unwrap());
    let revived = sc
        .export_trust_bundle(None)
        .unwrap()
        .memberships
        .into_iter()
        .find(|s| s.issuer == c.id() && s.subject == a.id())
        .unwrap();
    assert_eq!(revived.revision, 2);
    assert!(!revived.revoked);
}

#[test]
fn exclusion_survives_replay_restart_and_old_confirmed_receipt() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let (a, _) = device("A");
    let (p, sp) = device("P");
    let c = DeviceIdentity::generate("C".into()).unwrap();
    let sc = DeviceStore::open(&path).unwrap();
    sc.initialize_trust(&c).unwrap();
    pin(&sc, &a);
    grant(&sc, &a);
    pair((&p, &sp), (&c, &sc));
    grant(&sp, &a);
    let mut old = bundle(&[&sp, &sc]);
    old.contacts.push(contact(&a, Some(true)));
    sc.revoke_grant(&a.id()).unwrap();
    sc.confirm_pin(&a.id(), &"b".repeat(32), None).unwrap();
    assert!(
        sc.pairing_grant(&a.id(), &"a".repeat(32))
            .unwrap()
            .is_none()
    );
    grant(&sc, &a);
    assert!(!sc.is_member(&a.id()).unwrap());
    old.statements.push(
        TrustStatement::issue(
            &p.key,
            &a.id(),
            PairingPermission::TelemetryProfileRead,
            1,
            false,
        )
        .unwrap(),
    );
    drop(sc);
    let sc = DeviceStore::open(&path).unwrap();
    sc.initialize_trust(&c).unwrap();
    sc.merge_trust_bundle(&p.id(), &old).unwrap();
    assert!(!sc.is_member(&a.id()).unwrap());
    assert!(!sc.contact(&a.id()).unwrap().hosts_sessions);
    grant_attempt(&sc, &a, 'e');
    assert!(sc.is_member(&a.id()).unwrap());
}

#[test]
fn exclusions_keep_history_without_reporting_control_granted() {
    for forget in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.json");
        let local = DeviceIdentity::generate("Local".into()).unwrap();
        let (peer, _) = device("Peer");
        let store = DeviceStore::open(&path).unwrap();
        store.initialize_trust(&local).unwrap();
        pin(&store, &peer);
        grant(&store, &peer);
        assert!(
            store
                .pairing_grant(&peer.id(), &"a".repeat(32))
                .unwrap()
                .is_some()
        );
        if forget {
            store.forget_contact(&peer.id())
        } else {
            store.revoke_grant(&peer.id())
        }
        .unwrap();
        assert_eq!(
            store.snapshot().unwrap().incoming_grants[0].attempt_id,
            "a".repeat(32)
        );
        assert!(
            store
                .pairing_grant(&peer.id(), &"a".repeat(32))
                .unwrap()
                .is_none()
        );
        grant(&store, &peer);
        assert!(!store.is_member(&peer.id()).unwrap());
        let proof = store.export_trust_bundle(None).unwrap();
        assert!(proof.statements.iter().any(|s| s.subject == peer.id()
            && s.permission == PairingPermission::Control
            && s.revoked));
        assert!(
            proof
                .memberships
                .iter()
                .any(|s| s.subject == peer.id() && s.revoked)
        );
        drop(store);
        let reopened = DeviceStore::open(&path).unwrap();
        reopened.initialize_trust(&local).unwrap();
        assert_eq!(
            reopened.snapshot().unwrap().incoming_grants[0].attempt_id,
            "a".repeat(32)
        );
        assert!(
            reopened
                .pairing_grant(&peer.id(), &"a".repeat(32))
                .unwrap()
                .is_none()
        );
        grant(&reopened, &peer);
        assert!(!reopened.is_member(&peer.id()).unwrap());
        grant_attempt(&reopened, &peer, 'e');
        assert!(reopened.is_member(&peer.id()).unwrap());
        assert!(
            reopened
                .pairing_grant(&peer.id(), &"a".repeat(32))
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn revoke_invalidates_inflight_pairing_confirmation_until_a_new_explicit_attempt() {
    let (_, sa) = device("A");
    let (p, _) = device("P");
    sa.save_pin(DeviceContact {
        peer_id: p.id(),
        name: "P".into(),
        locator: DeviceLocator::default(),
        confirmation: ContactConfirmation::Pending {
            attempt_id: "d".repeat(32),
        },
        paused: false,
        locator_source: LocatorSource::PairingOffer,
        hosts_sessions: false,
    })
    .unwrap();
    sa.revoke_grant(&p.id()).unwrap();
    assert!(sa.confirm_pin(&p.id(), &"d".repeat(32), None).is_err());
    assert!(!sa.is_member(&p.id()).unwrap());
    pin_attempt(&sa, &p, 'e');
    assert!(sa.is_member(&p.id()).unwrap());
}

#[test]
fn remote_member_tombstone_is_a_durable_high_water_mark() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("state.json");
    let a = DeviceIdentity::generate("A".into()).unwrap();
    let sa = DeviceStore::open(&path).unwrap();
    sa.initialize_trust(&a).unwrap();
    let (p, sp) = device("P");
    let (c, sc) = device("C");
    pair((&a, &sa), (&p, &sp));
    pair((&p, &sp), (&c, &sc));
    let old = bundle(&[&sp]);
    sa.merge_trust_bundle(&p.id(), &old).unwrap();
    assert!(sa.is_member(&c.id()).unwrap());
    sp.revoke_grant(&c.id()).unwrap();
    sa.merge_trust_bundle(&p.id(), &sp.export_trust_bundle(None).unwrap())
        .unwrap();
    assert!(!sa.is_member(&c.id()).unwrap());
    drop(sa);
    let sa = DeviceStore::open(&path).unwrap();
    sa.initialize_trust(&a).unwrap();
    assert!(!sa.is_member(&c.id()).unwrap());
    sa.merge_trust_bundle(&p.id(), &old).unwrap();
    assert!(!sa.is_member(&c.id()).unwrap());
    pin_attempt(&sp, &c, 'e');
    sa.merge_trust_bundle(&p.id(), &sp.export_trust_bundle(None).unwrap())
        .unwrap();
    assert!(sa.is_member(&c.id()).unwrap());
}

#[test]
fn tombstone_learned_while_issuer_is_disconnected_prevents_later_old_grant_replay() {
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    let (c, sc) = device("C");
    let (d, _) = device("D");
    pair((&a, &sa), (&p, &sp));
    pair((&p, &sp), (&c, &sc));
    grant(&sc, &d);
    let old = sc.export_trust_bundle(None).unwrap();
    sc.revoke_grant(&d.id()).unwrap();
    sp.revoke_grant(&c.id()).unwrap();
    sa.merge_trust_bundle(&p.id(), &bundle(&[&sp, &sc]))
        .unwrap();
    assert!(!sa.is_member(&c.id()).unwrap());
    pin_attempt(&sp, &c, 'e');
    sa.merge_trust_bundle(&p.id(), &bundle(&[&sp])).unwrap();
    assert!(sa.is_member(&c.id()).unwrap());
    sa.merge_trust_bundle(&c.id(), &old).unwrap();
    assert!(!sa.is_member(&d.id()).unwrap());
}

#[test]
fn forget_exclusion_blocks_reintroduction_but_new_explicit_control_pairing_recovers() {
    let (a, sa) = device("A");
    let (p, sp) = device("P");
    let (c, sc) = device("C");
    pair((&a, &sa), (&p, &sp));
    pair((&p, &sp), (&c, &sc));
    let mut proof = bundle(&[&sp]);
    proof.contacts.push(contact(&c, Some(true)));
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    sa.forget_contact(&c.id()).unwrap();
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    assert!(!sa.is_pinned(&c.id()).unwrap());
    assert!(!sa.is_member(&c.id()).unwrap());
    proof.statements.push(
        TrustStatement::issue(
            &p.key,
            &c.id(),
            PairingPermission::TelemetryProfileRead,
            1,
            false,
        )
        .unwrap(),
    );
    sa.merge_trust_bundle(&p.id(), &proof).unwrap();
    assert!(!sa.is_member(&c.id()).unwrap());
    pin_attempt(&sa, &c, 'f');
    assert!(sa.is_member(&c.id()).unwrap());
}
