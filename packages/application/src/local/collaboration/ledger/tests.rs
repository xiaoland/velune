use super::*;

#[test]
fn receipts_and_indeterminate_admissions_survive_reopening() {
    let home = velune_test_support::TempRoot::new("mcp-ledger");
    let mut ledger = Ledger::open(&home).unwrap();
    let token = ledger.token("caller", "target").unwrap();
    let keys = vec![key("key", "one").unwrap(), key("token", &token).unwrap()];
    let admission = ledger
        .admit("caller", &keys, &[1], Some((&token, "target")))
        .unwrap();
    assert!(matches!(admission, Admission::New));
    ledger
        .settle("caller", &keys, &Ok(json!({"turn_id":"first"})))
        .unwrap();
    let lost = vec![key("key", "lost").unwrap()];
    assert!(matches!(
        ledger.admit("caller", &lost, &[2], None).unwrap(),
        Admission::New
    ));
    ledger
        .begin_turn(NewTurn {
            id: "first",
            conversation: "conversation",
            principal: "caller",
            notify: false,
            wake_conversation: None,
            first_turn_runtime: None,
            state: "accepted",
        })
        .unwrap();
    ledger.claim_answer("first", "question", &[3]).unwrap();
    drop(ledger);

    let mut reopened = Ledger::open(&home).unwrap();
    assert!(
        matches!(reopened.admit("caller", &keys, &[1], None).unwrap(),
            Admission::Prior(Ok(receipt)) if receipt["turn_id"] == "first")
    );
    assert!(matches!(reopened.admit("caller", &keys, &[4], None),
            Err(error) if error.code == Code::IdempotencyConflict));
    assert!(
        matches!(reopened.admit("caller", &lost, &[2], None).unwrap(),
            Admission::Prior(Err(error)) if error.code == Code::OutcomeUnknown)
    );
    assert_eq!(reopened.turn("first").unwrap().state, "failed");
    assert_eq!(
        reopened.answer("first", "question").unwrap().unwrap().1,
        "outcome_unknown"
    );
    assert!(matches!(
        reopened.admit("someone-else", &lost, &[1], None).unwrap(),
        Admission::New
    ));
}

#[test]
fn inbox_tracks_watchers_replay_and_terminal_revisions() {
    let home = velune_test_support::TempRoot::new("mcp-events");
    let ledger = Ledger::open(&home).unwrap();
    ledger
        .begin_turn(NewTurn {
            id: "turn",
            conversation: "shared",
            principal: "initial",
            notify: true,
            wake_conversation: Some("a"),
            first_turn_runtime: None,
            state: "accepted",
        })
        .unwrap();
    assert!(
        ledger
            .record("turn", Fact::Input("question", Recipient::Initiator))
            .unwrap()
    );
    assert!(
        !ledger
            .record("turn", Fact::Input("question", Recipient::Human))
            .unwrap()
    );
    let record = ledger.turn("turn").unwrap();
    assert_eq!(
        ledger.watch("late", &record, "turn", true, None).unwrap(),
        0
    );
    assert_eq!(
        ledger.watch("late", &record, "turn", true, None).unwrap(),
        0
    );
    ledger
        .watch("initial", &record, "turn", false, None)
        .unwrap();
    assert!(
        ledger
            .record(
                "turn",
                Fact::Finished(TerminalState::Completed, &["private result id".into()])
            )
            .unwrap()
    );
    assert!(
        !ledger
            .record("turn", Fact::Finished(TerminalState::Completed, &[]))
            .unwrap()
    );

    let initial = ledger
        .inbox("initial", &Scope::Device, "host", 0, 20)
        .unwrap();
    assert_eq!(initial.events.len(), 1);
    let first = ledger.inbox("late", &Scope::Device, "host", 0, 1).unwrap();
    assert!(first.has_more && !first.gap);
    assert_eq!(first.events, initial.events);
    let next = first.next_cursor.parse().unwrap();
    let last = ledger
        .inbox("late", &Scope::Device, "host", next, 1)
        .unwrap();
    assert!(!last.has_more);
    assert_eq!(last.events[0].revision, 2);
    assert!(
        !serde_json::to_string(&last)
            .unwrap()
            .contains("private result id")
    );
    assert!(
        ledger
            .inbox("stranger", &Scope::Device, "host", 0, 20)
            .unwrap()
            .events
            .is_empty()
    );
    assert!(
        ledger
            .inbox("late", &Scope::Sessions(Default::default()), "host", 0, 20)
            .unwrap()
            .events
            .is_empty()
    );
    drop(ledger);
    let ledger = Ledger::open(&home).unwrap();
    assert_eq!(
        ledger
            .inbox("late", &Scope::Device, "host", next, 1)
            .unwrap(),
        last
    );
    let subscriptions: usize = ledger
        .0
        .query_row("SELECT count(*) FROM mcp_subscriptions", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(subscriptions, 2);
}

#[test]
fn inbox_reports_only_authorized_gaps_and_deduplicates_after_pruning() {
    let home = velune_test_support::TempRoot::new("mcp-event-gap");
    let ledger = Ledger::open(&home).unwrap();
    ledger
        .begin_turn(NewTurn {
            id: "turn",
            conversation: "shared",
            principal: "caller",
            notify: true,
            wake_conversation: None,
            first_turn_runtime: None,
            state: "accepted",
        })
        .unwrap();
    ledger
        .record("turn", Fact::Input("first", Recipient::Human))
        .unwrap();
    ledger
        .0
        .execute(
            "UPDATE sqlite_sequence SET seq = ?1 WHERE name = 'mcp_events'",
            [RETAINED_EVENTS],
        )
        .unwrap();
    ledger
        .record("turn", Fact::Finished(TerminalState::Cancelled, &[]))
        .unwrap();
    assert!(
        !ledger
            .record("turn", Fact::Input("first", Recipient::Human))
            .unwrap()
    );
    let page = ledger
        .inbox("caller", &Scope::Device, "host", 0, 10)
        .unwrap();
    assert!(page.gap);
    assert_eq!(page.earliest_cursor.as_deref(), Some("1"));
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].sequence, RETAINED_EVENTS + 1);
    let selected = Scope::Sessions(
        [(
            "other".into(),
            velune_mcp::SessionAccess {
                read: true,
                send: true,
                stop: true,
            },
        )]
        .into(),
    );
    let hidden = ledger.inbox("caller", &selected, "host", 0, 10).unwrap();
    assert!(!hidden.gap);
    assert!(hidden.events.is_empty());
    let record = ledger.turn("turn").unwrap();
    ledger.watch("late", &record, "turn", true, None).unwrap();
    assert_eq!(
        ledger.inbox("late", &Scope::Device, "host", 0, 10).unwrap(),
        page
    );
}

