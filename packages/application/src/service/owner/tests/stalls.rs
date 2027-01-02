use super::*;
use requests::test_request;

#[test]
fn owner_stalls_eval_slow_lookup_does_not_delay_light_command() {
    let root = TempRoot::new("owner-stalls-lookup");
    let fixture = SyntheticClaude::new(&root);
    fixture.write_history(0, 1);
    let app = fixture.open(&root);
    let view = ClientViewId("slow-lookup".into());
    upsert(&app, &view, &root, &fixture, "owner-stalls-slow");
    let (entered, ready) = mpsc::channel();
    *crate::local::list_refresh::SLOW_LOOKUP.lock().unwrap() = Some(entered);
    let (request, lookup) = test_request(
        &app,
        view,
        Command::FindConversation {
            conversation_id: format!("owner-stalls-slow:{}", synthetic_id(0)),
        },
    );
    app.sender.send(Job::Execute(request)).unwrap();
    ready.recv_timeout(Duration::from_secs(10)).unwrap();
    let started = Instant::now();
    let result = app.execute(
        ClientViewId("independent".into()),
        Command::ReadComposerOwner,
    );
    let elapsed = started.elapsed();
    assert!(matches!(result.unwrap(), Response::ReadComposerOwner(_)));
    let found = lookup
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert!(matches!(
        found.response,
        Response::FindConversation(Some(_))
    ));
    app.close(false).unwrap();
    eprintln!(
        "owner_stalls_eval slow_source_ms=2000 light_command_ms={:.3}",
        elapsed.as_secs_f64() * 1000.0
    );
    assert!(
        elapsed < Duration::from_millis(50),
        "light command waited {elapsed:?}"
    );
}

fn upsert(
    app: &crate::service::ApplicationService,
    view: &ClientViewId,
    root: &TempRoot,
    fixture: &SyntheticClaude,
    runtime: &str,
) {
    app.execute(
        view.clone(),
        Command::UpsertRuntimeWithExecution {
            runtime: serde_json::from_value(serde_json::json!({
                "id": runtime, "name": "Slow fixture", "enabled": true,
                "typeId": "claude-code-2.1", "gatewayId": "default",
                "settings": { "binary": fixture.binary, "agentDir": fixture.agent },
            }))
            .unwrap(),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: root.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
}

#[test]
fn owner_stalls_eval_consecutive_cold_timeouts() {
    use crate::local::conversation_history::{STALL_TIMEOUT_ATTEMPTS, STALL_TIMEOUT_ENABLED};
    use std::sync::atomic::Ordering;
    use velune_telemetry::{
        ClientTelemetry, ProblemActivity, ProblemEvent, ProblemStatus, TelemetryIdentity,
    };
    let root = TempRoot::new("owner-stalls-timeout");
    let fixture = SyntheticClaude::new(&root);
    fixture.write_history(0, 1);
    let app = fixture.open(&root);
    let view = ClientViewId("timeout-reader".into());
    let runtime_id = "owner-stalls-timeout";
    upsert(&app, &view, &root, &fixture, runtime_id);
    STALL_TIMEOUT_ATTEMPTS.store(0, Ordering::Relaxed);
    STALL_TIMEOUT_ENABLED.store(true, Ordering::Relaxed);
    let mut failures = Vec::new();
    let id = format!("{runtime_id}:{}", synthetic_id(0));
    for _ in 0..100 {
        let error = app
            .execute(
                view.clone(),
                Command::ReadSnapshotUpdate {
                    runtime_id: runtime_id.into(),
                    conversation_id: id.clone(),
                    since: crate::TranscriptCursor {
                        generation: 0,
                        sequence: 0,
                    },
                },
            )
            .err()
            .expect("synthetic timeout must be returned");
        assert_eq!(error.code, "timeout");
        failures.push(error);
    }
    let attempts = STALL_TIMEOUT_ATTEMPTS.load(Ordering::Relaxed);
    STALL_TIMEOUT_ENABLED.store(false, Ordering::Relaxed);
    assert_eq!(attempts, 1);
    let telemetry = ClientTelemetry::open(
        &root.join("test-telemetry"),
        TelemetryIdentity::new("test", "0.1").unwrap(),
        true,
        None,
    )
    .unwrap();
    let scope = "owner-stalls";
    let activity = ProblemActivity {
        id: format!("poll:{runtime_id}:{id}"),
        operation: velune_application_api::LocalizedText::plain("读取会话活动"),
        subject: "Synthetic history".into(),
        conversation_id: Some(id.clone()),
        peer_id: None,
    };
    let mut record_id = None;
    for (time, failure) in failures.into_iter().enumerate() {
        let attempt = telemetry.begin_problem_attempt(scope).unwrap();
        let snapshot = telemetry
            .apply_problem_event(
                scope,
                ProblemEvent::Failed {
                    activity: activity.clone(),
                    attempt,
                    failure: failure.into_details(),
                    occurred_at_unix_ms: time as i64 + 1,
                    operation_id: None,
                    user_facing: None,
                },
            )
            .unwrap();
        assert_eq!(snapshot.records.len(), 1);
        let record = &snapshot.records[0];
        assert_eq!(record.status, ProblemStatus::Open);
        assert_eq!(record.occurrences, time as u64 + 1);
        assert_eq!(
            *record_id.get_or_insert_with(|| record.id.clone()),
            record.id
        );
    }
    std::thread::sleep(Duration::from_secs(2));
    let recovered = app
        .execute(
            view,
            Command::ReadSnapshotUpdate {
                runtime_id: runtime_id.into(),
                conversation_id: id,
                since: crate::TranscriptCursor {
                    generation: 0,
                    sequence: 0,
                },
            },
        )
        .unwrap();
    assert!(matches!(recovered, Response::ReadSnapshotUpdate(_)));
    let through_attempt = telemetry.begin_problem_attempt(scope).unwrap();
    let snapshot = telemetry
        .apply_problem_event(
            scope,
            ProblemEvent::Recovered {
                activity_id: activity.id,
                through_attempt,
                occurred_at_unix_ms: 101,
            },
        )
        .unwrap();
    assert_eq!(snapshot.records.len(), 1);
    assert_eq!(snapshot.records[0].status, ProblemStatus::Recovered);
    app.close(false).unwrap();
    eprintln!(
        "owner_stalls_eval cold_requests=100 helper_attempts={attempts} problem_records=1 recovered=1"
    );
}
