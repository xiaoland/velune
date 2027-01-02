use super::velune_telemetry::{
    ProblemActivity, ProblemEvent, ProblemRecord, ProblemSnapshot, ProblemStatus,
};
use velune_application_api::{Failure, FailureClass, LocalizedText};

pub fn failed(attempt: u64, time: i64, code: &str, message: &str) -> ProblemEvent {
    let mut failure = Failure::new(FailureClass::Unavailable, message).with_code(code);
    failure.phase = "compaction".into();
    ProblemEvent::Failed {
        activity: ProblemActivity {
            id: "device-alpha/conversation-42/queue-123/summary".into(),
            operation: LocalizedText::plain("压缩上下文"),
            subject: "会话 Project Alpha（conversation-42），设备 Alpha".into(),
            conversation_id: Some("conversation-42".into()),
            peer_id: Some("device-alpha".into()),
        },
        attempt,
        failure: failure.into_details(),
        occurred_at_unix_ms: time,
        operation_id: None,
        user_facing: None,
    }
}

pub fn recovered(through_attempt: u64, time: i64) -> ProblemEvent {
    ProblemEvent::Recovered {
        activity_id: "device-alpha/conversation-42/queue-123/summary".into(),
        through_attempt,
        occurred_at_unix_ms: time,
    }
}

fn dismiss(id: &str, through_attempt: u64, time: i64) -> ProblemEvent {
    ProblemEvent::Dismissed {
        record_id: id.into(),
        through_attempt,
        occurred_at_unix_ms: time,
    }
}

fn assert_record(
    record: &ProblemRecord,
    id: &str,
    attempt: u64,
    times: (i64, i64),
    occurrences: u64,
    status: ProblemStatus,
    ended: Option<i64>,
) {
    assert_eq!(record.id, id);
    assert_eq!(record.attempt, attempt);
    assert_eq!(
        (
            record.first_occurred_at_unix_ms,
            record.last_occurred_at_unix_ms
        ),
        times
    );
    assert_eq!(record.occurrences, occurrences);
    assert_eq!(record.status, status);
    assert_eq!(record.ended_at_unix_ms, ended);
    assert_eq!(
        record.activity.conversation_id.as_deref(),
        Some("conversation-42")
    );
    assert_eq!(record.activity.peer_id.as_deref(), Some("device-alpha"));
    assert_eq!(record.activity.operation.template, "压缩上下文");
    assert!(record.activity.subject.contains("Project Alpha"));
}

/// None closes and reopens the real storage owner. Every committed snapshot
/// has a stable read boundary, including after reopening.
pub fn run(mut deliver: impl FnMut(Option<ProblemEvent>) -> ProblemSnapshot) {
    use ProblemStatus::*;
    let mut revision = 0;
    let mut step = |event: Option<ProblemEvent>| {
        let write = event.is_some();
        let snapshot = deliver(event);
        if write {
            assert!(snapshot.revision > revision);
        } else {
            assert_eq!(snapshot.revision, revision);
        }
        revision = snapshot.revision;
        snapshot.records
    };
    let rows = step(Some(failed(1, 10, "timeout", "request A failed")));
    assert_eq!(rows.len(), 1);
    let first = rows[0].id.clone();
    assert_record(&rows[0], &first, 1, (10, 10), 1, Open, None);
    assert_eq!(rows[0].failure.code, "timeout");

    let rows = step(Some(failed(1, 99, "timeout", "replayed request B")));
    assert_eq!(rows.len(), 1);
    assert_record(&rows[0], &first, 1, (10, 10), 1, Open, None);
    assert_eq!(rows[0].failure.message, "request A failed");

    let rows = step(Some(failed(2, 20, "timeout", "another diagnostic")));
    assert_eq!(rows.len(), 1);
    assert_record(&rows[0], &first, 2, (10, 20), 2, Open, None);
    assert_eq!(rows[0].failure.message, "another diagnostic");

    let rows = step(Some(dismiss(&first, 1, 21)));
    assert_eq!(rows.len(), 1);
    assert_record(&rows[0], &first, 2, (10, 20), 2, Open, None);

    let rows = step(Some(failed(3, 30, "unavailable", "another cause")));
    assert_eq!(rows.len(), 2);
    let second = rows[1].id.clone();
    assert_ne!(first, second);
    assert_record(&rows[0], &first, 2, (10, 20), 2, Superseded, Some(30));
    assert_record(&rows[1], &second, 3, (30, 30), 1, Open, None);
    assert_eq!(rows[1].failure.code, "unavailable");

    let rows = step(Some(recovered(2, 40)));
    assert_eq!(rows.len(), 2);
    assert_record(&rows[0], &first, 2, (10, 20), 2, Superseded, Some(30));
    assert_record(&rows[1], &second, 3, (30, 30), 1, Open, None);

    let rows = step(Some(recovered(3, 50)));
    assert_eq!(rows.len(), 2);
    assert_record(&rows[0], &first, 2, (10, 20), 2, Superseded, Some(30));
    assert_record(&rows[1], &second, 3, (30, 30), 1, Recovered, Some(50));

    let rows = step(Some(failed(4, 60, "unavailable", "new failure")));
    assert_eq!(rows.len(), 3);
    let third = rows[2].id.clone();
    assert_ne!(third, first);
    assert_ne!(third, second);
    assert_record(&rows[0], &first, 2, (10, 20), 2, Superseded, Some(30));
    assert_record(&rows[1], &second, 3, (30, 30), 1, Recovered, Some(50));
    assert_record(&rows[2], &third, 4, (60, 60), 1, Open, None);

    for rows in [
        step(Some(dismiss(&third, 4, 70))),
        step(Some(failed(4, 80, "unavailable", "late replay"))),
        step(None),
        step(Some(failed(3, 90, "timeout", "older replay after restart"))),
    ] {
        assert_eq!(rows.len(), 2);
        assert_record(&rows[0], &first, 2, (10, 20), 2, Superseded, Some(30));
        assert_record(&rows[1], &second, 3, (30, 30), 1, Recovered, Some(50));
    }
    let rows = step(Some(failed(5, 100, "unavailable", "real retry")));
    assert_eq!(rows.len(), 3);
    let fourth = rows[2].id.clone();
    assert!(
        [first.as_str(), second.as_str(), third.as_str()]
            .iter()
            .all(|id| *id != fourth)
    );
    assert_record(&rows[0], &first, 2, (10, 20), 2, Superseded, Some(30));
    assert_record(&rows[1], &second, 3, (30, 30), 1, Recovered, Some(50));
    assert_record(&rows[2], &fourth, 5, (100, 100), 1, Open, None);
}
