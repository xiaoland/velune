use super::*;

#[test]
fn pi_edit_generic_branch_rejection_never_creates_a_fallback_copy() {
    let fixture = Fixture::new("branch", true);
    let service = fixture.open();
    let reply = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("entered-branch");
    assert_no_successors(&fixture, "branch");
    fs::write(fixture.0.join("release"), []).unwrap();
    assert!(reply.recv_timeout(Duration::from_secs(4)).unwrap().is_err());
    assert!(
        !fixture.0.join("fork-count").exists(),
        "generic rejection did not prove an unmodified source"
    );
    assert_no_successors(&fixture, "branch");
    close_after_cleanup(&service);
}

#[test]
fn pi_edit_safe_fallback_commits_same_logical_tail_before_model_ack_and_one_prompt() {
    let fixture = Fixture::new("fallback", false);
    let service = fixture.open();
    let original = fs::read(fixture.0.join("edit.jsonl")).unwrap();
    let original_history = fs::read(fixture.0.join("edit-history.json")).unwrap();
    let reply = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("entered-fallback-model");
    assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
    let links: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.0.join("app/conversation-links.json")).unwrap())
            .unwrap();
    assert_eq!(links["links"][0]["id"], fixture.id("edit"));
    assert_eq!(links["links"][0]["segments"].as_array().unwrap().len(), 2);
    assert!(
        fixture
            .requests("fork")
            .iter()
            .all(|request| request["message"] != "replacement")
    );
    fs::write(fixture.0.join("release-model"), []).unwrap();
    let Response::EditMessage(result) =
        reply.recv_timeout(Duration::from_secs(5)).unwrap().unwrap()
    else {
        panic!("fallback edit reply")
    };
    let final_view = result.snapshot.unwrap();
    assert_eq!(final_view.conversation.id, fixture.id("edit"));
    assert_eq!(
        final_view
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .count(),
        2,
        "fork prefix displayed twice"
    );
    assert!(
        final_view
            .messages
            .iter()
            .all(|message| !message.id.contains("edited-user")
                && !message.id.contains("future-reply"))
    );
    assert_eq!(
        fixture
            .requests("fork")
            .iter()
            .filter(|request| request["message"] == "replacement")
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join("fork-count")).unwrap(),
        "fork\n"
    );
    assert_eq!(fs::read(fixture.0.join("edit.jsonl")).unwrap(), original);
    assert_eq!(
        fs::read(fixture.0.join("edit-history.json")).unwrap(),
        original_history
    );
    close_after_cleanup(&service);
}

#[test]
fn ws_effect_edit_reports_the_created_copy_when_association_fails() {
    let fixture = Fixture::new("fallback-association-fail", false);
    let service = fixture.open();
    let reply = start_edit(&service, &fixture, "replacement".into());
    let result = reply.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        fixture.0.join("fork.jsonl").is_file(),
        "native copy must exist"
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join("fork-count")).unwrap(),
        "fork\n"
    );
    assert!(!fixture.0.join("app/conversation-links.json").exists());
    use velune_application_api::{
        ContinuationAssociation, ContinuationDispatch, ContinuationTarget,
    };
    let Ok(Response::EditMessage(result)) = result else {
        panic!("the native copy needs a receipt");
    };
    let receipt = result.continuation.expect("continuation receipt");
    assert_eq!(receipt.dispatch, ContinuationDispatch::NotAttempted);
    assert_eq!(
        receipt.target,
        ContinuationTarget::Imported {
            runtime_id: "pi".into(),
            native_conversation_id: fixture.id("fork"),
        }
    );
    let ContinuationAssociation::Pending {
        recovery_id: Some(recovery_id),
        ..
    } = receipt.association
    else {
        panic!("the pending association must be recoverable");
    };
    close_after_cleanup(&service);
    fs::remove_dir(crate::repository::commit_failure_path(
        &fixture.0.join("app/conversation-links.json"),
    ))
    .unwrap();
    let service = fixture.open();
    let recover = || {
        service.execute(
            ClientViewId("edit".into()),
            Command::RecoverContinuationAssociation {
                runtime_id: "pi".into(),
                conversation_id: fixture.id("edit"),
                recovery_id: recovery_id.clone(),
            },
        )
    };
    for _ in 0..2 {
        let Response::RecoverContinuationAssociation(committed) = recover().unwrap() else {
            panic!("association receipt");
        };
        assert_eq!(committed.association, ContinuationAssociation::Committed);
        assert_eq!(committed.dispatch, ContinuationDispatch::NotAttempted);
    }
    assert!(fixture.0.join("app/conversation-links.json").is_file());
    assert_eq!(
        fs::read_to_string(fixture.0.join("fork-count")).unwrap(),
        "fork\n"
    );
    assert!(
        fixture
            .requests("fork")
            .iter()
            .all(|request| request["message"] != "replacement")
    );
    close_after_cleanup(&service);
}

