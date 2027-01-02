use super::*;

fn log_paths(directory: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        })
        .collect()
}

fn pending_writer() -> (LocalWriter, mpsc::Receiver<Job>) {
    let (sender, receiver) = mpsc::sync_channel(QUEUE_RECORDS);
    (
        LocalWriter(Arc::new(Inner {
            health: Arc::new(Health::default()),
            admission: Mutex::new(Some(sender)),
        })),
        receiver,
    )
}

#[test]
fn complete_records_and_persistence_barrier_share_one_bounded_owner() {
    let home = tempfile::tempdir().unwrap();
    let writer = LocalWriter::new(home.path().into()).unwrap();
    let mut record = writer.record();
    record.write_all(b"{\"a\":").unwrap();
    record.write_all(b"1}\n").unwrap();
    drop(record);
    writer.persist(b"{\"journal\":true}\n".to_vec()).unwrap();
    let path = log_paths(home.path()).pop().unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "{\"a\":1}\n{\"journal\":true}\n"
    );
    assert!(writer.persist(vec![0; RECORD_BYTES + 1]).is_err());
    assert_eq!(writer.health().dropped_records, 1);
    writer.record().write_all(b"{\"closing\":true}\n").unwrap();
    writer.shutdown().unwrap();
    writer.shutdown().unwrap();
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "{\"a\":1}\n{\"journal\":true}\n{\"closing\":true}\n"
    );
    assert_eq!(writer.health().queued_records, 0);
    assert_eq!(writer.health().queued_bytes, 0);
    assert!(writer.persist(Vec::new()).is_err());
    assert_eq!(writer.health().dropped_records, 1);
    assert!(writer.persist(b"late\n".to_vec()).is_err());
    assert_eq!(writer.health().dropped_records, 2);
}

