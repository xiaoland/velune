use super::*;
#[tokio::test]
async fn durable_acknowledgement_orders_records_and_reports_failure() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("journal");
    let writer = LocalJournal::open(&dir).unwrap();
    writer.try_append(&serde_json::json!(1)).unwrap();
    writer.persist_durable(&serde_json::json!(2)).await.unwrap();
    let file = ordered_logs(&dir).unwrap().pop().unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"1\n2\n");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for (path, mode) in [(&file, 0o600), (&dir, 0o700)] {
            assert_eq!(std::fs::metadata(path).unwrap().mode() & 0o777, mode);
        }
    }
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert!(writer.persist_durable(&serde_json::json!(3)).await.is_err());
    assert!(writer.shutdown().is_err());
    assert_eq!(writer.health().failed_writes, 1);
    assert!(writer.try_append(&serde_json::json!(4)).is_err());
}
#[tokio::test]
async fn appended_but_unsynced_is_unconfirmed() {
    let root = tempfile::tempdir().unwrap();
    let mut files = LogFiles::new(root.path().into()).unwrap();
    files.simulate_sync_failure();
    let writer = LocalJournal(LocalWriter::spawn(files).unwrap());
    let row = serde_json::json!({"outcome":"received"});
    let result = writer.persist_durable(&row).await;
    assert!(matches!(result, Err(JournalError::Unconfirmed(_))));
    let path = ordered_logs(root.path()).unwrap().pop().unwrap();
    assert_eq!(
        std::fs::read(path).unwrap(),
        LocalJournal::line(&row).unwrap()
    );
    assert!(writer.shutdown().is_err());
}

#[tokio::test]
async fn runtime_failure_recovers_only_for_new_records() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("logs");
    let writer = LocalJournal::open(&dir).unwrap();
    let obstruction = dir.join("velune.bad.jsonl");
    std::fs::create_dir(&obstruction).unwrap();
    let failed = writer.persist_durable(&serde_json::json!("lost")).await;
    assert!(matches!(failed, Err(JournalError::NotWritten(_))));
    std::fs::remove_dir(obstruction).unwrap();
    assert!(matches!(
        writer.persist_durable(&serde_json::json!("cooldown")).await,
        Err(JournalError::NotWritten(_))
    ));
    tokio::time::sleep(Duration::from_millis(2050)).await;
    writer.try_append(&serde_json::json!(1)).unwrap();
    writer.persist_durable(&serde_json::json!(2)).await.unwrap();
    writer.shutdown().unwrap();
    let path = ordered_logs(&dir).unwrap().pop().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"1\n2\n");
}

#[tokio::test]
async fn durable_timeout_does_not_replay_or_block_runtime() {
    let root = tempfile::tempdir().unwrap();
    let lock = lock_directory(root.path()).unwrap();
    let journal = LocalJournal::open(root.path()).unwrap();
    let error = journal
        .persist_durable(&serde_json::json!("once"))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    drop(lock);
    journal.shutdown().unwrap();
    let file = ordered_logs(root.path()).unwrap().pop().unwrap();
    assert_eq!(std::fs::read_to_string(file).unwrap(), "\"once\"\n");
}
#[cfg(unix)]
#[test]
fn journal_rejects_hard_linked_shards() {
    let root = tempfile::tempdir().unwrap();
    reject_hard_linked_shards(root.path());
}

#[cfg(unix)]
fn reject_hard_linked_shards(root: &Path) {
    let dir = root.join("hard-link-journal");
    std::fs::create_dir(&dir).unwrap();
    let outside = root.join("hard-link-source");
    std::fs::write(&outside, "keep").unwrap();
    let hard = dir.join("velune.hard.jsonl");
    std::fs::hard_link(&outside, &hard).unwrap();
    assert_eq!(
        read_log(&hard).unwrap_err().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        LocalJournal::open(&dir).err().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep");
}

#[cfg(unix)]
#[test]
fn journal_rejects_links() {
    let root = tempfile::tempdir().unwrap();
    reject_symlinks(root.path());
}

#[cfg(unix)]
fn reject_symlinks(root: &Path) {
    use std::os::unix::fs::symlink;

    let dir = root.join("journal");
    symlink(root, &dir).unwrap();
    for path in [dir.clone(), dir.join(""), dir.join("nested")] {
        assert_eq!(
            LocalJournal::open(&path).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied,
            "{}",
            path.display()
        );
    }
    assert!(!root.join("nested").exists());
    std::fs::remove_file(&dir).unwrap();
    std::fs::create_dir(&dir).unwrap();
    let source = root.join("symlink-source");
    std::fs::write(&source, "keep").unwrap();
    for name in [".velune-log.lock", "velune.bad.jsonl"] {
        let path = dir.join(name);
        symlink(&source, &path).unwrap();
        assert_eq!(
            read_log(&path).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            LocalJournal::open(&dir).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        std::fs::remove_file(path).unwrap();
    }
    assert_eq!(std::fs::read(source).unwrap(), b"keep");
}

#[cfg(target_os = "macos")]
fn macos_user_temp() -> tempfile::TempDir {
    use std::os::unix::ffi::OsStrExt;

    let output = velune_process::command("/usr/bin/getconf")
        .arg("DARWIN_USER_TEMP_DIR")
        .output()
        .unwrap();
    assert!(output.status.success());
    let path = Path::new(std::ffi::OsStr::from_bytes(
        output.stdout.strip_suffix(b"\n").unwrap(),
    ));
    let path = Path::new("/var").join(
        path.strip_prefix("/private/var")
            .or_else(|_| path.strip_prefix("/var"))
            .unwrap(),
    );
    assert!(path.starts_with("/var/folders"));
    tempfile::tempdir_in(path).unwrap()
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn journal_persists_and_reads_through_macos_system_aliases() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let var = macos_user_temp();
    std::fs::create_dir_all(tmp.path().join("a/b")).unwrap();
    for dir in [
        tmp.path().to_path_buf(),
        tmp.path().join("logs"),
        tmp.path().join("a/b/logs"),
        var.path().join("logs"),
    ] {
        let journal = LocalJournal::open(&dir).unwrap();
        journal.try_append(&serde_json::json!(1)).unwrap();
        journal
            .persist_durable(&serde_json::json!(2))
            .await
            .unwrap();
        journal.shutdown().unwrap();
        let [shard]: [PathBuf; 1] = ordered_logs(&dir).unwrap().try_into().unwrap();
        let alias_path = dir.join(shard.file_name().unwrap());
        let mut content = String::new();
        read_log(&alias_path)
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert_eq!(content, "1\n2\n");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn journal_rejects_user_links_beneath_macos_system_aliases() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let var = macos_user_temp();
    for root in [tmp.path(), var.path()] {
        reject_symlinks(root);
        reject_hard_linked_shards(root);
    }
}