#[test]
fn ws_effect_edit_keeps_the_link_after_rejected_or_unknown_dispatch() {
    use velune_application_api::{ContinuationAssociation, ContinuationDispatch};
    for mode in ["fallback-prompt-reject", "fallback-prompt-eof"] {
        let fixture = Fixture::new(mode, false);
        let service = fixture.open();
        let reply = start_edit(&service, &fixture, "replacement".into());
        fixture.wait("entered-fallback-model");
        assert!(fixture.0.join("app/conversation-links.json").is_file());
        fs::write(fixture.0.join("release-model"), []).unwrap();
        let Response::EditMessage(result) =
            reply.recv_timeout(Duration::from_secs(5)).unwrap().unwrap()
        else {
            panic!("continuation receipt");
        };
        let receipt = result.continuation.expect("exact dispatch phase");
        assert_eq!(receipt.association, ContinuationAssociation::Committed);
        match (mode, receipt.dispatch) {
            ("fallback-prompt-reject", ContinuationDispatch::Rejected { .. })
            | ("fallback-prompt-eof", ContinuationDispatch::Unknown { .. }) => {}
            (_, dispatch) => panic!("unexpected dispatch {dispatch:?}"),
        }
        assert_eq!(
            fixture
                .requests("fork")
                .iter()
                .filter(|request| request["message"] == "replacement")
                .count(),
            1
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("fork-count")).unwrap(),
            "fork\n"
        );
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_edit_fork_failure_preserves_original_association_and_recovery_without_replay() {
    for mode in ["fallback-unknown", "fallback-sync-fail"] {
        let fixture = Fixture::new(mode, false);
        let service = fixture.open();
        let original = fs::read(fixture.0.join("edit.jsonl")).unwrap();
        let reply = start_edit(&service, &fixture, "replacement".into());
        let error = reply
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .err()
            .expect("fork failure");
        assert_eq!(error.class(), crate::FailureClass::OutcomeUnknown);
        assert!(error.message.contains("会话列表"));
        assert!(!error.message.contains('{'));
        assert!(!error.message.chars().any(char::is_control));
        let diagnostic = error.diagnostics.chain_json(&error.message);
        assert!(diagnostic.contains("synthetic"), "{diagnostic}");
        assert!(!fixture.0.join("app/conversation-links.json").exists());
        assert!(
            fixture.0.join("fork.jsonl").exists(),
            "recovery copy was deleted"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("fork-count")).unwrap(),
            "fork\n"
        );
        assert_eq!(fs::read(fixture.0.join("edit.jsonl")).unwrap(), original);
        assert!(
            fixture
                .requests("fork")
                .iter()
                .all(|request| request["message"] != "replacement")
        );
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_edit_fallback_source_switch_never_installs_or_replays_a_created_copy() {
    let fixture = Fixture::new("fallback-source", false);
    let service = fixture.open();
    let original = fs::read(fixture.0.join("edit.jsonl")).unwrap();
    let reply = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("entered-fork");
    let changed = fixture.0.join("changed-source");
    fs::create_dir(&changed).unwrap();
    later(
        &service,
        "configuration",
        Command::UpsertRuntime {
            runtime: crate::config::RuntimeInstance {
                enabled: true,
                id: "pi".into(),
                name: "Synthetic Pi".into(),
                type_id: crate::conversation::RuntimeKind::Pi,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    (
                        "binary".into(),
                        fixture.0.join("pi").to_string_lossy().into_owned(),
                    ),
                    (
                        "nodeBinary".into(),
                        fixture.0.join("node").to_string_lossy().into_owned(),
                    ),
                    ("agentDir".into(), changed.to_string_lossy().into_owned()),
                    ("sessionDir".into(), changed.to_string_lossy().into_owned()),
                ]),
            },
        },
    )
    .recv_timeout(Duration::from_secs(2))
    .unwrap()
    .unwrap();
    assert!(reply.recv_timeout(Duration::from_secs(4)).unwrap().is_err());
    fs::write(fixture.0.join("release-fork"), []).unwrap();
    assert!(fixture.0.join("fork.jsonl").exists());
    assert!(!fixture.0.join("app/conversation-links.json").exists());
    assert_eq!(
        fs::read_to_string(fixture.0.join("fork-count")).unwrap(),
        "fork\n"
    );
    assert_eq!(fs::read(fixture.0.join("edit.jsonl")).unwrap(), original);
    assert!(fixture.requests("fork").is_empty());
    close_after_cleanup(&service);
}