#[test]
fn producer_allocations_share_the_queue_budget_and_rejections_count_once() {
    let (writer, receiver) = pending_writer();
    let payload = vec![b'x'; RECORD_BYTES];
    let mut records = Vec::new();
    for _ in 0..QUEUE_BYTES / RECORD_BYTES {
        let mut record = writer.record();
        record.write_all(&payload[..1]).unwrap();
        record.write_all(&payload[1..]).unwrap();
        records.push(record);
    }
    assert_eq!(writer.health().queued_bytes, QUEUE_BYTES as u64);
    let mut rejected = writer.record();
    rejected.write_all(b"full").unwrap();
    rejected.write_all(b"still full").unwrap();
    assert!(rejected.bytes.is_empty());
    assert_eq!(writer.health().dropped_records, 1);
    writer.close();
    drop(records);
    assert_eq!(writer.health().queued_bytes, 0);
    assert_eq!(writer.health().queued_records, 0);
    assert_eq!(
        writer.health().dropped_records,
        1 + (QUEUE_BYTES / RECORD_BYTES) as u64
    );
    drop(receiver);

    let (writer, receiver) = pending_writer();
    let mut records = Vec::new();
    for _ in 0..QUEUE_RECORDS {
        let mut record = writer.record();
        record.write_all(b"x").unwrap();
        records.push(record);
    }
    writer.record().write_all(b"full").unwrap();
    assert_eq!(writer.health().queued_records, QUEUE_RECORDS as u64);
    assert_eq!(writer.health().dropped_records, 1);
    drop(records);
    drop(receiver);
    assert_eq!(writer.health().queued_bytes, 0);
    assert_eq!(writer.health().queued_records, 0);
    assert_eq!(writer.health().dropped_records, 1 + QUEUE_RECORDS as u64);

    let (writer, _receiver) = pending_writer();
    let mut oversized = writer.record();
    oversized.write_all(b"prefix").unwrap();
    oversized.write_all(&payload).unwrap();
    oversized.write_all(b"suffix").unwrap();
    assert_eq!(oversized.bytes.capacity(), 0);
    assert_eq!(writer.health().queued_bytes, 0);
    assert_eq!(writer.health().dropped_records, 1);
    let mut excessive_capacity = Vec::with_capacity(RECORD_BYTES + 1);
    excessive_capacity.push(b'x');
    assert_eq!(
        writer.persist(excessive_capacity).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    assert_eq!(writer.health().dropped_records, 2);
    assert!(
        std::panic::catch_unwind(|| {
            let mut record = writer.record();
            record.write_all(b"partial").unwrap();
            panic!("synthetic formatter unwind");
        })
        .is_err()
    );
    assert_eq!(writer.health().dropped_records, 3);
    assert_eq!(writer.health().queued_records, 0);
}

#[test]
fn failed_and_panicking_owners_release_resources_before_completion() {
    fn unwind_owner(receiver: mpsc::Receiver<Job>, files: LogFiles) {
        let _receiver = receiver;
        let _lock = lock_directory(files.directory()).unwrap();
        panic!("synthetic owner unwind while holding the directory lock");
    }
    for panic in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join("logs");
        std::fs::create_dir(&directory).unwrap();
        let files = LogFiles::new(directory.clone()).unwrap();
        if !panic {
            std::fs::remove_file(directory.join(".velune-log.lock")).unwrap();
            std::fs::remove_dir(&directory).unwrap();
        }
        let (writer, receiver) = pending_writer();
        let (receipt, confirmation) = mpsc::sync_channel(1);
        writer
            .enqueue(b"first\n".to_vec(), Some(Receipt::Flush(receipt)))
            .unwrap();
        writer.enqueue(b"second\n".to_vec(), None).unwrap();
        let health = writer.0.health.clone();
        let owner = std::thread::spawn(move || {
            if panic {
                let _completion = WorkerCompletion {
                    health,
                    success: false,
                };
                unwind_owner(receiver, files);
            } else {
                own_disk(receiver, files, health);
            }
        });
        assert!(writer.shutdown().is_err());
        assert_eq!(writer.health().queued_records, 0);
        assert_eq!(writer.health().queued_bytes, 0);
        assert_eq!(writer.health().dropped_records, 2);
        assert_eq!(writer.health().failed_writes, 1);
        assert!(writer.health().closed);
        assert_eq!(*writer.0.health.completion.lock().unwrap(), Some(false));
        if panic {
            let lock = OpenOptions::new()
                .read(true)
                .write(true)
                .open(directory.join(".velune-log.lock"))
                .unwrap();
            lock.try_lock().unwrap();
        }
        assert!(confirmation.recv().map_or(true, |result| result.is_err()));
        assert_eq!(owner.join().is_err(), panic);
    }
}

