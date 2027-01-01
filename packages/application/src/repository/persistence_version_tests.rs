use super::*;

struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let nonce = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "velune-repository-version-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
#[test]
fn repository_drop_unlocks_even_while_an_inherited_description_survives() {
    let home = Home::new();
    let startup = Repository::lock_home(&home.0).unwrap();
    let startup_description = startup.file.try_clone().unwrap();
    drop(startup);
    let (repository, _) = Repository::open(&home.0).unwrap();
    drop(startup_description);
    let inherited = repository.home_lock.file.try_clone().unwrap();
    assert!(
        Repository::open(&home.0).is_err(),
        "a live owner retains its lock"
    );
    drop(repository);
    let (reopened, _) = Repository::open(&home.0).unwrap();
    drop(inherited);
    assert!(
        Repository::open(&home.0).is_err(),
        "the new owner still holds the lock"
    );
    reopened.unlock().unwrap();
    reopened.unlock().unwrap();
}

#[test]
fn generic_config_rejects_unsupported_unknown_and_corrupt_without_rewrite() {
    let valid = serde_json::to_value(PersistedConfig::default()).unwrap();
    let mut cases = Vec::new();
    for version in [9, CURRENT_SCHEMA_VERSION + 1] {
        let mut value = valid.clone();
        value["schemaVersion"] = version.into();
        cases.push((
            serde_json::to_vec(&value).unwrap(),
            format!("schema {version} 不受支持"),
        ));
    }
    let mut nested = valid.clone();
    nested["conversationBrowserPreferences"]["future"] = "retain".into();
    cases.push((
        serde_json::to_vec_pretty(&nested).unwrap(),
        "普通配置含当前 schema 未知字段；原文件保留".into(),
    ));
    let mut unknown = valid;
    unknown["unknown"] = "preserve".into();
    cases.push((
        serde_json::to_vec(&unknown).unwrap(),
        "unknown field `unknown`".into(),
    ));
    cases.push((br#"{"schemaVersion":11"#.to_vec(), "EOF".into()));
    for (bytes, diagnostic) in cases {
        let home = Home::new();
        let path = home.0.join("generic-config.json");
        fs::write(&path, &bytes).unwrap();
        let error = match Repository::open(&home.0) {
            Ok(_) => panic!("invalid config was accepted: {diagnostic}"),
            Err(error) => error,
        };
        assert!(
            error.to_string().contains(&diagnostic),
            "{diagnostic}: {error}"
        );
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn current_and_missing_config_open_normally() {
    let home = Home::new();
    fs::write(
        home.0.join("generic-config.json"),
        serde_json::to_vec(&PersistedConfig::default()).unwrap(),
    )
    .unwrap();
    assert!(Repository::open(&home.0).is_ok());

    let fresh = Home::new();
    let (repository, config) = Repository::open(&fresh.0).unwrap();
    assert_eq!(config.schema_version, CURRENT_SCHEMA_VERSION);
    assert!(
        repository
            .load_turn_requests()
            .unwrap()
            .records()
            .is_empty()
    );
    assert!(repository.load_conversation_organization().is_ok());
    assert!(
        repository
            .load_composer_choices()
            .unwrap()
            .conversations
            .is_empty()
    );
}

#[test]
fn turn_requests_migration_preserves_schema_one_receipts_and_exact_backup() {
    let home = Home::new();
    let path = home.0.join("turn-requests.json");
    let original = br#"{"schemaVersion":1,"conversations":[{"conversationID":"codex:thread","turns":[{"ordinal":42,"digest":"old-digest","settings":{"runtimeId":"codex","effort":"high"}}]}]}"#;
    fs::write(&path, original).unwrap();
    let (repository, _) = Repository::open(&home.0).unwrap();
    let committed = repository.load_turn_requests().unwrap();
    let requests = committed.records();
    let key = crate::local::TurnKey::Legacy {
        ordinal: 42,
        digest: "old-digest".into(),
    };
    assert_eq!(
        requests["codex:thread"][&key].effort.as_deref(),
        Some("high")
    );
    let migrated = fs::read(&path).unwrap();
    let backup = fs::read_dir(&home.0)
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("before-beta-migration-")
        })
        .expect("private migration backup");
    assert_eq!(
        fs::read(backup.path().join("turn-requests.json")).unwrap(),
        original
    );
    drop(repository);
    let (repository, _) = Repository::open(&home.0).unwrap();
    assert_eq!(repository.load_turn_requests().unwrap().records(), requests);
    assert_eq!(fs::read(&path).unwrap(), migrated);
}

#[test]
fn versioned_records_reject_unknown_versions_without_rewrite() {
    let home = Home::new();
    let (repository, _) = Repository::open(&home.0).unwrap();
    for (name, bytes) in [
            (
                "turn-requests.json",
                br#"{"schemaVersion":0,"synthetic":"preserve"}"#.as_slice(),
            ),
            (
                "turn-requests.json",
                br#"{"schemaVersion":3,"synthetic":"preserve"}"#,
            ),
            (
                "conversation-organization.json",
                br#"{"schemaVersion":1,"synthetic":"preserve"}"#,
            ),
            (
                "conversation-organization.json",
                br#"{"schemaVersion":5,"synthetic":"preserve"}"#,
            ),
            (
                "conversation-organization.json",
                br#"{"schemaVersion":3,"organization":{"conversations":[],"projects":[],"readBaselineUnixMs":0},"future":"preserve"}"#,
            ),
        ] {
            let path = home.0.join(name);
            fs::write(&path, bytes).unwrap();
            let result = if name == "turn-requests.json" {
                repository.load_turn_requests().map(|_| ())
            } else {
                repository.load_conversation_organization().map(|_| ())
            };
            assert!(
                result.is_err(),
                "{name} should reject its unsupported schema"
            );
            assert_eq!(fs::read(path).unwrap(), bytes);
        }

    for (name, bytes) in [
            (
                "turn-requests.json",
                br#"{"schemaVersion":2,"conversations":[{"conversationID":"synthetic","turns":[],"future":"preserve"}]}"#.as_slice(),
            ),
            (
                "turn-requests.json",
                br#"{"schemaVersion":2,"conversations":[],"future":"preserve"}"#,
            ),
            (
                "composer-choices.json",
                br#"{"schemaVersion":2,"choices":{"conversations":[],"runtimes":[],"future":"preserve"}}"#,
            ),
            (
                "composer-choices.json",
                br#"{"schemaVersion":2,"choices":{"conversations":[],"runtimes":[]},"future":"preserve"}"#,
            ),
        ] {
            let path = home.0.join(name);
            fs::write(&path, bytes).unwrap();
            let result = if name == "turn-requests.json" {
                repository.load_turn_requests().map(|_| ())
            } else {
                repository.load_composer_choices().map(|_| ())
            };
            assert!(result.is_err(), "{name} must reject unknown persisted fields");
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
}

#[test]
fn preference_commit_ignores_an_abandoned_staging_path() {
    let home = Home::new();
    let path = home.0.join("preferences.json");
    commit(&path, br#"{"previous":true}"#).unwrap();
    let abandoned = path.with_extension("json.tmp");
    fs::create_dir(&abandoned).unwrap();

    let blocked = home.0.join("blocked.json");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("retained"), b"old content").unwrap();
    assert!(commit(&blocked, b"unpublishable").is_err());
    assert_eq!(fs::read(blocked.join("retained")).unwrap(), b"old content");
    assert_eq!(fs::read(&path).unwrap(), br#"{"previous":true}"#);

    commit(&path, br#"{"previous":false}"#).unwrap();
    assert_eq!(fs::read(&path).unwrap(), br#"{"previous":false}"#);
    assert!(abandoned.is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn failed_preference_commit_cleans_up_its_temporary_file() {
    let home = Home::new();
    let path = home.0.join("drafts.json");
    fs::create_dir(&path).unwrap();
    assert!(commit(&path, b"new bytes").is_err());
    let names: Vec<_> = fs::read_dir(&home.0)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["drafts.json"]);
}
