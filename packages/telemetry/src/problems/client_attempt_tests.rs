use super::*;

#[test]
fn actual_starts_allocate_distinct_watermarks_across_owners_and_restart() {
    const CHILD_HOME: &str = "VELUNE_TEST_PROBLEM_ATTEMPT_CHILD_HOME";
    let reserved_through = |home: &std::path::Path| {
        let counters: serde_json::Value = serde_json::from_slice(
            &std::fs::read(home.join("problem-journal/attempts.json")).unwrap(),
        )
        .unwrap();
        counters["test"].as_u64().unwrap()
    };
    if let Some(home) = std::env::var_os(CHILD_HOME) {
        let home = std::path::PathBuf::from(home);
        let reserved = reserved_through(&home);
        let owner = open_problem_owner(&home);
        assert!(owner.begin_problem_attempt("test").unwrap() > reserved);
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let first = open_problem_owner(home.path());
    let second = open_problem_owner(home.path());
    first
        .apply_problem_event("test", sequence::failed(40, 10, "timeout", "failed"))
        .unwrap();
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| first.begin_problem_attempt("test").unwrap());
        let b = scope.spawn(|| second.begin_problem_attempt("test").unwrap());
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_eq!([a.min(b), a.max(b)], [41, 42]);
    // A new process reserves past all IDs from the old process, including
    // the ones that were never issued. A still-live owner must then abandon
    // its older range before allocating again.
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "problems::tests::client_attempt_tests::actual_starts_allocate_distinct_watermarks_across_owners_and_restart"])
        .env(CHILD_HOME, home.path())
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
    let reserved = reserved_through(home.path());
    assert!(first.begin_problem_attempt("test").unwrap() > reserved);
    let previous = second.begin_problem_attempt("test").unwrap();
    first.shutdown().unwrap();
    second.shutdown().unwrap();
    drop(first);
    drop(second);
    let reopened = open_problem_owner(home.path());
    assert!(reopened.begin_problem_attempt("test").unwrap() > previous);
    assert_eq!(reopened.begin_problem_attempt("other").unwrap(), 1);
}

fn observed(attempt: u64, cursor: &str, failed: bool, time: i64) -> ProblemEvent {
    let ProblemEvent::Failed {
        activity, failure, ..
    } = sequence::failed(attempt, time, "timeout", "failed")
    else {
        unreachable!()
    };
    ProblemEvent::Observed {
        activity,
        attempt,
        observation_id: cursor.into(),
        failure: failed.then_some(failure),
        occurred_at_unix_ms: time,
    }
}

#[test]
fn duplicate_host_observations_survive_close_and_restart_without_counting_reads() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    let apply = |event| owner.apply_problem_event("test", event).unwrap();
    let first = apply(observed(1, "host-a", true, 10)).records.remove(0);
    let repeat = apply(observed(2, "host-a", true, 20)).records.remove(0);
    assert_eq!(
        (
            repeat.id,
            repeat.occurrences,
            repeat.last_occurred_at_unix_ms
        ),
        (first.id.clone(), 1, 10)
    );
    let retried = apply(observed(3, "host-b", true, 30)).records.remove(0);
    assert_eq!(
        (
            retried.id,
            retried.occurrences,
            retried.last_occurred_at_unix_ms
        ),
        (first.id.clone(), 2, 30)
    );
    assert_eq!(
        apply(observed(2, "host-old", false, 40)).records[0].status,
        ProblemStatus::Open
    );
    let recovered = apply(observed(4, "host-c", false, 50)).records.remove(0);
    assert_eq!(recovered.status, ProblemStatus::Recovered);
    assert_eq!(recovered.ended_at_unix_ms, Some(50));
    apply(ProblemEvent::Dismissed {
        record_id: first.id,
        through_attempt: recovered.attempt,
        occurred_at_unix_ms: 60,
    });
    owner.shutdown().unwrap();
    drop(owner);
    let owner = open_problem_owner(home.path());
    let apply = |event| owner.apply_problem_event("test", event).unwrap();
    assert!(apply(observed(3, "host-b", true, 70)).records.is_empty());
    assert!(apply(observed(5, "host-c", false, 80)).records.is_empty());
    let new = apply(observed(6, "host-d", true, 90)).records.remove(0);
    assert_eq!((new.occurrences, new.first_occurred_at_unix_ms), (1, 90));
    apply(ProblemEvent::Dismissed {
        record_id: new.id,
        through_attempt: new.attempt,
        occurred_at_unix_ms: 100,
    });
    assert!(apply(observed(7, "host-d", true, 110)).records.is_empty());
}

