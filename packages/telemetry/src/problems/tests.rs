use super::*;
use crate::TelemetryIdentity;
use serde_json::json;
use velune_application_api::{RecoveryContext, UserFacing};

#[test]
fn a_stored_problem_without_a_class_defaults_to_defect() {
    let mut stored = serde_json::to_value(synthetic_problem("legacy")).unwrap();
    assert_eq!(stored["class"], "defect");
    stored.as_object_mut().unwrap().remove("class");
    stored["kind"] = json!("closed");
    let problem: DiagnosticProblem = serde_json::from_value(stored).unwrap();
    assert_eq!(problem.failure_class, FailureClass::Defect);
    assert!(serde_json::to_value(problem).unwrap().get("kind").is_none());
}

#[test]
fn historical_problems_survive_recovery_and_explicit_dismissal() {
    let home = tempfile::tempdir().unwrap();
    let logs = home.path().join("logs");
    std::fs::create_dir(&logs).unwrap();
    let legacy = json!({"timestamp":"2026-01-01T00:00:00Z","level":"ERROR","target":"velune_bindings",
            "span":{"velune.operation":"bindings.organize","velune.operation.id":"synthetic-operation"},
            "fields":{"event":"operation_failed","code":"synthetic","phase":"application","error.type":"defect"}});
    let mut bytes = format!("{legacy}\n{{\"target\":\"velune_problems\",\"fields\":{{\"scope\":\"test\",\"event\":\"problem_recorded\",\"problem\":{{}}}}}}\ninterrupted write\n").into_bytes();
    let outdated = json!({"target":"velune_problems","fields":{
        "scope":"test","event":"problem_recorded","problem":synthetic_problem("old-format-record")
    }});
    let mut old = format!("{outdated}\n").into_bytes();
    old.extend(bytes);
    bytes = old;
    bytes.push(0xff);
    std::fs::write(logs.join("velune.2026-01-01.jsonl"), bytes).unwrap();
    let open = || {
        ClientTelemetry::open(
            home.path(),
            TelemetryIdentity::new("test", "0.1").unwrap(),
            true,
            None,
        )
        .unwrap()
    };
    let first = open();
    let incident = first.problems("test").unwrap().pop().unwrap();
    assert_eq!(
        incident.operation_id.as_deref(),
        Some("synthetic-operation")
    );
    assert!(incident.detail.contains("未记录原始详情"));
    first
        .resolve_problems("test", vec![incident.id.to_lowercase()])
        .unwrap();
    first.shutdown().unwrap();
    drop(first);

    let second = open();
    let history = second.problems("test").unwrap();
    assert_eq!(history.len(), 1);
    assert!(history[0].resolved_at_unix_ms.is_some());
    second
        .dismiss_problems("test", vec![incident.id.to_lowercase()])
        .unwrap();
    second.shutdown().unwrap();
    drop(second);

    let third = open();
    assert!(third.problems("test").unwrap().is_empty());
    third.shutdown().unwrap();
}

