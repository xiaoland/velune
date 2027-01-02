use super::*;
use velune_application_api::Failure;

fn entry() -> Entry {
    Entry {
        id: "stop".into(),
        peer: "host".into(),
        pairing: ContactConfirmation::Confirmed {
            attempt_id: "pair".into(),
        },
        title: "session".into(),
        command: Command::CancelObservedTurn {
            runtime_id: "runtime".into(),
            conversation_id: "session".into(),
            turn_id: "old".into(),
        },
        request: Some(RequestId {
            incarnation: "first".into(),
            client: "sender".into(),
            sequence: 1,
        }),
        attempts: 1,
        phase: OutboxPhase::Delivering,
        detail: None,
    }
}

#[test]
fn outbox_transport_budget_never_reopens_an_unknown_or_rejected_request() {
    let store = DeviceStore::memory();
    let outbox = &store.outbox;
    outbox
        .update(&store, |v| {
            v.push(entry());
            Ok(())
        })
        .unwrap();
    for attempt in 1..=ATTEMPTS {
        outbox
            .update(&store, |v| {
                v[0].attempts = attempt;
                Ok(())
            })
            .unwrap();
        outbox
            .finish(&store, "stop", Outcome::transport(RemoteError::Timeout))
            .unwrap();
        let item = outbox.items().remove(0);
        assert_eq!(item.needs_attention, attempt == ATTEMPTS);
        assert!(!item.can_cancel);
    }
    assert_eq!(outbox.items()[0].phase, OutboxPhase::Uncertain);
    for (outcome, phase) in [
        (
            Outcome::transport(RemoteError::ServerRestarted),
            OutboxPhase::Uncertain,
        ),
        (
            Outcome::submission(FirstTurnOutcome::of_failure(Failure::new(
                velune_application_api::FailureClass::Stale,
                "turn changed",
            ))),
            OutboxPhase::Rejected,
        ),
    ] {
        outbox
            .update(&store, |v| {
                v[0] = entry();
                Ok(())
            })
            .unwrap();
        outbox.finish(&store, "stop", outcome).unwrap();
        assert_eq!(outbox.items()[0].phase, phase);
    }
}

#[test]
fn outbox_restart_keeps_the_bound_request_and_last_attempt_is_not_reissued() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("device");
    let store = DeviceStore::open(&path).unwrap();
    store
        .outbox
        .update(&store, |v| {
            v.push(entry());
            Ok(())
        })
        .unwrap();
    let reopened = Outbox::open(Some(&path));
    assert_eq!(reopened.items()[0].phase, OutboxPhase::Retrying);
    assert_eq!(
        reopened.read(|v| v[0].request.clone()).unwrap(),
        entry().request
    );
    store
        .outbox
        .update(&store, |v| {
            v[0].attempts = ATTEMPTS;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        Outbox::open(Some(&path)).items()[0].phase,
        OutboxPhase::Uncertain
    );
}