#[test]
fn healthy_operations_do_not_grow_the_journal_or_write_each_attempt() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    owner
        .apply_problem_event(
            "test",
            sequence::failed(1, 1, "timeout", "existing failure"),
        )
        .unwrap();
    let directory = home.path().join("problem-journal");
    let checkpoint = directory.join("checkpoint.json");
    let counter = directory.join("attempts.json");
    let original_revision = owner.problem_records("test").unwrap().revision;
    let original = std::fs::read(&checkpoint).unwrap();
    let (original_checkpoint_writes, original_counter_writes) = journal::write_counts();
    let mut previous_counter = std::fs::read(&counter).unwrap_or_default();
    let mut counter_writes = 0;
    let mut journal_writes = 0;
    // Successful tracing can also advance the raw cursor in the old transaction.
    owner
        .writer
        .as_ref()
        .unwrap()
        .persist(b"{\"level\":\"INFO\",\"target\":\"velune_bindings\",\"fields\":{}}\n".to_vec())
        .unwrap();
    for group in 0..3 {
        for index in 0..1000 {
            let attempt = owner.begin_problem_attempt("test").unwrap();
            let current_counter = std::fs::read(&counter).unwrap();
            if current_counter != previous_counter {
                counter_writes += 1;
                previous_counter = current_counter;
            }
            let event = if group == 2 {
                let mut event = observed(attempt, &format!("healthy-{index}"), false, index);
                if let ProblemEvent::Observed { activity, .. } = &mut event {
                    activity.id = "host-health".into();
                }
                event
            } else {
                ProblemEvent::Recovered {
                    activity_id: if group == 0 {
                        format!("draft:{index}")
                    } else {
                        "stable-read".into()
                    },
                    through_attempt: attempt,
                    occurred_at_unix_ms: index,
                }
            };
            let snapshot = owner.apply_problem_event("test", event).unwrap();
            assert_eq!(snapshot.records.len(), 1);
            if snapshot.revision != original_revision {
                journal_writes += 1;
            }
        }
    }
    let final_bytes = std::fs::read(&checkpoint).unwrap();
    let (final_checkpoint_writes, final_counter_writes) = journal::write_counts();
    let checkpoint_replaces = final_checkpoint_writes - original_checkpoint_writes;
    let counter_replaces = final_counter_writes - original_counter_writes;
    let activities = |bytes: &[u8]| {
        let journal: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        journal["scopes"]["test"]["checkpoint"]["activities"]
            .as_object()
            .unwrap()
            .len()
    };
    assert!(
        final_bytes == original
            && activities(&final_bytes) == activities(&original)
            && journal_writes == 0
            && counter_writes <= 3
            && checkpoint_replaces == 0
            && counter_replaces <= 3,
        "healthy operations wrote new revisions {journal_writes} times, changed counter {counter_writes} times, persisted activities {} -> {}, checkpoint replacements {checkpoint_replaces}, counter replacements {counter_replaces}",
        activities(&original),
        activities(&final_bytes),
    );
    eprintln!(
        "healthy operations: {journal_writes} journal revision changes, {counter_writes} counter changes, {checkpoint_replaces} checkpoint replacements, {counter_replaces} counter replacements"
    );
}

#[test]
fn newer_healthy_result_rejects_older_failure_across_owners() {
    for host_observation in [false, true] {
        let home = tempfile::tempdir().unwrap();
        let first = open_problem_owner(home.path());
        let second = open_problem_owner(home.path());
        let older = first.begin_problem_attempt("test").unwrap();
        let newer = second.begin_problem_attempt("test").unwrap();
        let healthy = if host_observation {
            observed(newer, "healthy", false, 20)
        } else {
            sequence::recovered(newer, 20)
        };
        assert!(
            second
                .apply_problem_event("test", healthy)
                .unwrap()
                .records
                .is_empty()
        );
        let late = if host_observation {
            observed(older, "old-failure", true, 10)
        } else {
            sequence::failed(older, 10, "timeout", "late failure")
        };
        assert!(
            first
                .apply_problem_event("test", late)
                .unwrap()
                .records
                .is_empty()
        );
        let retry = first.begin_problem_attempt("test").unwrap();
        assert_eq!(
            first
                .apply_problem_event(
                    "test",
                    sequence::failed(retry, 30, "timeout", "new failure")
                )
                .unwrap()
                .records
                .len(),
            1
        );
    }
}

#[test]
fn success_without_an_open_record_survives_owner_replacement_in_memory() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    let old = owner.begin_problem_attempt("test").unwrap();
    let new = owner.begin_problem_attempt("test").unwrap();
    owner
        .apply_problem_event("test", observed(new, "healthy", false, 20))
        .unwrap();
    let checkpoint = home.path().join("problem-journal/checkpoint.json");
    assert!(!checkpoint.exists());
    owner.shutdown().unwrap();
    drop(owner);
    let reopened = open_problem_owner(home.path());
    assert!(
        reopened
            .apply_problem_event("test", observed(old, "old", true, 10))
            .unwrap()
            .records
            .is_empty()
    );
    let next = reopened.begin_problem_attempt("test").unwrap();
    assert_eq!(
        reopened
            .apply_problem_event("test", observed(next, "new", true, 30))
            .unwrap()
            .records
            .len(),
        1
    );
}

#[test]
fn failed_commit_keeps_the_in_memory_success_watermark() {
    let home = tempfile::tempdir().unwrap();
    let owner = open_problem_owner(home.path());
    let older = owner.begin_problem_attempt("test").unwrap();
    let newer = owner.begin_problem_attempt("test").unwrap();
    owner
        .apply_problem_event("test", sequence::recovered(newer, 20))
        .unwrap();
    let late = sequence::failed(older, 10, "timeout", "late failure");
    journal::fail_next_commit();
    assert!(matches!(
        owner.apply_problem_event("test", late.clone()),
        Err(Error::Io(_))
    ));
    assert!(
        owner
            .apply_problem_event("test", late)
            .unwrap()
            .records
            .is_empty()
    );
}