#[test]
fn explicit_legacy_problems_inherit_core_copy_in_either_order() {
    for event_first in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let logs = home.path().join("logs");
        std::fs::create_dir(&logs).unwrap();
        let id = "00000000-0000-4000-8000-000000000002";
        let copy = UserFacing::for_class(
            LocalizedText::plain("操作"),
            FailureClass::NotFound,
            None,
            RecoveryContext::default(),
        );
        let report = json!({
            "level":"ERROR", "target":"velune_bindings",
            "fields": {
                "event":"operation_failed", "velune.operation.id":"test-operation",
                "velune.operation":"bindings.read", "error.type":"not_found",
                "velune.problem.user_facing":serde_json::to_string(&copy).unwrap(),
                "velune.problem.shutdown_work_ids":"[\"synthetic-shutdown-work\"]",
                "detail":"internal context only",
            }
        });
        let client = open_problem_owner(home.path());
        let recorded = DiagnosticProblem {
            id: id.into(),
            source: "legacy source".into(),
            detail: "legacy detail".into(),
            operation_id: Some("test-operation".into()),
            ..synthetic_problem(id)
        };
        let append_report = || {
            client
                .writer
                .as_ref()
                .unwrap()
                .persist(format!("{report}\n").into_bytes())
                .unwrap();
        };
        if event_first {
            append_report();
        }
        client.record_problem("test", recorded).unwrap();
        if !event_first {
            append_report();
        }
        let problems = client.problems("test").unwrap();
        assert_eq!(problems.len(), 1);
        let problem = &problems[0];
        assert_eq!(problem.id, id);
        assert_eq!(problem.detail, "legacy detail");
        assert_eq!(
            problem.failure_class,
            if event_first {
                FailureClass::NotFound
            } else {
                FailureClass::Defect
            }
        );
        assert_eq!(problem.title.as_ref(), Some(&copy.title));
        assert_eq!(problem.explanation.as_ref(), Some(&copy.explanation));
        assert_eq!(problem.recovery.as_ref(), Some(&copy.recovery));
        assert_eq!(problem.shutdown_work_ids, ["synthetic-shutdown-work"]);
        client.shutdown().unwrap();
    }
}

#[test]
fn repeated_backfilled_failures_stay_one_problem() {
    let home = tempfile::tempdir().unwrap();
    let logs = home.path().join("logs");
    std::fs::create_dir(&logs).unwrap();
    let failure = |second: u32, operation: &str| {
        let span =
            json!({"velune.operation":"bindings.synthetic_poll","velune.operation.id":operation});
        format!(
            "{}\n{}\n",
            json!({"timestamp":format!("2026-01-01T00:00:{second:02}Z"),"level":"ERROR","target":"velune_bindings","span":span,
                    "fields":{"event":"operation_failed","code":"closed","phase":"remote","error.type":"closed","detail":"synthetic closed","velune.problem.activity_id":"synthetic-poll"}}),
            json!({"timestamp":format!("2026-01-01T00:00:{second:02}Z"),"level":"ERROR","target":"velune_telemetry","span":span,
                    "fields":{"velune.outcome":"failure","error.type":"closed"}}),
        )
    };
    let oldest = logs.join("velune.2026-01-01.jsonl");
    let retained = logs.join("velune.2026-01-02.jsonl");
    let failures = |range: std::ops::Range<u32>| {
        range
            .map(|n| failure(n, &format!("early-{n}")))
            .collect::<String>()
    };
    std::fs::write(&oldest, failures(0..15)).unwrap();
    std::fs::write(retained, failures(15..30)).unwrap();
    let open = || {
        ClientTelemetry::open(
            home.path(),
            TelemetryIdentity::new("test", "0.1").unwrap(),
            true,
            None,
        )
        .unwrap()
    };
    let first = open();
    let problems = first.problems("test").unwrap();
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].detail, "synthetic closed");
    assert_eq!(problems[0].occurred_at_unix_ms, 1_767_225_629_000);
    let dismissed = problems[0].id.clone();
    first
        .dismiss_problems("test", vec![dismissed.clone()])
        .unwrap();
    assert!(first.problems("test").unwrap().is_empty());
    first.shutdown().unwrap();
    drop(first);

    std::fs::remove_file(oldest).unwrap();
    let second = open();
    assert!(second.problems("test").unwrap().is_empty());
    assert_eq!(second.problems("other").unwrap()[0].id, dismissed);
    second
        .writer
        .as_ref()
        .unwrap()
        .persist(failure(5, "late").into_bytes())
        .unwrap();
    let problems = second.problems("test").unwrap();
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].operation_id.as_deref(), Some("late"));
    assert_ne!(problems[0].id, dismissed);
    second.shutdown().unwrap();
}

