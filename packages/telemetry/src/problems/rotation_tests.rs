use super::*;

#[test]
fn raw_operation_correlation_is_removed_after_its_shard_rolls() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    let writer = owner.writer.as_ref().unwrap();
    let raw = json!({"level":"ERROR","target":"velune_application","fields":{
        "velune.operation.id":"rolled-operation", "velune.operation":"read", "detail":"failed"
    }});
    // An old dated shard lets us exercise archive publication without filling disk.
    let logs = home.path().join("logs");
    std::fs::write(
        logs.join("velune.~00000000000000000001.2026-01-01.jsonl"),
        format!("{raw}\n").repeat(100),
    )
    .unwrap();
    let original = crate::local_log::ordered_logs(&home.path().join("logs"))
        .unwrap()
        .pop()
        .unwrap();
    let record = owner.problem_records("test").unwrap().records.remove(0);
    owner
        .apply_problem_event(
            "test",
            ProblemEvent::Dismissed {
                record_id: record.id,
                through_attempt: record.attempt,
                occurred_at_unix_ms: 20,
            },
        )
        .unwrap();
    let checkpoint = home.path().join("problem-journal/checkpoint.json");
    assert!(
        std::fs::read_to_string(&checkpoint)
            .unwrap()
            .contains("rolled-operation")
    );
    let open_raw = json!({"level":"ERROR","target":"velune_application","fields":{
        "velune.operation.id":"open-operation", "velune.operation":"read", "detail":"failed"
    }});
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&original)
        .unwrap()
        .write_all(format!("{open_raw}\n").as_bytes())
        .unwrap();
    let open_record = owner.problem_records("test").unwrap().records.remove(0);
    writer.persist(b"{}\n".to_vec()).unwrap();
    let archive = original.with_extension("jsonl.zlib");
    assert!(archive.exists());
    assert!(!original.exists());
    assert_eq!(
        owner.problem_records("test").unwrap().records[0].id,
        open_record.id
    );
    // Expiring the archive must retire operation correlation, without
    // changing the still-open record or replaying a dismissed observation.
    std::fs::remove_file(archive).unwrap();
    let remaining = owner.problem_records("test").unwrap().records;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, open_record.id);
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&checkpoint).unwrap()).unwrap();
    assert!(
        stored["scopes"]["test"]["checkpoint"]["operations"]
            .get("rolled-operation")
            .is_none(),
        "retired diagnostic shards cannot keep an operation correlation forever"
    );
    assert!(
        stored["scopes"]["test"]["checkpoint"]["operations"]
            .get("open-operation")
            .is_some()
    );
    assert!(
        stored["scopes"]["test"]["checkpoint"]["activities"]
            .as_object()
            .unwrap()
            .len()
            >= 2
    );
    owner
        .apply_problem_event(
            "test",
            ProblemEvent::Dismissed {
                record_id: open_record.id,
                through_attempt: open_record.attempt,
                occurred_at_unix_ms: 30,
            },
        )
        .unwrap();
    assert!(owner.problem_records("test").unwrap().records.is_empty());
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&checkpoint).unwrap()).unwrap();
    assert!(
        stored["scopes"]["test"]["checkpoint"]["operations"]
            .get("open-operation")
            .is_none()
    );
    assert!(
        stored["scopes"]["test"]["checkpoint"]["activities"]
            .as_object()
            .unwrap()
            .len()
            >= 2
    );
    // A new shard containing another raw observation for the same operation
    // must still respect the legacy activity watermark.
    writer.persist(format!("{raw}\n").into_bytes()).unwrap();
    assert!(owner.problem_records("test").unwrap().records.is_empty());
}
