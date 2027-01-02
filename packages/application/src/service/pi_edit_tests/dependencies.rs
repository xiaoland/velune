use super::*;

#[test]
fn pi_edit_dependency_gates_keep_other_session_read_reply_cancel_progressing() {
    for phase in ["branch", "snapshot", "model"] {
        let fixture = Fixture::new(phase, false);
        let service = fixture.open();
        prepare_other(&service, &fixture);
        let reply = start_edit(&service, &fixture, "replacement".into());
        fixture.wait(&format!("entered-{phase}"));
        assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert_no_successors(&fixture, phase);
        other_session_progress(&service, &fixture);
        fs::write(fixture.0.join("release"), []).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let view = snapshot(&service, fixture.id("edit"));
            if view.run_state == RunState::Running {
                assert!(
                    view.messages
                        .iter()
                        .all(|message| !message.id.contains("edited-user")
                            && !message.id.contains("future-reply")),
                    "intermediate Running snapshot contains abandoned native messages"
                );
            }
            if view.messages.iter().any(|message| {
                message.role == MessageRole::User && message.id.contains("replacement")
            }) {
                break;
            }
            assert!(Instant::now() < end, "native replacement echo not observed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(
            reply.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(),
            Response::EditMessage(_)
        ));
        let replacement = fixture
            .requests("edit")
            .into_iter()
            .filter(|r| r["type"] == "prompt" && r["message"] == "replacement")
            .count();
        assert_eq!(replacement, 1);
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_edit_snapshot_and_model_rejection_report_partial_without_default_prompt() {
    for phase in ["snapshot", "model"] {
        let fixture = Fixture::new(phase, true);
        let service = fixture.open();
        prepare_other(&service, &fixture);
        let reply = start_edit(&service, &fixture, "replacement".into());
        fixture.wait(&format!("entered-{phase}"));
        assert_no_successors(&fixture, phase);
        other_session_progress(&service, &fixture);
        fs::write(fixture.0.join("release"), []).unwrap();
        let error = reply
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .err()
            .expect("partial failure");
        assert!(
            error.message.contains("尚未发送替换内容"),
            "{}",
            error.message
        );
        assert_no_successors(&fixture, phase);
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_edit_blocked_writer_is_not_native_acceptance_and_cancel_does_not_replay() {
    let fixture = Fixture::new("writer", false);
    let service = fixture.open();
    let reply = start_edit(&service, &fixture, "x".repeat(1024 * 1024));
    fixture.wait("entered-writer");
    assert!(matches!(
        reply.recv_timeout(Duration::from_millis(150)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    later(
        &service,
        "observer",
        Command::ReadRuntimeHomeDirectory {
            runtime_id: "pi".into(),
        },
    )
    .recv_timeout(Duration::from_secs(2))
    .unwrap()
    .unwrap();
    let cancel = later(
        &service,
        "edit",
        Command::Cancel {
            runtime_id: "pi".into(),
            conversation_id: fixture.id("edit"),
        },
    );
    assert!(
        matches!(
            cancel.recv_timeout(Duration::from_millis(150)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ),
        "reserved admission is not a native stop ACK through a blocked pipe"
    );
    assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
    fs::write(fixture.0.join("release"), []).unwrap();
    fixture.wait("writer-abort-read");
    assert_eq!(
        cancel
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .err()
            .expect("missing native Abort ACK")
            .code,
        "runtime_operation_indeterminate"
    );
    assert_eq!(
        reply
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .err()
            .expect("missing native preflight ACK")
            .code,
        "runtime_operation_indeterminate"
    );
    assert!(fixture.0.join("writer-prompt-read").exists());
    assert_eq!(
        fixture
            .requests("edit")
            .iter()
            .filter(|request| request["type"] == "abort")
            .count(),
        1
    );
    close_after_cleanup(&service);
}

#[test]
fn pi_edit_source_switch_fences_late_branch_and_never_dispatches_old_replacement() {
    let fixture = Fixture::new("branch", false);
    let service = fixture.open();
    let reply = start_edit(&service, &fixture, "replacement".into());
    fixture.wait("entered-branch");
    assert_no_successors(&fixture, "branch");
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
    let error = reply
        .recv_timeout(Duration::from_secs(4))
        .unwrap()
        .err()
        .expect("old-source edit must end");
    let diagnostic = error.diagnostics.chain_json(&error.message);
    assert!(
        diagnostic.contains("来源") || diagnostic.contains("配置"),
        "{diagnostic}"
    );
    assert_eq!(error.class(), crate::FailureClass::OutcomeUnknown);
    assert!(!error.message.chars().any(char::is_control));
    fs::write(fixture.0.join("release"), []).unwrap();
    assert_no_successors(&fixture, "branch");
    close_after_cleanup(&service);
}

#[test]
fn pi_delete_waits_for_source_confirmation_without_prompt_or_owner_wait() {
    for truncate in [false, true] {
        let fixture = Fixture::new("source", false);
        let service = fixture.open();
        prepare_other(&service, &fixture);
        let view = snapshot(&service, fixture.id("edit"));
        let choice = view
            .follow_up
            .editable
            .iter()
            .find(|item| item.message_id.contains("edited-user"))
            .unwrap();
        let reply = later(
            &service,
            "delete",
            Command::DeleteUserMessage {
                runtime_id: "pi".into(),
                conversation_id: fixture.id("edit"),
                message_id: choice.message_id.clone(),
                truncate,
                expected_revision: choice.revision.clone().unwrap(),
            },
        );
        fixture.wait("entered-source");
        assert!(matches!(reply.try_recv(), Err(mpsc::TryRecvError::Empty)));
        assert!(!fixture.0.join("deleted").exists());
        other_session_progress(&service, &fixture);
        fs::write(fixture.0.join("release"), []).unwrap();
        let Response::DeleteUserMessage(result) =
            reply.recv_timeout(Duration::from_secs(5)).unwrap().unwrap()
        else {
            panic!("delete reply")
        };
        let fresh = result.snapshot.unwrap();
        assert!(
            fresh
                .messages
                .iter()
                .all(|message| !message.id.contains("edited-user"))
        );
        assert_eq!(
            fresh
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::Assistant)
                .count(),
            if truncate { 1 } else { 2 }
        );
        assert!(fixture.requests("edit").iter().all(|request| {
            request["type"] != "set_model"
                && request["message"]
                    .as_str()
                    .is_none_or(|text| text.starts_with('/'))
        }));
        close_after_cleanup(&service);
    }
}

#[test]
fn pi_failed_cancel_keeps_real_child_and_home_until_bounded_cleanup_capacity_returns() {
    let fixtures = [
        Fixture::new("healthy", false),
        Fixture::new("healthy", false),
        Fixture::new("healthy", false),
    ];
    let cleanup = crate::cleanup_fixture::CleanupFixture::default();
    let _trace = cleanup.observe();
    let service = fixtures[0].open();
    let mut ids = Vec::new();
    let mut gates = Vec::new();
    for (index, fixture) in fixtures.iter().enumerate() {
        let runtime_id = format!("cleanup-pi-{index}");
        service
            .execute(
                ClientViewId("configuration".into()),
                Command::UpsertRuntimeWithExecution {
                    runtime: crate::config::RuntimeInstance {
                        enabled: true,
                        id: runtime_id.clone(),
                        name: "Synthetic cleanup Pi".into(),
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
        let id = format!("{runtime_id}:{}", fixture.0.join("edit.jsonl").display());
        service
            .execute(
                ClientViewId("cleanup".into()),
                Command::ReadSnapshot {
                    runtime_id: runtime_id.clone(),
                    conversation_id: id.clone(),
                },
            )
            .unwrap();
        let gate = cleanup.hold();
        let _ = service.execute(
            ClientViewId("cleanup".into()),
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: runtime_id.clone(),
                conversation_id: id.clone(),
                target_runtime_id: runtime_id.clone(),
                selection: None,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "synthetic fail connection".into(),
                    attachments: vec![],
                    effort: None,
                    permission_mode: None,
                },
            },
        );
        fixture.wait("failed-emitted");
        if index < 2 {
            gate.0.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        ids.push((runtime_id, id));
        gates.push(gate);
    }
    assert!(
        matches!(gates[2].0.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "cleanup exceeded per-location bound"
    );
    let third = &fixtures[2];
    let pid = fs::read_to_string(third.0.join("edit-pid")).unwrap();
    let alive = || {
        velune_process::command("/bin/kill")
            .args(["-0", pid.trim()])
            .status()
            .unwrap()
            .success()
    };
    assert!(alive(), "polling a failure must not reap the actual child");
    let home = PathBuf::from(fs::read_to_string(third.0.join("edit-home")).unwrap());
    assert!(home.is_dir());
    let before = third.requests("edit").len();
    let cancel = later(
        &service,
        "cleanup",
        Command::Cancel {
            runtime_id: ids[2].0.clone(),
            conversation_id: ids[2].1.clone(),
        },
    )
    .recv_timeout(Duration::from_secs(2))
    .unwrap();
    assert!(
        cancel.is_err(),
        "failed cancel must not invent native acceptance"
    );
    assert_eq!(
        third.requests("edit").len(),
        before,
        "failed cancel dispatched new wire"
    );
    assert!(
        service
            .execute(
                ClientViewId("configuration".into()),
                Command::DeleteRuntime {
                    id: ids[2].0.clone()
                }
            )
            .is_err(),
        "real child/HOME lease released while cleanup capacity was full"
    );
    prepare_other(&service, &fixtures[0]);
    other_session_progress(&service, &fixtures[0]);
    gates[0].1.send(()).unwrap();
    gates[2]
        .0
        .recv_timeout(Duration::from_secs(3))
        .expect("cleanup did not retry after capacity returned");
    assert!(alive(), "cleanup gate still owns actual child");
    gates[2].1.send(()).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while alive() {
        assert!(
            Instant::now() < end,
            "cleanup did not kill/reap its exact child"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        if service
            .execute(
                ClientViewId("configuration".into()),
                Command::DeleteRuntime {
                    id: ids[2].0.clone(),
                },
            )
            .is_ok()
        {
            break;
        }
        assert!(
            Instant::now() < end,
            "completed Pi cleanup did not release runtime lease"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    gates[1].1.send(()).unwrap();
    close_after_cleanup(&service);
}

#[test]
fn historical_mutations_reject_missing_and_malformed_revisions_before_native_io() {
    let fixture = Fixture::new("unblocked", false);
    let service = fixture.open();
    let conversation_id = fixture.id("edit");
    let view = snapshot(&service, conversation_id.clone());
    let choice = view
        .follow_up
        .editable
        .iter()
        .find(|item| item.message_id.contains("edited-user"))
        .unwrap();
    let original = fs::read(fixture.0.join("edit-history.json")).unwrap();
    let edit = |expected_revision: Option<String>| Command::EditMessage {
        submission_id: None,
        runtime_id: "pi".into(),
        conversation_id: conversation_id.clone(),
        message_id: choice.message_id.clone(),
        placement: EditPlacement::InPlace,
        target_runtime_id: None,
        expected_revision,
        selection: None,
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            text: "replacement".into(),
            attachments: vec![],
            effort: None,
            permission_mode: None,
        },
    };
    let delete = |expected_revision: String| Command::DeleteUserMessage {
        runtime_id: "pi".into(),
        conversation_id: conversation_id.clone(),
        message_id: choice.message_id.clone(),
        truncate: false,
        expected_revision,
    };
    let execute = |command| service.execute(ClientViewId("edit".into()), command);
    let mut old_wire = serde_json::to_value(edit(None)).unwrap();
    old_wire["parameters"]
        .as_object_mut()
        .unwrap()
        .remove("expected_revision");
    let missing_revision = execute(serde_json::from_value(old_wire).unwrap())
        .err()
        .expect("request without an expected revision must be rejected");
    assert_eq!(missing_revision.class(), FailureClass::Defect);

    for malformed in ["bogus:", "999999:", "1::not-a-digest"] {
        for command in [edit(Some(malformed.into())), delete(malformed.into())] {
            let failure = execute(command)
                .err()
                .expect("malformed revisions must be rejected");
            assert_eq!(failure.class(), FailureClass::Stale);
            assert_eq!(failure.code, "edit_history_changed");
            assert_eq!(failure.phase, "edit_baseline");
        }
    }
    assert_eq!(
        fs::read(fixture.0.join("edit-history.json")).unwrap(),
        original
    );
    assert!(!fixture.0.join("edit-wire").exists());
    assert!(!fixture.0.join("fork-count").exists());
    assert!(!fixture.0.join("delete-count").exists());

    let Response::DeleteUserMessage(result) =
        execute(delete(choice.revision.clone().unwrap())).unwrap()
    else {
        panic!("expected a delete response");
    };
    assert!(
        result
            .snapshot
            .unwrap()
            .messages
            .iter()
            .all(|message| message.id != choice.message_id)
    );
    close_after_cleanup(&service);
}