#[test]
fn legacy_cleanup_does_not_dismiss_a_later_backfilled_problem() {
    let home = tempfile::tempdir().unwrap();
    let logs = home.path().join("logs");
    std::fs::create_dir(&logs).unwrap();
    let original = logs.join("velune.2026-01-01.jsonl");
    let failure = json!({"level":"ERROR","target":"velune_synthetic","fields":{"detail":"repeat","velune.problem.activity_id":"synthetic-poll"}});
    std::fs::write(&original, format!("{failure}\n{failure}\n")).unwrap();
    let client = open_problem_owner(home.path());
    let initial = client.problems("test").unwrap();
    assert_eq!(initial.len(), 1);
    client
        .resolve_problems("test", vec![initial[0].id.clone()])
        .unwrap();
    client
        .writer
        .as_ref()
        .unwrap()
        .persist(format!("{failure}\n").into_bytes())
        .unwrap();
    let problems = client.problems("test").unwrap();
    assert_eq!(problems.len(), 2);
    let resolved = problems
        .iter()
        .find(|problem| problem.resolved_at_unix_ms.is_some())
        .unwrap();
    let recurring = problems
        .iter()
        .find(|problem| problem.resolved_at_unix_ms.is_none())
        .unwrap();

    let explicit_id = "00000000-0000-4000-8000-000000000001";
    client
        .record_problem(
            "test",
            DiagnosticProblem {
                id: explicit_id.into(),
                ..recurring.clone()
            },
        )
        .unwrap();
    client
        .dismiss_problems("test", vec![resolved.id.clone()])
        .unwrap();
    let check_survivors = || {
        let problems = client.problems("test").unwrap();
        assert_eq!(problems.len(), 2);
        assert!(problems.iter().all(|p| p.resolved_at_unix_ms.is_none()));
        assert!(problems.iter().any(|p| p.id == recurring.id));
        assert!(problems.iter().any(|p| p.id == explicit_id));
    };
    check_survivors();
    {
        let _lock = crate::local_log::lock_directory(&logs).unwrap();
        assert!(!original.exists());
        std::fs::remove_file(original.with_extension("jsonl.zlib")).unwrap();
    }
    check_survivors();
    client.shutdown().unwrap();
}

fn synthetic_problem(id: &str) -> DiagnosticProblem {
    DiagnosticProblem {
        id: id.into(),
        occurred_at_unix_ms: 1,
        source: "synthetic".into(),
        detail: "synthetic shared journal failure".into(),
        code: None,
        phase: None,
        operation_id: None,
        peer_id: None,
        activity_key: None,
        runtime_id: None,
        logical_conversation_id_sha256: None,
        resolved_at_unix_ms: None,
        failure_class: FailureClass::Defect,
        title: None,
        explanation: None,
        recovery: None,
        shutdown_work_ids: Vec::new(),
    }
}

#[test]
fn later_writer_records_are_resolved_and_dismissed_by_the_earlier_writer() {
    let home = tempfile::tempdir().unwrap();
    let open = || {
        ClientTelemetry::open(
            home.path(),
            TelemetryIdentity::new("test", "0.1").unwrap(),
            true,
            None,
        )
        .unwrap()
    };
    let a = open();
    let b = open();
    let p = synthetic_problem("00000000-0000-0000-0000-000000000001");
    b.record_problem("test", p.clone()).unwrap();
    let logs = home.path().join("logs");
    b.writer
        .as_ref()
        .unwrap()
        .persist(b"{}\n".to_vec())
        .unwrap();
    {
        use std::io::Write;
        let _lock = crate::local_log::lock_directory(&logs).unwrap();
        let files = crate::local_log::ordered_logs(&logs).unwrap();
        let partial = json!({"target":"velune_problems","fields":{
                "scope":"test","event":"problem_recorded",
                "problem":synthetic_problem("00000000-0000-0000-0000-000000000003")}});
        std::fs::OpenOptions::new()
            .append(true)
            .open(files.last().unwrap())
            .unwrap()
            .write_all(&serde_json::to_vec(&partial).unwrap())
            .unwrap();
    }
    assert_eq!(a.problems("test").unwrap().len(), 1);
    a.resolve_problems("test", vec![p.id.clone()]).unwrap();
    let q = synthetic_problem("00000000-0000-0000-0000-000000000002");
    b.record_problem("test", q.clone()).unwrap();
    a.dismiss_problems("test", vec![q.id]).unwrap();
    for client in [&a, &b] {
        let problems = client.problems("test").unwrap();
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].id, p.id);
        assert!(problems[0].resolved_at_unix_ms.is_some());
    }
    a.shutdown().unwrap();
    b.shutdown().unwrap();
}