#[test]
fn ws_effect_keeps_the_accepted_pi_edit_running_when_unarchive_fails() {
    let fixture = Fixture::new("prompt-budget-model", false);
    let options = fixture.options();
    fs::create_dir_all(&options.home_directory).unwrap();
    {
        let (repository, _) = crate::repository::Repository::open(&options.home_directory).unwrap();
        repository
            .store_conversation_organization(&crate::config::ConversationOrganization {
                conversations: vec![crate::config::ConversationMarks {
                    conversation_id: fixture.id("edit"),
                    archived_at_unix_ms: Some(1),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
    }
    let service = fixture.open();
    let reply = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("entered-long-prompt");
    let obstruction = crate::repository::commit_failure_path(
        &options
            .home_directory
            .join("conversation-organization.json"),
    );
    fs::create_dir(&obstruction).unwrap();
    fs::write(fixture.0.join("release-preflight"), []).unwrap();
    let failure = reply
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .err()
        .expect("accepted edit must report its failed archive write");
    let current = snapshot(&service, fixture.id("edit"));
    fs::remove_dir(obstruction).unwrap();
    fs::write(fixture.0.join("release-native-end"), []).unwrap();

    assert_eq!(failure.code, "message_delivery_accepted");
    assert_eq!(failure.phase, "conversation_unarchive");
    assert_eq!(current.run_state, RunState::Running);
    assert_eq!(
        fixture
            .requests("edit")
            .iter()
            .filter(|r| r["message"] == "replacement")
            .count(),
        1,
    );
    close_after_cleanup(&service);
}

#[test]
fn pi_edit_authorized_digest_rejects_source_change_before_fork_first_read() {
    let fixture = Fixture::new("fallback-stale-before-read", false);
    let service = fixture.open();
    let reply = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("entered-fork-before-read");
    fs::write(
        fixture.0.join("edit.jsonl"),
        "externally changed after Verify",
    )
    .unwrap();
    fs::write(fixture.0.join("release-fork"), []).unwrap();
    let error = reply
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .err()
        .expect("stale authorization must reject before creation");
    assert_eq!(error.code, "fork_rejected");
    assert!(!fixture.0.join("fork.jsonl").exists());
    assert!(!fixture.0.join("fork-count").exists());
    assert!(!fixture.0.join("app/conversation-links.json").exists());
    assert_no_successors(&fixture, "branch");
    close_after_cleanup(&service);
}

#[test]
fn pi_edit_preparation_deadline_does_not_terminate_written_model_or_human_wait() {
    let fixture = Fixture::new("prompt-budget-form", false);
    let service = fixture.open();
    service
        .execute(
            ClientViewId("configuration".into()),
            Command::UpsertRuntimeWithExecution {
                runtime: crate::config::RuntimeInstance {
                    enabled: true,
                    id: "pi".into(),
                    name: "Synthetic Pi".into(),
                    type_id: crate::conversation::RuntimeKind::Pi,
                    gateway_id: "default".into(),
                    settings: BTreeMap::from([
                        (
                            "binary".into(),
                            fixture.0.join("pi").to_string_lossy().into_owned(),
                        ),
                        (
                            "nodeBinary".into(),
                            fixture.0.join("node").to_string_lossy().into_owned(),
                        ),
                        ("agentDir".into(), fixture.0.to_string_lossy().into_owned()),
                        (
                            "sessionDir".into(),
                            fixture.0.to_string_lossy().into_owned(),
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
    prepare_other(&service, &fixture);
    let reply = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("entered-long-prompt");
    let observed = Instant::now() + Duration::from_secs(2);
    loop {
        let before = snapshot(&service, fixture.id("edit"));
        if before.run_state == RunState::Running && !before.pending_interactions.is_empty() {
            break;
        }
        assert!(
            Instant::now() < observed,
            "helper model/human wait was not projected"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    other_session_progress(&service, &fixture);
    assert!(matches!(
        reply.recv_timeout(Duration::from_secs(31)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    let pid = fs::read_to_string(fixture.0.join("edit-pid")).unwrap();
    let alive = || {
        velune_process::command("/bin/kill")
            .args(["-0", pid.trim()])
            .status()
            .unwrap()
            .success()
    };
    assert!(alive(), "preparation timeout killed the Written execution");
    let home = PathBuf::from(fs::read_to_string(fixture.0.join("edit-home")).unwrap());
    assert!(
        home.starts_with(fixture.0.join("app/runtime-homes")) && home.is_dir(),
        "actual synthetic HOME not retained"
    );
    assert!(
        service
            .execute(
                ClientViewId("configuration".into()),
                Command::DeleteRuntime { id: "pi".into() }
            )
            .is_err(),
        "runtime/HOME lease released during native wait"
    );
    let wire = fixture.requests("edit");
    assert_eq!(
        wire.iter()
            .filter(|r| r["message"] == "replacement")
            .count(),
        1
    );
    assert!(
        wire.iter()
            .all(|r| r["type"] != "abort" && r["type"] != "clear_queue"),
        "preparation expiry dispatched cancellation wire"
    );
    assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release-preflight"), []).unwrap();
    let Response::EditMessage(result) =
        reply.recv_timeout(Duration::from_secs(5)).unwrap().unwrap()
    else {
        panic!("expected exact preflight acknowledgement")
    };
    assert_eq!(
        result.submission_receipt,
        Some(crate::SubmissionReceipt::Sending)
    );
    assert_eq!(
        result.snapshot.as_ref().unwrap().run_state,
        RunState::Running,
        "queued preflight acknowledgement is not a native turn-end fact"
    );
    assert!(
        alive(),
        "preflight ACK ended a still-running native execution"
    );

    assert_eq!(
        fixture
            .requests("edit")
            .iter()
            .filter(|r| r["message"] == "replacement")
            .count(),
        1
    );
    fs::write(fixture.0.join("release-native-end"), []).unwrap();
    fixture.wait("native-finished");
    let end = Instant::now() + Duration::from_secs(3);
    while snapshot(&service, fixture.id("edit")).run_state == RunState::Running {
        assert!(
            Instant::now() < end,
            "native lifecycle end did not settle the turn"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    close_after_cleanup(&service);
    assert!(
        !alive(),
        "authorized close left the exact synthetic child alive"
    );
}
