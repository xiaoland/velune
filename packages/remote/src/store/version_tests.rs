use super::*;
use sha2::{Digest, Sha256};

fn state_path() -> (tempfile::TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("remote-state.json");
    (directory, path)
}

fn empty_v3_state() -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "version":3,
        "contacts":{},
        "grants":{},
        "pending":[],
        "reset_notice":null,
        "legacy_reset_recorded":false
    }))
    .unwrap()
}

#[test]
fn malformed_or_unknown_state_is_rejected_without_rewrite() {
    let valid = serde_json::json!({
        "version": 4, "contacts": {}, "grants": {}, "profile_grants": {},
        "pending_pairings": {}, "pending": [], "reset_notice": null,
        "legacy_reset_recorded": false
    });
    let (_directory, path) = state_path();
    atomic_write(&path, &serde_json::to_vec(&valid).unwrap()).unwrap();
    drop(DeviceStore::open(&path).expect("untouched v4 fixture must migrate"));
    let mut unknown = valid;
    unknown["future"] = serde_json::json!("preserve");
    for bytes in [
        br#"{"version":4,"contacts":[]"#.to_vec(),
        serde_json::to_vec(&unknown).unwrap(),
    ] {
        let (directory, path) = state_path();
        atomic_write(&path, &bytes).unwrap();
        assert!(matches!(
            DeviceStore::open(&path),
            Err(RemoteError::StateStorage)
        ));
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

#[test]
fn v3_with_v4_fields_is_rejected_without_overwrite_or_backup() {
    let peer = crate::identity::DeviceIdentity::generate("Synthetic peer".into())
        .unwrap()
        .id();
    let mut valid = serde_json::from_slice::<serde_json::Value>(&empty_v3_state()).unwrap();
    valid["contacts"] = serde_json::json!({
        peer.clone(): {
            "peer_id": peer,
            "name": "Synthetic peer",
            "locator": {"relay_urls": [], "direct_addresses": [], "lookup_urls": []},
            "confirmation": {"state": "confirmed", "attempt_id": "a".repeat(32)},
            "paused": false,
            "locator_source": "pairingOffer"
        }
    });
    let (_directory, path) = state_path();
    atomic_write(&path, &serde_json::to_vec(&valid).unwrap()).unwrap();
    assert_eq!(
        DeviceStore::open(&path)
            .unwrap()
            .snapshot()
            .unwrap()
            .contacts
            .len(),
        1
    );

    let mut profile_grant = valid.clone();
    profile_grant["profile_grants"] = serde_json::json!({});
    let mut derived_field = valid.clone();
    derived_field["contacts"][&peer]["control_authorized"] = serde_json::json!(false);
    let mut pairing_permission = valid;
    pairing_permission["contacts"][&peer]["pairing_permission"] =
        serde_json::json!("telemetryProfileRead");
    for value in [profile_grant, derived_field, pairing_permission] {
        let (directory, path) = state_path();
        let source = serde_json::to_vec(&value).unwrap();
        atomic_write(&path, &source).unwrap();

        assert!(matches!(
            DeviceStore::open(&path),
            Err(RemoteError::StateStorage)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), source);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

#[test]
fn interrupted_backup_files_do_not_block_v3_migration_retry() {
    let (_directory, path) = state_path();
    let source = empty_v3_state();
    atomic_write(&path, &source).unwrap();

    let previous_backup = path.with_file_name("remote-state.before-beta-v3.json");
    atomic_write(&previous_backup, b"partial backup").unwrap();
    let abandoned_temporary = path.with_file_name(".remote-state-backup-interrupted.tmp");
    std::fs::write(&abandoned_temporary, b"partial temporary backup").unwrap();

    drop(DeviceStore::open(&path).unwrap());

    assert_eq!(std::fs::read(&previous_backup).unwrap(), b"partial backup");
    assert_eq!(
        std::fs::read(&abandoned_temporary).unwrap(),
        b"partial temporary backup"
    );
    let digest = Sha256::digest(&source);
    let mut suffix = String::new();
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut suffix, "{byte:02x}").unwrap();
    }
    let complete_backup = path.with_file_name(format!("remote-state.before-beta-v3-{suffix}.json"));
    assert_eq!(std::fs::read(complete_backup).unwrap(), source);
    let migrated: StoredState = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(migrated.version, disk::VERSION);
}

#[test]
fn known_v3_state_is_backed_up_and_migrated() {
    let (_directory, path) = state_path();
    let peer = crate::identity::DeviceIdentity::generate("Synthetic Peer".into())
        .unwrap()
        .id();
    let incarnation = "1".repeat(32);
    let source = serde_json::to_vec(&serde_json::json!({
            "version":3,
            "contacts":{
                peer.clone(): {
                    "peer_id":peer,
                    "name":"Synthetic Peer",
                    "locator":{"relay_urls":[],"direct_addresses":[],"lookup_urls":[]},
                    "confirmation":{"state":"confirmed","attempt_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
                    "paused":false,
                    "locator_source":"pairingOffer"
                }
            },
            "grants":{
                peer.clone():{"peer_id":peer.clone(),"name":"Synthetic Peer","attempt_id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
            },
            "pending":[{
                "peer_id":peer.clone(),
                "request_id":{"incarnation":incarnation,"client":"cccccccccccccccccccccccccccccccc","sequence":1},
                "view":"synthetic-view","execution":{"expected_revision":null},"kind":"readComposerOwner",
                "runtime_id":null,"conversation_id":null,"status":"recorded"
            }],
            "reset_notice":{"id":"dddddddddddddddddddddddddddddddd"},
            "legacy_reset_recorded":true
        }))
        .unwrap();
    atomic_write(&path, &source).unwrap();
    let store = DeviceStore::open(&path).unwrap();
    let snapshot = store.snapshot().unwrap();
    assert_eq!(snapshot.contacts.len(), 1);
    // Session hosting is derived from membership, which needs the local trust identity.
    assert!(!snapshot.contacts[0].hosts_sessions);
    assert_eq!(snapshot.incoming_grants.len(), 1);
    assert_eq!(snapshot.pending.len(), 1);
    assert_eq!(
        snapshot.reset_notice.as_ref().unwrap().id,
        "dddddddddddddddddddddddddddddddd"
    );
    let local = crate::identity::DeviceIdentity::generate("Local".into()).unwrap();
    store.initialize_trust(&local).unwrap();
    assert!(store.contact(&peer).unwrap().hosts_sessions);
    drop(store);
    assert_eq!(
        std::fs::read(path.with_file_name("remote-state.before-beta-v3.json")).unwrap(),
        source
    );
    let migrated_bytes = std::fs::read(&path).unwrap();
    let migrated: StoredState = serde_json::from_slice(&migrated_bytes).unwrap();
    assert_eq!(migrated.version, disk::VERSION);
    assert_eq!(migrated.contacts.len(), 1);
    assert_eq!(migrated.grants.len(), 1);
    assert_eq!(migrated.pending.len(), 1);
    assert!(migrated.pending_pairings.is_empty());
    let json: serde_json::Value = serde_json::from_slice(&migrated_bytes).unwrap();
    assert!(json.get("profile_grants").is_none());
    assert!(json["contacts"][peer].get("pairing_permission").is_none());
    drop(DeviceStore::open(&path).unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), migrated_bytes);
}

#[test]
fn current_state_is_read_without_rewrite_and_missing_state_initializes() {
    let (_directory, path) = state_path();
    let bytes = serde_json::to_vec(&StoredState::default()).unwrap();
    atomic_write(&path, &bytes).unwrap();
    let store = DeviceStore::open(&path).unwrap();
    assert!(store.snapshot().unwrap().contacts.is_empty());
    drop(store);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    let (_directory, path) = state_path();
    let store = DeviceStore::open(&path).unwrap();
    assert!(store.snapshot().unwrap().contacts.is_empty());
    let initialized: StoredState = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(initialized.version, disk::VERSION);
}

#[test]
fn control_ingress_defaults_on_and_persists_explicit_changes() {
    let (_directory, path) = state_path();
    let store = DeviceStore::open(&path).unwrap();
    assert!(store.control_ingress().unwrap());
    store.set_control_ingress(false).unwrap();
    drop(store);
    let store = DeviceStore::open(&path).unwrap();
    assert!(!store.control_ingress().unwrap());
    store.set_control_ingress(true).unwrap();
    drop(store);
    assert!(DeviceStore::open(&path).unwrap().control_ingress().unwrap());
}