#[test]
fn raw_log_rotation_cannot_drop_the_problem_watermark() {
    let home = tempfile::tempdir().unwrap();
    let open = || {
        ClientTelemetry::open(
            home.path(),
            TelemetryIdentity::new("test", "0.1").unwrap(),
            true,
            None,
        )
        .unwrap()
    };
    let owner = open();
    let p = synthetic_problem("00000000-0000-4000-8000-000000000001");
    owner.record_problem("test", p.clone()).unwrap();
    owner.dismiss_problems("test", vec![p.id.clone()]).unwrap();
    let logs = home.path().join("logs");
    let writer = owner.writer.as_ref().unwrap();
    writer.persist(b"{}\n".to_vec()).unwrap();
    let original = crate::local_log::ordered_logs(&logs)
        .unwrap()
        .pop()
        .unwrap();
    let mut filler = vec![b'x'; 256 * 1024];
    *filler.last_mut().unwrap() = b'\n';
    for _ in 0..(7 * 32) {
        writer.persist(filler.clone()).unwrap();
    }
    assert!(!original.exists(), "old diagnostic shard must have rolled");
    owner.shutdown().unwrap();
    drop(owner);
    let owner = open();
    owner.record_problem("test", p).unwrap();
    assert!(owner.problems("test").unwrap().is_empty());
}

#[test]
fn activity_retries_and_dismissed_replays_are_one_lifecycle() {
    let home = tempfile::tempdir().unwrap();
    let client = ClientTelemetry::open(
        home.path(),
        TelemetryIdentity::new("test", "0.1").unwrap(),
        true,
        None,
    )
    .unwrap();
    let mut first = synthetic_problem("first");
    first.activity_key = Some("conversation:queue:summary".into());
    first.code = Some("summary_failed".into());
    let mut retry = first.clone();
    retry.id = "retry".into();
    retry.occurred_at_unix_ms = 2;
    retry.detail = "changed diagnostic".into();
    client.record_problem("test", first).unwrap();
    client.record_problem("test", retry.clone()).unwrap();
    let problems = client.problems("test").unwrap();
    assert_eq!(
        problems.len(),
        1,
        "new attempt of the same activity and cause"
    );
    client
        .dismiss_problems("test", vec![problems[0].id.clone()])
        .unwrap();
    client.record_problem("test", retry).unwrap();
    assert!(
        client.problems("test").unwrap().is_empty(),
        "dismissed attempt replayed"
    );
}

use crate as velune_telemetry;
#[path = "sequence.rs"]
pub(super) mod sequence;

fn open_problem_owner(home: &std::path::Path) -> std::sync::Arc<ClientTelemetry> {
    ClientTelemetry::open(
        home,
        TelemetryIdentity::new("test", "0.1").unwrap(),
        true,
        None,
    )
    .unwrap()
}

#[test]
fn committed_problem_sequence_survives_reopening() {
    let home = tempfile::tempdir().unwrap();
    let mut owner = open_problem_owner(home.path());
    sequence::run(|event| match event {
        Some(event) => owner.apply_problem_event("test", event).unwrap(),
        None => {
            owner.shutdown().unwrap();
            owner = open_problem_owner(home.path());
            owner.problem_records("test").unwrap()
        }
    });
}