#[test]
fn timed_out_persistence_is_written_once_without_replay() {
    let home = tempfile::tempdir().unwrap();
    let files = LogFiles::new(home.path().into()).unwrap();
    let (writer, receiver) = pending_writer();
    assert_eq!(
        writer.persist(b"once\n".to_vec()).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert_eq!(writer.health().queued_records, 1);
    writer.close();
    own_disk(receiver, files, writer.0.health.clone());
    writer.shutdown().unwrap();
    assert_eq!(writer.health().dropped_records, 0);
    assert_eq!(
        std::fs::read(log_paths(home.path()).pop().unwrap()).unwrap(),
        b"once\n"
    );
}

#[test]
fn rotation_and_retention_share_one_sequence_across_threads() {
    use std::sync::Barrier;
    let home = tempfile::tempdir().unwrap();
    let anchor = LocalWriter::spawn(LogFiles::new(home.path().into()).unwrap()).unwrap();
    anchor.persist(b"anchor\n".to_vec()).unwrap();
    let original = log_paths(home.path()).pop().unwrap();
    let writers: Vec<_> = (0..RETAIN_FILES + 1)
        .map(|_| LogFiles::new(home.path().into()).unwrap())
        .collect();
    assert_eq!(log_paths(home.path()).len(), 1);
    let start = Arc::new(Barrier::new(writers.len()));
    let owners: Vec<_> = writers
        .into_iter()
        .map(|mut files| {
            let start = start.clone();
            std::thread::spawn(move || {
                let mut payload = vec![b't'; RECORD_BYTES];
                *payload.last_mut().unwrap() = b'\n';
                start.wait();
                for _ in 0..(FILE_BYTES as usize / RECORD_BYTES + 1) {
                    files.append(&payload, None).unwrap();
                }
                files.flush().unwrap();
            })
        })
        .collect();
    for owner in owners {
        owner.join().unwrap();
    }
    anchor.persist(b"still live\n".to_vec()).unwrap();
    anchor.shutdown().unwrap();
    let paths = log_paths(home.path());
    assert!(!original.exists());
    assert!(paths.len() <= RETAIN_FILES);
    assert!(
        paths
            .iter()
            .map(|path| std::fs::metadata(path).unwrap().len())
            .sum::<u64>()
            <= RETAIN_BYTES
    );
    assert!(
        paths
            .iter()
            .all(|path| std::fs::metadata(path).unwrap().len() <= FILE_BYTES)
    );
    let mut ordered = paths;
    ordered.sort();
    assert!(
        std::fs::read(ordered.last().unwrap())
            .unwrap()
            .ends_with(b"still live\n")
    );
    assert!(std::fs::read_dir(home.path()).unwrap().count() <= RETAIN_FILES + 1);
}

#[test]
fn shard_sequence_survives_clock_rollback_and_partial_tails_are_fenced() {
    let home = tempfile::tempdir().unwrap();
    let future = home
        .path()
        .join("velune.~00000000000000000009.9999-12-31.jsonl");
    std::fs::write(&future, b"old\n").unwrap();
    let writer = LocalWriter::new(home.path().into()).unwrap();
    writer.persist(b"first\n".to_vec()).unwrap();
    let mut paths = log_paths(home.path());
    paths.sort();
    let latest = paths.last().unwrap();
    assert!(latest > &future);
    assert!(
        latest
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("velune.~00000000000000000010.")
    );
    {
        let _lock = lock_directory(home.path()).unwrap();
        OpenOptions::new()
            .append(true)
            .open(latest)
            .unwrap()
            .write_all(b"{\"partial\":true}")
            .unwrap();
    }
    writer.persist(b"{\"confirmed\":true}\n".to_vec()).unwrap();
    writer.shutdown().unwrap();
    assert_eq!(
        std::fs::read(latest).unwrap(),
        b"first\n{\"partial\":true}\0\n{\"confirmed\":true}\n"
    );
}

#[test]
fn diagnostic_rotation_keeps_eight_days_within_the_same_byte_budget() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let raw = br#"{"event":"synthetic_fixture","count":1}
"#
    .repeat(200);
    for day in 1..=8 {
        let previous = dir.join(format!("velune.~{day:020}.2026-01-{day:02}.jsonl"));
        std::fs::write(&previous, &raw).unwrap();
        let mut logger = LogFiles::diagnostics(dir.into()).unwrap();
        logger.append(b"{}\n", None).unwrap();
        let archive = previous.with_extension("jsonl.zlib");
        assert!(!previous.exists());
        assert_eq!(read_archive(read_log(&archive).unwrap()).unwrap(), raw);
        // Remove the current shard so the next fixture can simulate the next date.
        let current = ordered_logs(dir).unwrap().pop().unwrap();
        assert_eq!(std::fs::read(&current).unwrap(), b"{}\n");
        std::fs::remove_file(current).unwrap();
    }
    let shards = ordered_logs(dir).unwrap();
    assert_eq!(shards.len(), 8);
    assert!(
        shards
            .iter()
            .map(|path| path.metadata().unwrap().len())
            .sum::<u64>()
            <= RETAIN_BYTES
    );
}