#[test]
fn reading_or_answering_a_question_suppresses_wake_without_removing_replay() {
    let home = velune_test_support::TempRoot::new("mcp-wake-ack");
    let ledger = Ledger::open(&home).unwrap();
    ledger
        .begin_turn(NewTurn {
            id: "turn",
            conversation: "b",
            principal: "local:a",
            notify: true,
            wake_conversation: Some("a"),
            first_turn_runtime: None,
            state: "accepted",
        })
        .unwrap();
    for id in ["read-first", "answer-first"] {
        ledger
            .record("turn", Fact::Input(id, Recipient::Initiator))
            .unwrap();
    }
    assert_eq!(ledger.wake_events("host", "local:a", "a").unwrap().len(), 2);
    let first = ledger
        .inbox("local:a", &Scope::Device, "host", 0, 1)
        .unwrap();
    assert_eq!(ledger.wake_events("host", "local:a", "a").unwrap().len(), 1);
    ledger.claim_answer("turn", "answer-first", &[7]).unwrap();
    assert!(
        ledger
            .wake_events("host", "local:a", "a")
            .unwrap()
            .is_empty()
    );
    ledger
        .settle_answer("turn", "answer-first", Some("answered"))
        .unwrap();
    assert!(
        ledger
            .wake_events("host", "local:a", "a")
            .unwrap()
            .is_empty()
    );
    let replay = ledger
        .inbox("local:a", &Scope::Device, "host", 0, 20)
        .unwrap();
    assert_eq!(replay.events.len(), 2);
    assert_eq!(replay.events[0], first.events[0]);
}

#[test]
fn missing_resume_receipt_after_crash_does_not_dispatch_a_second_successor() {
    let home = velune_test_support::TempRoot::new("resume-crash");
    let db = Ledger::open(&home).unwrap();
    db.begin_turn(NewTurn {
        id: "a",
        conversation: "room",
        principal: "caller",
        notify: true,
        wake_conversation: None,
        first_turn_runtime: None,
        state: "accepted",
    })
    .unwrap();
    let plan = ResumePlan {
        due: 20,
        runtime: "r".into(),
        target: vec![1],
        head: vec![2],
    };
    db.record(
        "a",
        Fact::Failed {
            plan: Some(&plan),
            messages: &["msg".into()],
            error: None,
            diagnostics: &[],
        },
    )
    .unwrap();
    assert!(!db.claim_resume("a", "early", 19).unwrap());
    assert!(db.claim_resume("a", "b", 20).unwrap());
    drop(db);
    let db = Ledger::open(&home).unwrap();
    assert!(db.next_resume().unwrap().is_none());
    assert!(!db.claim_resume("a", "c", 21).unwrap());
    assert_eq!(db.turn("b").unwrap().state, "failed");
    assert_eq!(
        db.resume_status("a").unwrap().unwrap().2.as_deref(),
        Some("b")
    );
}

#[test]
fn observer_expiry_and_cancellation_do_not_remove_the_underlying_turn() {
    let home = velune_test_support::TempRoot::new("tracking-expiry");
    let db = Ledger::open(&home).unwrap();
    db.begin_turn(NewTurn {
        id: "active",
        conversation: "conversation",
        principal: "owner",
        notify: false,
        wake_conversation: None,
        first_turn_runtime: None,
        state: "accepted",
    })
    .unwrap();
    let mut task = db.observe("caller", "active", false, 1).unwrap();
    let form = db.observe("owner", "active", true, 2).unwrap();
    assert!(db.observer("caller", &task.id, true, 3).is_err());
    assert!(db.observer("owner", &form.id, false, 3).is_err());
    assert!(db.observer("owner", &task.id, false, 3).is_err());
    task.status = "cancelled".into();
    db.save_observer(&task).unwrap();
    let expiry = 1 + Observer::TTL_MS;
    assert_eq!(
        db.observer("caller", &task.id, false, expiry - 1)
            .unwrap()
            .status,
        "cancelled"
    );
    assert!(db.observer("caller", &task.id, false, expiry).is_err());
    db.expire_observers(expiry).unwrap();
    assert!(db.observer("owner", &form.id, true, expiry).is_ok());
    assert_eq!(db.turn("active").unwrap().state, "accepted");
}