#[test]
fn independently_opened_owners_reduce_concurrent_attempts_once() {
    let home = tempfile::tempdir().unwrap();
    let a = open_problem_owner(home.path());
    let b = open_problem_owner(home.path());
    for attempt in [1, 2] {
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|threads| {
            threads.spawn(|| {
                barrier.wait();
                a.apply_problem_event(
                    "test",
                    sequence::failed(attempt, attempt as i64, "timeout", "A"),
                )
                .unwrap();
            });
            barrier.wait();
            b.apply_problem_event(
                "test",
                sequence::failed(attempt, attempt as i64, "timeout", "B"),
            )
            .unwrap();
        });
    }
    let snapshot = a.problem_records("test").unwrap();
    assert_eq!(snapshot.records.len(), 1);
    assert_eq!(snapshot.records[0].attempt, 2);
    assert_eq!(snapshot.records[0].occurrences, 2);
    assert_eq!(snapshot.records[0].first_occurred_at_unix_ms, 1);
    assert_eq!(snapshot.records[0].last_occurred_at_unix_ms, 2);
    assert_eq!(snapshot.records[0].status, ProblemStatus::Open);
    assert_eq!(
        b.problem_records("test").unwrap().records[0].id,
        snapshot.records[0].id
    );
}

#[test]
fn reopening_during_a_new_commit_observes_a_serialized_boundary() {
    let home = tempfile::tempdir().unwrap();
    let original = open_problem_owner(home.path());
    let first = original
        .apply_problem_event("test", sequence::failed(1, 1, "timeout", "first"))
        .unwrap();
    original.shutdown().unwrap();
    let writer = open_problem_owner(home.path());
    let barrier = std::sync::Barrier::new(2);
    let mut reader = None;
    let committed = std::thread::scope(|threads| {
        let write = threads.spawn(|| {
            barrier.wait();
            writer
                .apply_problem_event("test", sequence::failed(2, 2, "timeout", "second"))
                .unwrap()
        });
        barrier.wait();
        let reopened = open_problem_owner(home.path());
        let loaded = reopened.problem_records("test").unwrap();
        reader = Some((reopened, loaded));
        write.join().unwrap()
    });
    let (reader, loaded) = reader.unwrap();
    assert!(loaded.revision >= first.revision);
    assert_eq!(loaded.records[0].id, first.records[0].id);
    if loaded.revision < committed.revision {
        assert_eq!(loaded.records[0].occurrences, 1);
    } else {
        assert_eq!(loaded.records[0].occurrences, 2);
    }
    let final_read = reader.problem_records("test").unwrap();
    assert_eq!(final_read.revision, committed.revision);
    assert_eq!(final_read.records[0].id, first.records[0].id);
    assert_eq!(final_read.records[0].occurrences, 2);
}

#[test]
fn a_recovery_watermark_without_a_prior_failure_rejects_late_failure() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    owner
        .apply_problem_event("test", sequence::recovered(2, 20))
        .unwrap();
    assert!(
        owner
            .apply_problem_event("test", sequence::failed(1, 10, "timeout", "old"))
            .unwrap()
            .records
            .is_empty()
    );
    assert!(
        owner
            .apply_problem_event("test", sequence::failed(2, 15, "timeout", "old"))
            .unwrap()
            .records
            .is_empty()
    );
    assert_eq!(
        owner
            .apply_problem_event("test", sequence::failed(3, 30, "timeout", "new"))
            .unwrap()
            .records
            .len(),
        1
    );
}

#[test]
fn failed_checkpoint_write_does_not_publish_or_create_another_problem() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    let before = owner
        .apply_problem_event("test", sequence::failed(1, 10, "timeout", "first"))
        .unwrap();
    journal::fail_next_commit();
    let result = owner.apply_problem_event("test", sequence::failed(2, 20, "timeout", "second"));
    assert!(matches!(result, Err(Error::Io(_))));
    let after = owner.problem_records("test").unwrap();
    assert_eq!(after.revision, before.revision);
    assert_eq!(after.records.len(), 1);
    assert_eq!(after.records[0].id, before.records[0].id);
    assert_eq!(after.records[0].occurrences, 1);
    assert_eq!(after.records[0].last_occurred_at_unix_ms, 10);
    assert_eq!(owner.problems("test").unwrap().len(), 1);
    let retry = owner
        .apply_problem_event("test", sequence::failed(2, 20, "timeout", "second"))
        .unwrap();
    assert_eq!(retry.records.len(), 1);
    assert_eq!(retry.records[0].id, before.records[0].id);
    assert_eq!(retry.records[0].occurrences, 2);
}

