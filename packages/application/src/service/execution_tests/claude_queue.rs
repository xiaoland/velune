use super::*;

#[test]
fn claude_queue_applies_live_settings_and_relaunches_only_after_tasks_stop() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("catalog-efforts"), []).unwrap();
    let binary = fixture.0.join("claude");
    let script = fs::read_to_string(&binary)
        .unwrap()
        .replace("2.1.286", "2.1.327");
    fs::write(&binary, script).unwrap();
    let app = open_control_service(&fixture);
    let view = ClientViewId("control-view".into());
    let runtime = claude_queue_runtime(&fixture);
    let save = |runtime| {
        app.execute(
            view.clone(),
            Command::UpsertRuntimeWithExecution {
                runtime,
                execution: crate::RuntimeExecution {
                    home: crate::RuntimeHome::Managed { remote_root: None },
                    ..Default::default()
                },
            },
        )
        .unwrap()
    };
    save(runtime.clone());
    let relaunch_model = configure_relaunch_target(&app, &view);
    let Response::CreateConversation(created) = app
        .execute(
            view.clone(),
            Command::CreateConversation {
                runtime_id: "synthetic".into(),
                cwd: Some(fixture.0.display().to_string()),
                temporary: false,
                project: None,
                selection: None,
            },
        )
        .unwrap()
    else {
        panic!("create response");
    };
    let id = created.snapshot.unwrap().conversation.id;
    let send = |selection, turn| {
        let Response::SendTurn(result) = app
            .execute(
                view.clone(),
                Command::SendTurn {
                    submission_id: None,
                    source_runtime_id: "synthetic".into(),
                    conversation_id: id.clone(),
                    target_runtime_id: "synthetic".into(),
                    selection,
                    turn,
                },
            )
            .unwrap()
        else {
            panic!("send response");
        };
        result
    };
    let wait_idle_with_work = || {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let snapshot = control_snapshot(&app, &id);
            if snapshot.run_state == crate::conversation::RunState::Idle
                && snapshot.follow_up.can_stop_sub_agents
                && snapshot.follow_up.queue.is_empty()
            {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "background work did not hold an idle child"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let first = send(
        None,
        crate::ComposedTurn {
            ignore_daily_limit: false,
            effort: Some("low".into()),
            permission_mode: Some("manual".into()),
            ..control_turn("start background work")
        },
    );
    assert_eq!(
        first.submission_receipt,
        Some(crate::SubmissionReceipt::Sending)
    );
    wait_idle_with_work();
    let continued = std::thread::scope(|scope| {
        let pending = scope.spawn(|| send(None, control_turn("same settings follow-up")));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !fixture.0.join("composed-queued").exists() {
            assert!(
                Instant::now() < deadline,
                "Claude did not queue the composed input"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // Claude's own `queued` receipt settles the send; the row stays "written" until it starts.
        let continued = pending.join().unwrap();
        assert!(control_snapshot(&app, &id).messages.iter().any(|message| {
            message.delivery == Some(crate::conversation::MessageDelivery::Written)
                && message.blocks.iter().any(|block| matches!(block, crate::DeliveredBlock::Text { text } if text == "same settings follow-up"))
        }));
        fs::write(fixture.0.join("composed-release"), []).unwrap();
        continued
    });
    assert_eq!(
        continued.submission_receipt,
        Some(crate::SubmissionReceipt::Sending)
    );
    assert!(continued.submitted_message_id.is_some());
    wait_idle_with_work();
    let independent = Fixture::codex_control("send-hold");
    let independent_id = created_codex(&app, &independent, "independent", native_selection());
    let model = Some(crate::ModelSelection::Native {
        provider_id: None,
        model_id: "haiku".into(),
    });
    let queue = |operation| {
        let Response::EditSendQueue(result) = app
            .execute(
                view.clone(),
                Command::EditSendQueue {
                    submission_id: None,
                    runtime_id: "synthetic".into(),
                    conversation_id: id.clone(),
                    operation,
                },
            )
            .unwrap()
        else {
            panic!("queue response")
        };
        result
    };
    let add = |selection, turn| crate::SendQueueOperation::Add {
        source_runtime_id: "synthetic".into(),
        target_runtime_id: "synthetic".into(),
        selection,
        turn,
    };
    fs::write(fixture.0.join("hold-setting"), []).unwrap();
    let online = request_later(
        &app,
        "control-view",
        Command::EditSendQueue {
            submission_id: None,
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            operation: add(
                model.clone(),
                crate::ComposedTurn {
                    ignore_daily_limit: false,
                    effort: Some("high".into()),
                    permission_mode: Some("acceptEdits".into()),
                    ..control_turn("online settings follow-up")
                },
            ),
        },
    );
    fixture.wait("setting-entered");
    let parallel = request_later(
        &app,
        "independent",
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: "independent".into(),
            conversation_id: independent_id.clone(),
            target_runtime_id: "independent".into(),
            selection: native_selection(),
            turn: control_turn("send while another session waits for settings"),
        },
    );
    assert!(matches!(
        parallel
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap(),
        Response::SendTurn(_)
    ));
    let read = runtime_control_snapshot(&app, "independent", &independent_id);
    assert_eq!(read.conversation.id, independent_id);
    assert!(
        !fs::read_to_string(fixture.0.join("steer-wire"))
            .unwrap()
            .contains("online settings follow-up")
    );
    fs::write(fixture.0.join("release-setting"), []).unwrap();
    assert!(matches!(
        online
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap(),
        Response::EditSendQueue(_)
    ));
    wait_idle_with_work();
    assert_eq!(
        fs::read_to_string(fixture.0.join("live-settings")).unwrap(),
        "model:haiku\neffort:high\npermission:acceptEdits\n"
    );

    fs::write(fixture.0.join("reject-setting"), []).unwrap();
    let rejected = "input after a rejected model";
    queue(add(
        Some(crate::ModelSelection::Native {
            provider_id: None,
            model_id: "sonnet".into(),
        }),
        control_turn(rejected),
    ));
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let snapshot = control_snapshot(&app, &id);
        if snapshot.follow_up.paused == Some(crate::conversation::QueuePause::SendFailed) {
            assert_unaccepted_queue_head(&snapshot, rejected);
            assert!(snapshot.follow_up.can_stop_sub_agents);
            queue(crate::SendQueueOperation::Remove {
                id: snapshot.follow_up.queue[0].id.clone(),
                expected_revision: None,
            });
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Claude refusal did not pause the queue"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    fs::remove_file(fixture.0.join("reject-setting")).unwrap();

    assert!(matches!(
        queue(add(
            Some(relaunch_model),
            control_turn("waiting for launch settings")
        ))
        .submission_receipt,
        Some(crate::SubmissionReceipt::Queued { .. })
    ));
    let queued = control_snapshot(&app, &id).follow_up.queue.remove(0);
    assert_eq!(
        control_snapshot(&app, &id).follow_up.waiting,
        Some(crate::conversation::QueueWait::SubAgents)
    );
    queue(crate::SendQueueOperation::Replace {
        id: queued.id,
        expected_revision: queued.edit_context.unwrap().revision,
        target_runtime_id: "synthetic".into(),
        selection: model.clone(),
        retained_attachments: vec![],
        turn: control_turn("edited queued turn"),
    });
    wait_idle_with_work();
    assert!(control_snapshot(&app, &id).follow_up.queue.is_empty());

    app.execute(
        view.clone(),
        Command::SetRuntimeModelAutoCompaction {
            runtime_id: "synthetic".into(),
            model: model.clone().unwrap(),
            setting: Some(velune_conversation::AutoCompactionSetting::Claude {
                window_tokens: 700_000,
            }),
        },
    )
    .unwrap();
    let receipt = send(model, control_turn("follow-up after a runtime edit")).submission_receipt;
    let snapshot = control_snapshot(&app, &id);
    let [queued] = snapshot.follow_up.queue.as_slice() else {
        panic!("expected one waiting message");
    };
    assert_eq!(
        receipt,
        Some(crate::SubmissionReceipt::Queued {
            queue_id: queued.id.clone()
        })
    );
    assert_eq!(
        snapshot.follow_up.waiting,
        Some(crate::conversation::QueueWait::SubAgents)
    );
    assert!(queued.edit_context.as_ref().unwrap().effort.is_none());
    check_relaunch_after_stop(&app, &fixture, view, id);
    app.close(true).unwrap();
}

fn claude_queue_runtime(fixture: &Fixture) -> crate::config::RuntimeInstance {
    crate::config::RuntimeInstance {
        enabled: true,
        id: "synthetic".into(),
        name: "Synthetic Claude".into(),
        type_id: crate::conversation::RuntimeKind::ClaudeCode,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            (
                "binary".into(),
                fixture.0.join("claude").display().to_string(),
            ),
            (
                "agentDir".into(),
                fixture.0.join("native").display().to_string(),
            ),
        ]),
    }
}

fn configure_relaunch_target(
    app: &ApplicationService,
    view: &ClientViewId,
) -> crate::ModelSelection {
    // Use the dedicated setter: stale runtime forms cannot overwrite model settings.
    // Keep the rejected live switch to sonnet independent of this launch-only change.
    let selection = crate::ModelSelection::Native {
        provider_id: None,
        model_id: "opus".into(),
    };
    app.execute(
        view.clone(),
        Command::SetRuntimeModelAutoCompaction {
            runtime_id: "synthetic".into(),
            model: selection.clone(),
            setting: Some(velune_conversation::AutoCompactionSetting::Claude {
                window_tokens: 700_000,
            }),
        },
    )
    .unwrap();
    selection
}

fn check_relaunch_after_stop(
    app: &ApplicationService,
    fixture: &Fixture,
    view: ClientViewId,
    id: String,
) {
    let owners = || fs::read_to_string(fixture.0.join("background-owner")).unwrap();
    let before = owners();
    let owners_before: Vec<_> = before.lines().collect();
    assert_eq!(owners_before.len(), 4);
    assert!(owners_before.iter().all(|pid| *pid == owners_before[0]));
    assert_eq!(fixture.0.read("background-effort"), "low\nlow\nlow\nlow\n");
    app.execute(
        view.clone(),
        Command::StopSubAgents {
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while owners().lines().count() < 5 {
        assert!(
            Instant::now() < deadline,
            "queue did not dispatch after both stops: {:?}",
            control_snapshot(app, &id).follow_up
        );
        control_snapshot(app, &id);
        std::thread::sleep(Duration::from_millis(5));
    }
    let after = owners();
    assert_ne!(after.lines().last(), Some(owners_before[0]));
    // Relaunching for a runtime configuration change retains the conversation effort.
    assert_eq!(
        fixture.0.read("background-effort").lines().last(),
        Some("high")
    );
    let settings = fs::read_to_string(fixture.0.join("live-settings")).unwrap();
    assert!(settings.contains("stop:one\n") && settings.contains("stop:two\n"));
    assert_eq!(
        fs::read_to_string(fixture.0.join("steer-wire")).unwrap(),
        "start background work\nsame settings follow-up\nonline settings follow-up\nedited queued turn\nfollow-up after a runtime edit\n"
    );
}
