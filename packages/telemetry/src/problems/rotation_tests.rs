use super::*;

#[test]
fn raw_operation_correlation_is_removed_after_its_shard_rolls() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    let writer = owner.writer.as_ref().unwrap();
    let raw = json!({"level":"ERROR","target":"velune_application","fields":{
        "velune.operation.id":"rolled-operation", "velune.operation":"read", "detail":"failed"
    }});
    writer.persist(format!("{raw}\n").into_bytes()).unwrap();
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
    writer
        .persist(format!("{open_raw}\n").into_bytes())
        .unwrap();
    let open_record = owner.problem_records("test").unwrap().records.remove(0);
    let mut filler = vec![b'x'; 256 * 1024];
    *filler.last_mut().unwrap() = b'\n';
    for _ in 0..(7 * 32) {
        writer.persist(filler.clone()).unwrap();
    }
    assert!(!original.exists());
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