#[test]
fn tail_and_history_rotation_preserve_closed_and_recovered_watermarks() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    let first = owner
        .apply_problem_event("test", sequence::failed(1, 1, "timeout", "old"))
        .unwrap();
    let first_id = first.records[0].id.clone();
    owner
        .apply_problem_event("test", sequence::recovered(1, 2))
        .unwrap();
    let second = owner
        .apply_problem_event("test", sequence::failed(2, 3, "timeout", "dismissed"))
        .unwrap();
    let second_id = second.records[1].id.clone();
    owner
        .apply_problem_event(
            "test",
            ProblemEvent::Dismissed {
                record_id: second_id.clone(),
                through_attempt: 2,
                occurred_at_unix_ms: 4,
            },
        )
        .unwrap();

    // Fill a single transaction with ordinary sized records to exercise
    // both the production tail budget and the closed-history limit.
    let snapshot = owner
        .problem_transaction("test", |transaction| {
            for attempt in 3..=515 {
                transaction.apply(sequence::failed(
                    attempt,
                    attempt as i64 * 2,
                    "timeout",
                    "rotating history",
                ))?;
                transaction.apply(sequence::recovered(attempt, attempt as i64 * 2 + 1))?;
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(snapshot.records.len(), 512);
    assert!(
        snapshot
            .records
            .iter()
            .all(|r| r.status == ProblemStatus::Recovered)
    );
    assert!(
        snapshot
            .records
            .iter()
            .all(|r| r.id != first_id && r.id != second_id)
    );
    owner.shutdown().unwrap();
    let owner = open_problem_owner(home.path());
    for event in [
        sequence::failed(1, 2000, "timeout", "old recovered replay"),
        sequence::failed(2, 2001, "timeout", "old dismissed replay"),
    ] {
        let records = owner.apply_problem_event("test", event).unwrap().records;
        assert_eq!(records.len(), 512);
        assert!(records.iter().all(|r| r.status == ProblemStatus::Recovered));
    }
    let records = owner
        .apply_problem_event("test", sequence::failed(516, 2002, "timeout", "new"))
        .unwrap()
        .records;
    let newest = records.last().unwrap();
    assert_eq!(newest.attempt, 516);
    assert_eq!(newest.occurrences, 1);
    assert_eq!(newest.status, ProblemStatus::Open);
}

#[test]
fn typed_and_raw_reports_with_the_same_operation_do_not_duplicate() {
    for raw_first in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let owner = open_problem_owner(home.path());
        let mut event = sequence::failed(1, 10, "timeout", "real failure");
        if let ProblemEvent::Failed { operation_id, .. } = &mut event {
            *operation_id = Some("operation-1".into());
        }
        let append_raw = || {
            let raw = json!({
                "level":"ERROR", "target":"velune_application",
                "fields":{"velune.operation.id":"operation-1", "velune.operation":"handoff",
                    "code":"timeout", "phase":"compaction", "error.type":"unavailable",
                    "detail":"diagnostic trace"}
            });
            owner
                .writer
                .as_ref()
                .unwrap()
                .persist(format!("{raw}\n").into_bytes())
                .unwrap();
        };
        if raw_first {
            append_raw();
            assert_eq!(owner.problem_records("test").unwrap().records.len(), 1);
        }
        owner.apply_problem_event("test", event.clone()).unwrap();
        if !raw_first {
            append_raw();
        }
        let snapshot = owner.problem_records("test").unwrap();
        assert_eq!(snapshot.records.len(), 1);
        let record = &snapshot.records[0];
        assert_eq!(
            record.activity.conversation_id.as_deref(),
            Some("conversation-42")
        );
        assert_eq!(record.failure.message, "real failure");
        assert_eq!(record.occurrences, 1);
        owner
            .apply_problem_event(
                "test",
                ProblemEvent::Dismissed {
                    record_id: record.id.clone(),
                    through_attempt: 1,
                    occurred_at_unix_ms: 11,
                },
            )
            .unwrap();
        append_raw();
        assert!(
            owner
                .apply_problem_event("test", event)
                .unwrap()
                .records
                .is_empty()
        );
    }
}

#[test]
fn legacy_projection_cannot_close_a_newer_typed_attempt() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    owner
        .apply_problem_event("test", sequence::failed(1, 1, "timeout", "first"))
        .unwrap();
    let old = owner.problems("test").unwrap()[0].id.clone();
    let current = owner
        .apply_problem_event("test", sequence::failed(2, 2, "timeout", "second"))
        .unwrap();
    let new = owner.problems("test").unwrap()[0].id.clone();
    assert_ne!(old, new);
    owner.resolve_problems("test", vec![old.clone()]).unwrap();
    owner.dismiss_problems("test", vec![old]).unwrap();
    assert_eq!(
        owner.problem_records("test").unwrap().records[0].status,
        ProblemStatus::Open
    );
    owner.dismiss_problems("test", vec![new]).unwrap();
    assert!(owner.problem_records("test").unwrap().records.is_empty());
    owner
        .apply_problem_event("test", sequence::failed(2, 3, "timeout", "replay"))
        .unwrap();
    assert!(owner.problem_records("test").unwrap().records.is_empty());
    assert_eq!(current.records[0].occurrences, 2);
}

