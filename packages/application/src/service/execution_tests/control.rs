use super::*;

#[test]
fn native_control_wait_keeps_owner_responsive_and_rejection_retry_is_explicit() {
    let fixture = Fixture::new();
    let app = ApplicationService::open(Options {
        home_directory: fixture.0.join("app"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap();
    let view = ClientViewId("control-view".into());
    app.execute(
        view.clone(),
        Command::UpsertRuntimeWithExecution {
            runtime: crate::config::RuntimeInstance {
                enabled: true,
                id: "synthetic".into(),
                name: "Synthetic Claude".into(),
                type_id: crate::conversation::RuntimeKind::ClaudeCode,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    (
                        "binary".into(),
                        fixture.0.join("claude").to_string_lossy().into_owned(),
                    ),
                    (
                        "agentDir".into(),
                        fixture.0.join("native").to_string_lossy().into_owned(),
                    ),
                ]),
            },
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let Response::CreateConversation(created) = app
        .execute(
            view.clone(),
            Command::CreateConversation {
                runtime_id: "synthetic".into(),
                cwd: Some(fixture.0.to_string_lossy().into_owned()),
                temporary: false,
                project: None,
                selection: None,
            },
        )
        .unwrap()
    else {
        panic!("create response")
    };
    let id = created.snapshot.unwrap().conversation.id;
    app.execute(
        view.clone(),
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: "synthetic".into(),
            selection: None,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "synthetic input".into(),
                effort: None,
                permission_mode: None,
                attachments: Vec::new(),
            },
        },
    )
    .unwrap();

    let insert = request_later(
        &app,
        "control-view",
        Command::SteerTurn {
            submission_id: None,
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: Some("synthetic".into()),
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "synthetic insert".into(),
                effort: Some("xhigh".into()),
                permission_mode: Some("bypassPermissions".into()),
                attachments: Vec::new(),
            },
        },
    );
    fixture.wait("steer-entered");
    assert_read_before_release(&app);
    assert!(matches!(insert.try_recv(), Err(mpsc::TryRecvError::Empty)));
    let steer_wire = fixture.0.join("steer-wire");
    assert_eq!(
        fs::read_to_string(&steer_wire).unwrap(),
        "synthetic input\nbypassPermissions\n"
    );
    fs::write(fixture.0.join("release-steer"), []).unwrap();
    assert!(matches!(
        insert
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap(),
        Response::SteerTurn(_)
    ));
    fixture.wait("synthetic-insert");
    assert_eq!(
        fs::read_to_string(&steer_wire).unwrap(),
        "synthetic input\nbypassPermissions\nsynthetic insert\n"
    );

    let queue = |operation| Command::EditSendQueue {
        submission_id: None,
        runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        operation,
    };
    app.execute(
        view.clone(),
        queue(crate::SendQueueOperation::Add {
            source_runtime_id: "synthetic".into(),
            target_runtime_id: "synthetic".into(),
            selection: None,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: "synthetic queue insert".into(),
                effort: None,
                permission_mode: Some("acceptEdits".into()),
                attachments: Vec::new(),
            },
        }),
    )
    .unwrap();
    let pending = control_snapshot(&app, &id).follow_up.queue;
    assert_eq!(pending.len(), 1);
    app.execute(
        view.clone(),
        queue(crate::SendQueueOperation::Steer {
            id: pending[0].id.clone(),
            expected_revision: pending[0]
                .edit_context
                .as_ref()
                .map(|context| context.revision),
        }),
    )
    .unwrap();
    fixture.wait("synthetic-queue-insert");
    assert!(control_snapshot(&app, &id).follow_up.queue.is_empty());
    assert_eq!(
        fs::read_to_string(&steer_wire).unwrap(),
        "synthetic input\nbypassPermissions\nsynthetic insert\nacceptEdits\nsynthetic queue insert\n"
    );

    let cancel = || Command::Cancel {
        runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
    };
    let first = request_later(&app, "control-view", cancel());
    fixture.wait("entered-1");
    assert_read_before_release(&app);
    assert!(matches!(first.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release-1"), []).unwrap();
    let rejected = match first.recv_timeout(Duration::from_secs(3)).unwrap() {
        Err(error) => error,
        Ok(_) => panic!("synthetic rejection must reach the caller"),
    };
    assert_eq!(rejected.class(), FailureClass::Defect);
    let Response::ReadSnapshot(current) = app
        .execute(
            view.clone(),
            Command::ReadSnapshot {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("snapshot response")
    };
    assert!(
        current.snapshot.unwrap().actions.can_cancel,
        "an explicitly rejected cancellation must leave an explicit retry available"
    );

    let second = request_later(&app, "control-view", cancel());
    fixture.wait("entered-2");
    assert_read_before_release(&app);
    fs::write(fixture.0.join("release-2"), []).unwrap();
    let Response::Cancel(stopped) = second
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .unwrap()
    else {
        panic!("cancel response")
    };
    assert_eq!(
        stopped.snapshot.unwrap().run_state,
        crate::conversation::RunState::Stopping
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join("wire"))
            .unwrap()
            .lines()
            .count(),
        2,
        "only the two explicit user commands may write interrupt"
    );
    app.close(true).unwrap();
}

#[test]
fn gateway_stops_only_the_observed_active_turn() {
    let fixture = Fixture::codex_control("gateway-stop");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let deadline = Instant::now() + Duration::from_secs(3);
    let cancel = |turn_id: String| Command::CancelObservedTurn {
        runtime_id: "synthetic".into(),
        conversation_id: id.clone(),
        turn_id,
    };
    let checked_wire_stop = |target: String| {
        let request = serde_json::to_value(cancel(target.clone())).unwrap();
        let command: Command = serde_json::from_value(request).unwrap();
        assert!(
            matches!(&command, Command::CancelObservedTurn { turn_id, .. } if turn_id == &target)
        );
        command
    };
    // Decode the same wire request a remote client sends before exercising its target.
    checked_wire_stop("previous-turn".into());
    let observed = loop {
        let json = serde_json::to_value(control_snapshot(&app, &id)).unwrap();
        if let Some(target) = json["stopTarget"].as_str() {
            break target.to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "synthetic stop target was not visible"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    let failure = app
        .execute_checked(
            ClientViewId("session-share".into()),
            ExecutionContext::default(),
            cancel("previous-turn".into()),
        )
        .err()
        .expect("a stale turn cannot stop the active turn");
    assert_eq!(failure.class(), FailureClass::Stale);
    assert!(!fixture.0.join("entered-1").exists());
    let (tx, accepted) = mpsc::channel();
    let owner = app.clone();
    let command = checked_wire_stop(observed.clone());
    std::thread::spawn(move || {
        let _ = tx.send(
            owner
                .execute_checked(
                    ClientViewId("session-share".into()),
                    ExecutionContext::default(),
                    command,
                )
                .map(|reply| reply.response),
        );
    });
    fixture.wait("entered-1");
    fs::write(fixture.0.join("release-1"), []).unwrap();
    assert!(matches!(
        accepted.recv_timeout(Duration::from_secs(3)),
        Ok(Ok(Response::Cancel(_)))
    ));
    app.execute(
        ClientViewId("control-view".into()),
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            target_runtime_id: "synthetic".into(),
            selection: native_selection(),
            turn: control_turn("next turn"),
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let next = loop {
        let json = serde_json::to_value(control_snapshot(&app, &id)).unwrap();
        if let Some(target) = json["stopTarget"]
            .as_str()
            .filter(|target| *target != observed)
            && json["runState"] == "running"
        {
            break target.to_owned();
        }
        assert!(Instant::now() < deadline, "next turn was not visible");
        std::thread::sleep(Duration::from_millis(20));
    };
    let failure = app
        .execute_checked(
            ClientViewId("session-share".into()),
            ExecutionContext::default(),
            checked_wire_stop(observed),
        )
        .err()
        .expect("deferred stop cannot affect the next turn");
    assert_eq!(failure.class(), FailureClass::Stale);
    assert_eq!(failure.code, "stop_target_changed");
    assert_eq!(
        serde_json::to_value(control_snapshot(&app, &id)).unwrap()["stopTarget"],
        next
    );
    assert_eq!(
        fixture
            .wire()
            .iter()
            .filter(|row| row["method"] == "turn/interrupt")
            .map(|row| row["params"]["turnId"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["gateway-1"]
    );
    app.close(true).unwrap();
}
