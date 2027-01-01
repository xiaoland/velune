use super::*;
use crate::TelemetryIdentity;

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
        let recorded = json!({"target":"velune_problems", "fields":{
            "scope":"test", "event":"problem_recorded", "problem": {
                "id":id, "occurred_at_unix_ms":1, "source":"legacy source",
                "detail":"legacy detail", "kind":"invalid", "operation_id":"test-operation"
            }
        }});
        let (first, second) = if event_first {
            (&report, &recorded)
        } else {
            (&recorded, &report)
        };
        std::fs::write(
            logs.join("velune.2026-01-01.jsonl"),
            format!("{first}\n{second}\n"),
        )
        .unwrap();
        let client = ClientTelemetry::open(
            home.path(),
            TelemetryIdentity::new("test", "0.1").unwrap(),
            true,
            None,
        )
        .unwrap();
        let problems = client.problems("test").unwrap();
        assert_eq!(problems.len(), 1);
        let problem = &problems[0];
        assert_eq!(problem.id, id);
        assert_eq!(problem.detail, "legacy detail");
        assert_eq!(problem.failure_class, FailureClass::Defect);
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
                    "fields":{"event":"operation_failed","code":"closed","phase":"remote","error.type":"closed","detail":"synthetic closed"}}),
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
    let failure = json!({"level":"ERROR","target":"velune_synthetic","fields":{"detail":"repeat"}});
    let old_id = "D1110B32-A7B0-B3C8-FC2D-A55FDF385FE0";
    let resolve = json!({"timestamp_unix_ms":2,"target":"velune_problems","fields":{
            "scope":"test","event":"problems_resolved","ids":[old_id]}});
    std::fs::write(&original, format!("{failure}\n{failure}\n{resolve}\n")).unwrap();
    std::fs::write(logs.join("velune.2026-01-02.jsonl"), format!("{failure}\n")).unwrap();
    let client = ClientTelemetry::open(
        home.path(),
        TelemetryIdentity::new("test", "0.1").unwrap(),
        true,
        None,
    )
    .unwrap();
    let problems = client.problems("test").unwrap();
    assert_eq!(problems.len(), 2);
    let resolved = problems
        .iter()
        .find(|problem| problem.resolved_at_unix_ms == Some(2))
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
        std::fs::remove_file(original).unwrap();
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
fn replay_runs_outside_the_lock_on_one_committed_boundary() {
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
    let p = synthetic_problem("00000000-0000-0000-0000-000000000001");
    let q = synthetic_problem("00000000-0000-0000-0000-000000000002");
    a.record_problem("test", p.clone()).unwrap();
    a.record_problem("test", q.clone()).unwrap();
    a.dismiss_problems("test", vec![p.id.clone()]).unwrap();
    let logs = home.path().join("logs");
    let snapshot = committed_logs(&logs).unwrap();
    #[cfg(unix)]
    let shards: Vec<_> = snapshot.iter().map(|(path, _)| path.clone()).collect();

    let writer = crate::local_log::LocalWriter::new(logs.clone()).unwrap();
    let mut filler = vec![b'x'; 256 * 1024];
    *filler.last_mut().unwrap() = b'\n';
    for _ in 0..256 {
        writer.persist(filler.clone()).unwrap();
    }
    let r = synthetic_problem("00000000-0000-0000-0000-000000000003");
    a.record_problem("test", r.clone()).unwrap();
    #[cfg(unix)]
    assert!(shards.iter().all(|path| !path.exists()));

    let replayed = a.replay("test", snapshot).unwrap();
    assert_eq!(
        replayed.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        [q.id.as_str()]
    );
    let current = a.problems("test").unwrap();
    assert_eq!(
        current.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        [r.id.as_str()]
    );
    writer.shutdown().unwrap();
    a.shutdown().unwrap();
}

#[test]
fn prefix_retention_never_drops_a_cleanup_while_retaining_its_source() {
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
    let p = synthetic_problem("00000000-0000-0000-0000-000000000001");
    a.record_problem("test", p.clone()).unwrap();
    let logs = home.path().join("logs");
    let source = {
        let _lock = crate::local_log::lock_directory(&logs).unwrap();
        crate::local_log::ordered_logs(&logs)
            .unwrap()
            .pop()
            .unwrap()
    };
    let b = open();
    let mut filler = vec![b'x'; 256 * 1024];
    *filler.last_mut().unwrap() = b'\n';
    for _ in 0..32 {
        b.writer.as_ref().unwrap().persist(filler.clone()).unwrap();
    }
    b.dismiss_problems("test", vec![p.id]).unwrap();
    b.shutdown().unwrap();
    let cleanup = {
        let _lock = crate::local_log::lock_directory(&logs).unwrap();
        crate::local_log::ordered_logs(&logs)
            .unwrap()
            .pop()
            .unwrap()
    };
    assert!(cleanup > source);
    assert!(source.exists());
    let c = crate::local_log::LocalWriter::new(logs.clone()).unwrap();
    for _ in 0..8 {
        for _ in 0..32 {
            c.persist(filler.clone()).unwrap();
        }
        if source.exists() {
            assert!(cleanup.exists());
        }
        assert!(a.problems("test").unwrap().is_empty());
    }
    assert!(!source.exists());
    c.shutdown().unwrap();
    a.shutdown().unwrap();
}