#[test]
fn a_legacy_settlement_keeps_the_original_failure_and_prevents_replay() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    let mut failed = synthetic_problem("legacy-execution");
    failed.code = Some("execution_failed".into());
    owner.record_problem("test", failed.clone()).unwrap();
    let mut settled = failed.clone();
    settled.code = Some("failure_dismissed".into());
    settled.resolved_at_unix_ms = Some(10);
    owner.record_problem("test", settled).unwrap();
    owner.record_problem("test", failed).unwrap();
    let old = owner.problems("test").unwrap();
    assert_eq!(old[0].code.as_deref(), Some("failure_dismissed"));
    assert_eq!(old[0].resolved_at_unix_ms, Some(10));
    let current = owner.problem_records("test").unwrap();
    assert_eq!(current.records.len(), 1);
    assert_eq!(current.records[0].failure.code, "execution_failed");
    assert_eq!(current.records[0].status, ProblemStatus::Recovered);
    assert_eq!(current.records[0].occurrences, 1);
}

#[test]
fn a_failed_event_below_the_watermark_still_claims_raw_trace_correlation() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    owner
        .apply_problem_event("test", sequence::recovered(2, 20))
        .unwrap();
    let mut event = sequence::failed(1, 10, "timeout", "late failure");
    if let ProblemEvent::Failed { operation_id, .. } = &mut event {
        *operation_id = Some("late-operation".into());
    }
    let raw = json!({"level":"ERROR","target":"velune_application","fields":{
        "velune.operation.id":"late-operation","velune.operation":"handoff",
        "code":"timeout","phase":"compaction","detail":"late diagnostic"
    }});
    owner
        .writer
        .as_ref()
        .unwrap()
        .persist(format!("{raw}\n").into_bytes())
        .unwrap();
    assert!(
        owner
            .apply_problem_event("test", event.clone())
            .unwrap()
            .records
            .is_empty()
    );
    owner
        .writer
        .as_ref()
        .unwrap()
        .persist(format!("{raw}\n").into_bytes())
        .unwrap();
    assert!(owner.problem_records("test").unwrap().records.is_empty());
    assert!(
        owner
            .apply_problem_event("test", event)
            .unwrap()
            .records
            .is_empty()
    );
}

#[path = "rotation_tests.rs"]
mod rotation_tests;

#[path = "client_attempt_tests.rs"]
mod client_attempt_tests;
