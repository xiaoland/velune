use super::*;

mod observed_read;

#[test]
fn first_retained_window_shows_the_just_finished_turn_without_a_second_read() {
    use crate::DeliveredBlock;
    use crate::conversation::RunState;

    let fixture = Fixture::codex_control("project-membership");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let deadline = Instant::now() + Duration::from_secs(5);
    while control_snapshot(&app, &id).run_state != RunState::Idle {
        assert!(
            Instant::now() < deadline,
            "the synthetic turn did not finish"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let window = |retain, before| {
        app.execute_checked(
            ClientViewId("new-phone".into()),
            ExecutionContext::default(),
            Command::ReadConversationHistoryPage {
                runtime_id: "synthetic".into(),
                conversation_id: id.clone(),
                before,
                retain,
            },
        )
        .map(|reply| reply.response)
    };
    assert!(matches!(
        window(false, None).unwrap(),
        Response::ReadConversationHistoryPage(None)
    ));
    let Response::ReadConversationHistoryPage(Some(page)) = window(true, None).unwrap() else {
        panic!("a returning reader should get the completed turn on its first request");
    };
    assert_eq!(page.snapshot.conversation.id, id);
    assert_eq!(page.snapshot.run_state, RunState::Idle);
    let basis = page
        .composer_target_basis
        .expect("the phone can use the existing target just as on a full read");
    assert_eq!(basis.request.conversation_id.as_deref(), Some(id.as_str()));
    assert!(basis.history_input.is_none());
    assert!(page.snapshot.stop_target.is_none());
    assert!(page.snapshot.messages.iter().flat_map(|m| &m.blocks).any(
        |block| matches!(block, DeliveredBlock::Text { text } if text.contains("synthetic input"))
    ));
    assert!(!matches!(
        window(true, Some("expired".into())),
        Ok(Response::ReadConversationHistoryPage(Some(_)))
    ));
    app.close(true).unwrap();
}

#[test]
fn opening_a_live_turn_does_not_substitute_an_idle_history_page() {
    let fixture = Fixture::codex_control("gateway-stop");
    let app = open_control_service(&fixture);
    let id = running_codex(&app, &fixture, "synthetic");
    let deadline = Instant::now() + Duration::from_secs(4);
    let target = loop {
        if let Some(target) = control_snapshot(&app, &id).stop_target {
            break target;
        }
        assert!(
            Instant::now() < deadline,
            "live turn should have a stop target"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let read = |command| {
        app.execute_checked(
            ClientViewId("phone".into()),
            ExecutionContext::default(),
            command,
        )
        .unwrap()
        .response
    };
    assert!(matches!(
        read(Command::ReadConversationHistoryPage {
            runtime_id: "synthetic".into(),
            conversation_id: id.clone(),
            before: None,
            retain: true,
        }),
        Response::ReadConversationHistoryPage(None)
    ));
    let Response::ReadConversation(result) = read(Command::ReadConversation {
        runtime_id: "synthetic".into(),
        conversation_id: id,
    }) else {
        panic!("the phone needs the live control target")
    };
    let live = result.snapshot.unwrap();
    assert_eq!(live.stop_target, Some(target));
    assert!(live.actions.can_cancel);
    app.close(true).unwrap();
}

#[test]
fn codex_window_restores_accepted_request_after_host_restart() {
    exercise_window_request_commit(None);
}

#[test]
fn ws_effect_retries_turn_requests_after_a_failed_commit() {
    exercise_window_request_commit(Some("turn-requests"));
}

#[test]
fn ws_effect_keeps_native_acceptance_when_unarchive_commit_fails() {
    exercise_window_request_commit(Some("conversation-organization"));
}

#[test]
fn watched_codex_page_receives_final_reply_after_idle() {
    use crate::{DeliveredBlock, SnapshotUpdate};
    use velune_application_api::{ChangeNotice, ConversationWatch};

    let (root, options, setup) = window_request_fixture();
    root.dir("sessions");
    let app = ApplicationService::open(options).unwrap();
    let view = ClientViewId("watched-codex-page".into());
    app.execute(view.clone(), setup).unwrap();
    let Response::ReadConversationHistoryPage(Some(page)) = app
        .execute(
            view.clone(),
            Command::ReadConversationHistoryPage {
                runtime_id: "codex".into(),
                conversation_id: WINDOW_CONVERSATION.into(),
                before: None,
                retain: true,
            },
        )
        .unwrap()
    else {
        panic!("open a retained native history window");
    };
    assert!(page.older_cursor.is_some());
    let wait = |since, wait_ms| Command::AwaitChanges {
        list: None,
        composer: None,
        conversations: vec![ConversationWatch {
            observation_cursor: 0,
            runtime_id: "codex".into(),
            conversation_id: WINDOW_CONVERSATION.into(),
            since,
        }],
        topics: vec![],
        wait_ms,
    };
    let notice = |response| -> ChangeNotice {
        let Response::AwaitChanges(notice) = response else {
            panic!("expected a change notice");
        };
        notice
    };
    let refresh = || {
        let (ready, scheduled) = mpsc::channel();
        let view = view.clone();
        app.sender
            .send(Job::McpContinuation(Box::new(move |owner| {
                // The fixture stores history outside the watched sessions directory.
                // If a refresh is already running, the change feed will pick up
                // this request after that refresh finishes.
                owner
                    .application
                    .runtime
                    .observed_source_changed(WINDOW_CONVERSATION);
                let request = owner
                    .application
                    .runtime
                    .take_observed_source_refresh(WINDOW_CONVERSATION);
                owner.submit_source_refresh(view, None, owner.owner_sender.clone(), request);
                ready.send(()).unwrap();
            })))
            .unwrap();
        scheduled.recv_timeout(Duration::from_secs(5)).unwrap();
    };

    let idle = page.snapshot;
    assert_eq!(idle.run_state, crate::conversation::RunState::Idle);
    let quiet = notice(app.execute(view.clone(), wait(idle.cursor, 150)).unwrap());
    assert!(
        quiet.conversations.is_empty(),
        "a quiet page must keep its cursor: {:?}",
        quiet
            .conversations
            .iter()
            .map(|change| match &change.update {
                SnapshotUpdate::Changed { snapshot } => Some((
                    snapshot.cursor,
                    snapshot.run_state.clone(),
                    snapshot.message_ids.len()
                )),
                _ => None,
            })
            .collect::<Vec<_>>()
    );

    let (reply, waiting) = mpsc::channel();
    app.sender
        .send(Job::Execute(CommandRequest {
            view: ClientView::Primary(view.clone()),
            context: None,
            command: Box::new(wait(idle.cursor, 2_500)),
            cancellation: None,
            queued_at: Instant::now(),
            history_completion: app.sender.clone(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::none(),
            reply: reply.into(),
        }))
        .unwrap();
    let text = "final reply written after the turn stopped";
    root.write("external-final-reply", text);
    root.write("rollout.jsonl", "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\",\"turn_id\":\"400\",\"last_agent_message\":\"final reply\"}}\n");
    refresh();
    let changed = notice(
        waiting
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap()
            .response,
    );
    let has_reply = |snapshot: &crate::DeliveredSnapshot| {
        snapshot.messages.iter().flat_map(|message| &message.blocks).any(
            |block| matches!(block, DeliveredBlock::Text { text: delivered } if delivered == text)
        )
    };
    let [change] = changed.conversations.as_slice() else {
        let explicit = app
            .execute(
                view.clone(),
                Command::ReadSnapshot {
                    runtime_id: "codex".into(),
                    conversation_id: WINDOW_CONVERSATION.into(),
                },
            )
            .unwrap();
        let Response::ReadSnapshot(explicit) = explicit else {
            panic!("expected an explicit snapshot");
        };
        assert!(
            explicit.snapshot.as_ref().is_some_and(has_reply),
            "source refresh did not install the final reply"
        );
        panic!("the final reply was installed, but AwaitChanges did not deliver it");
    };
    let SnapshotUpdate::Changed {
        snapshot: final_snapshot,
    } = &change.update
    else {
        panic!("the change carries the final snapshot");
    };
    assert!(has_reply(final_snapshot));
    let Command::AwaitChanges {
        mut conversations, ..
    } = wait(final_snapshot.cursor, 150)
    else {
        unreachable!();
    };
    conversations.push(ConversationWatch {
        observation_cursor: 0,
        runtime_id: "codex".into(),
        conversation_id: WINDOW_CONVERSATION.into(),
        since: idle.cursor,
    });
    let response = app
        .execute(
            ClientViewId("second-window".into()),
            Command::AwaitChanges {
                list: None,
                composer: None,
                conversations,
                topics: vec![],
                wait_ms: 1_000,
            },
        )
        .unwrap();
    let catch_up = notice(response);
    let [change] = catch_up.conversations.as_slice() else {
        panic!("only the window with the old cursor needs a change");
    };
    assert_eq!(change.since, idle.cursor);
    let SnapshotUpdate::Changed {
        snapshot: caught_up,
    } = &change.update
    else {
        panic!("the lagging window receives a snapshot");
    };
    assert_eq!(caught_up.cursor, final_snapshot.cursor);
    assert!(has_reply(caught_up));

    root.write("count-page-reads", "");
    for _ in 0..3 {
        assert!(
            notice(
                app.execute(view.clone(), wait(final_snapshot.cursor, 150))
                    .unwrap()
            )
            .conversations
            .is_empty()
        );
    }
    assert!(
        !root.join("page-reads").exists(),
        "quiet waits must not read history"
    );
    app.close(false).unwrap();
}

const WINDOW_CONVERSATION: &str = "codex:00000000-0000-7000-8000-000000000040";

#[test]
fn session_info_uses_the_open_window_only_while_its_native_record_exists() {
    let (root, options, setup) = window_request_fixture();
    let native = WINDOW_CONVERSATION.strip_prefix("codex:").unwrap();
    let path = root
        .dir("sessions")
        .join(format!("rollout-2026-12-27T00-00-00-{native}.jsonl"));
    fs::write(&path, b"{}\n").unwrap();
    let app = ApplicationService::open(options).unwrap();
    let read = |cmd| app.execute(ClientViewId("info".into()), cmd).unwrap();
    read(setup);
    let info = || {
        let Response::ReadSessionInfo(info) = read(Command::ReadSessionInfo {
            runtime_id: "codex".into(),
            conversation_id: WINDOW_CONVERSATION.into(),
        }) else {
            panic!("expected session info")
        };
        info
    };
    let Response::ReadConversationHistoryPage(Some(_)) =
        read(Command::ReadConversationHistoryPage {
            runtime_id: "codex".into(),
            conversation_id: WINDOW_CONVERSATION.into(),
            before: None,
            retain: true,
        })
    else {
        panic!("expected a retained page")
    };
    fs::write(root.join("observe-info-reads"), []).unwrap();
    let calls = || fs::read_to_string(root.join("history-calls")).unwrap_or_default();
    let shown = info();
    let rows = || shown.sections.iter().flat_map(|section| &section.rows);
    assert!(
        rows().any(|row| row.id == "identity.path" && row.copy_text.as_deref() == path.to_str())
    );
    assert!(rows().any(|row| row.id == "usage.tokens"));
    assert!(
        !calls().contains("metadata"),
        "the open native window already supplied these fields"
    );
    fs::remove_file(path).unwrap();
    let absent = info();
    assert!(
        calls().contains("metadata"),
        "recheck a missing or archived record at the source"
    );
    assert!(
        !absent
            .sections
            .iter()
            .flat_map(|section| &section.rows)
            .any(|row| row.id == "identity.path")
    );
    app.close(false).unwrap();
}

#[test]
fn a_slow_reader_exit_does_not_delay_the_previous_page() {
    let (root, options, setup) = window_request_fixture();
    let app = ApplicationService::open(options).unwrap();
    let view = "older-page";
    let reader = |before| Command::ReadConversationHistoryPage {
        runtime_id: "codex".into(),
        conversation_id: WINDOW_CONVERSATION.into(),
        before,
        retain: true,
    };
    let execute = |command| app.execute(ClientViewId(view.into()), command).unwrap();
    execute(setup);
    let Response::ReadConversationHistoryPage(Some(first)) = execute(reader(None)) else {
        panic!("expected a window");
    };
    let hold = root.join("hold-items");
    fs::write(&hold, []).unwrap();
    let previous = request_later(&app, view, reader(Some(first.older_cursor.unwrap())));
    let mut pid = None;
    assert!(velune_test_support::wait_until(
        Duration::from_secs(8),
        || {
            pid = fs::read_to_string(root.join("reader-pid"))
                .ok()
                .and_then(|s| s.parse().ok());
            pid.is_some()
        }
    ));
    let stopping =
        velune_agent_runtime::hold_process_reap_for_test(pid.unwrap(), Duration::from_secs(2));
    fs::remove_file(hold).unwrap();
    stopping.recv_timeout(Duration::from_secs(5)).unwrap();
    let response = previous
        .recv_timeout(Duration::from_secs(1))
        .expect("the user should see the page while the worker reaps its reader")
        .unwrap();
    let Response::ReadConversationHistoryPage(Some(older)) = response else {
        panic!("expected an older page")
    };
    assert!(older.older_cursor.is_some());
    assert!(older.snapshot.message_ids.len() > first.snapshot.message_ids.len());
    app.close(false).unwrap();
}

fn window_request_fixture() -> (TempRoot, Options, Command) {
    let root = TempRoot::new("codex-window-requests");
    let binary = root.join("codex");
    fs::write(
        &binary,
        include_str!("../../../../test-support/fixtures/codex/window_rpc.py"),
    )
    .unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    let options = Options {
        home_directory: root.dir("app"),
        resources_directory: root.to_path_buf(),
    };
    {
        let (repository, _) = crate::repository::Repository::open(&options.home_directory).unwrap();
        repository
            .store_conversation_organization(&crate::config::ConversationOrganization {
                conversations: vec![crate::config::ConversationMarks {
                    conversation_id: WINDOW_CONVERSATION.into(),
                    archived_at_unix_ms: Some(1),
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
    }
    let setup = Command::UpsertRuntime {
        runtime: serde_json::from_value(serde_json::json!({
            "id":"codex","name":"Synthetic Codex","enabled":true,"typeId":"codex-0.166","gatewayId":"default",
            "settings":{"binary":binary,"nodeBinary":"/usr/bin/false","agentDir":root.to_path_buf()},
        })).unwrap(),
    };
    (root, options, setup)
}

#[test]
fn ws_effect_reports_sync_acceptance_and_can_unarchive_after_restart() {
    use crate::local::conversation_history::ConversationRead;

    let (root, options, setup) = window_request_fixture();
    let organization = options
        .home_directory
        .join("conversation-organization.json");
    let obstruction = crate::repository::commit_failure_path(&organization);
    let view = ClientViewId("codex-window-sync".into());
    let mut app = Application::open(options.clone()).unwrap();
    app.execute_command(setup, false, &view).unwrap();
    let focus = || Focus::Conversation(WINDOW_CONVERSATION.into());
    let retained = app
        .runtime
        .serve(focus(), Login::Allows, |core| {
            let ConversationRead::Load(request) =
                core.prepare_conversation_history_page("codex", WINDOW_CONVERSATION, None, true)?
            else {
                panic!("expected a native history request");
            };
            core.finish_conversation_history_page(request.load(), None, true)
        })
        .unwrap();
    assert!(retained.is_some());
    fs::write(
        root.join("block-unarchive"),
        obstruction.as_os_str().as_encoded_bytes(),
    )
    .unwrap();

    let failure = app
        .execute_command(
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: "codex".into(),
                conversation_id: WINDOW_CONVERSATION.into(),
                target_runtime_id: "codex".into(),
                selection: Some(crate::ModelSelection::Native {
                    provider_id: Some("openai".into()),
                    model_id: "model-b".into(),
                }),
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "Synchronous acceptance".into(),
                    effort: Some("high".into()),
                    permission_mode: None,
                    attachments: Vec::new(),
                },
            },
            false,
            &view,
        )
        .err()
        .expect("native acceptance must report the failed local write");
    assert_eq!(failure.code, "message_delivery_accepted");
    assert_eq!(failure.phase, "conversation_unarchive");
    assert!(obstruction.is_dir());
    app.close_stopping_work().unwrap();
    drop(app);

    fs::remove_dir(&obstruction).unwrap();
    let mut app = Application::open(options).unwrap();
    assert!(
        fs::read_to_string(&organization)
            .unwrap()
            .contains("archivedAtUnixMs")
    );
    app.execute_command(
        Command::OrganizeConversations {
            conversations: vec![crate::ConversationReference {
                runtime_id: "codex".into(),
                conversation_id: WINDOW_CONVERSATION.into(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            change: crate::ConversationOrganizationChange::Unarchive,
        },
        false,
        &view,
    )
    .unwrap();
    assert!(
        !fs::read_to_string(&organization)
            .unwrap()
            .contains("archivedAtUnixMs")
    );
    let prompts: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(root.join("prompts.json")).unwrap()).unwrap();
    assert_eq!(prompts.len(), 1);
    app.close().unwrap();
}

fn exercise_window_request_commit(blocked_file: Option<&str>) {
    let (root, options, setup) = window_request_fixture();
    let conversation = WINDOW_CONVERSATION;
    let organization = options
        .home_directory
        .join("conversation-organization.json");
    let app = ApplicationService::open(options.clone()).unwrap();
    let view = ClientViewId("codex-window".into());
    app.execute(view.clone(), setup).unwrap();
    let selection = crate::ModelSelection::Native {
        provider_id: Some("openai".into()),
        model_id: "model-b".into(),
    };
    let turn = |text: &str, effort: Option<&str>| crate::ComposedTurn {
        ignore_daily_limit: false,
        text: text.into(),
        effort: effort.map(str::to_owned),
        permission_mode: None,
        attachments: vec![],
    };
    let browse = |app: &ApplicationService| {
        let Response::ReadConversationHistoryPage(Some(page)) = app
            .execute(
                view.clone(),
                Command::ReadConversationHistoryPage {
                    runtime_id: "codex".into(),
                    conversation_id: conversation.into(),
                    before: None,
                    retain: false,
                },
            )
            .unwrap()
        else {
            panic!("expected native history page");
        };
        assert!(page.older_cursor.is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let Response::ReadComposerTargetBasis(basis) = app
                .execute(
                    view.clone(),
                    Command::ReadComposerTargetBasis {
                        request: velune_application_api::ComposerTargetRequest {
                            runtime_id: "codex".into(),
                            conversation_id: Some(conversation.into()),
                        },
                        choices: None,
                    },
                )
                .unwrap()
            else {
                panic!("expected composer basis");
            };
            if basis
                .history_input
                .as_ref()
                .is_some_and(|input| input.actions.can_send)
            {
                break basis;
            }
            assert!(Instant::now() < deadline, "{:?}", basis.history_input);
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    browse(&app);
    let obstructed = blocked_file.map(|name| {
        crate::repository::commit_failure_path(&options.home_directory.join(format!("{name}.json")))
    });
    if let Some(path) = &obstructed {
        if blocked_file == Some("conversation-organization") {
            fs::write(
                root.join("block-unarchive"),
                path.as_os_str().as_encoded_bytes(),
            )
            .unwrap();
        } else {
            fs::create_dir(path).unwrap();
        }
    }
    let submitted = app.execute(
        view.clone(),
        Command::SendTurn {
            submission_id: Some("codex-window-send".into()),
            source_runtime_id: "codex".into(),
            conversation_id: conversation.into(),
            target_runtime_id: "codex".into(),
            selection: Some(selection.clone()),
            turn: turn("Retain exact native settings", Some("high")),
        },
    );
    let read_snapshot = |app: &ApplicationService| {
        let Response::ReadSnapshot(result) = app
            .execute(
                view.clone(),
                Command::ReadSnapshot {
                    runtime_id: "codex".into(),
                    conversation_id: conversation.into(),
                },
            )
            .unwrap()
        else {
            panic!("expected current conversation snapshot");
        };
        result.snapshot.unwrap()
    };
    if blocked_file == Some("conversation-organization") {
        assert!(
            root.join("prompts.json").is_file(),
            "fixture must reach native acceptance"
        );
        assert!(obstructed.as_ref().unwrap().is_dir());
        let failure = submitted
            .err()
            .expect("accepted input must report pending unarchive");
        assert_eq!(failure.code, "message_delivery_accepted");
        assert!(
            fs::read_to_string(&organization)
                .unwrap()
                .contains("archivedAtUnixMs")
        );
        fs::remove_file(root.join("block-unarchive")).unwrap();
    } else {
        submitted.unwrap();
    }
    if blocked_file == Some("turn-requests") {
        let visible = read_snapshot(&app);
        assert!(visible.transcript_turns.iter().any(|turn| {
            turn.user_message_id == "native-user-401"
                && turn
                    .settings
                    .as_ref()
                    .is_some_and(|settings| settings.effort.as_deref() == Some("high"))
        }));
        assert!(!options.home_directory.join("turn-requests.json").exists());
    }
    if let Some(path) = &obstructed {
        fs::remove_dir(path).unwrap();
    }
    let records = options.home_directory.join("turn-requests.json");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fs::read_to_string(&records).is_ok_and(|json| json.contains("native-user-401"))
        || fs::read_to_string(&organization)
            .unwrap()
            .contains("archivedAtUnixMs")
    {
        read_snapshot(&app);
        assert!(
            Instant::now() < deadline,
            "the requested settings or accepted unarchive did not commit"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let prompts: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(root.join("prompts.json")).unwrap()).unwrap();
    assert_eq!(prompts.len(), 1, "recovery must only retry local writes");
    app.close(false).unwrap();
    let app = ApplicationService::open(options).unwrap();
    let Response::ReadConversationHistoryPage(Some(read_only)) = app
        .execute(
            view.clone(),
            Command::ReadConversationHistoryPage {
                runtime_id: "codex".into(),
                conversation_id: conversation.into(),
                before: None,
                retain: false,
            },
        )
        .unwrap()
    else {
        panic!("expected a read-only history page");
    };
    let recorded = read_only
        .snapshot
        .transcript_turns
        .iter()
        .find(|turn| turn.user_message_id == "native-user-401")
        .unwrap()
        .settings
        .as_ref()
        .unwrap();
    assert_eq!(
        recorded.effort.as_deref(),
        Some("high"),
        "read-only page must recall the accepted request"
    );
    assert_eq!(recorded.model_selection.as_ref(), Some(&selection));
    let basis = browse(&app);
    assert!(basis.input.turn_settings.iter().any(|settings| {
        settings.model_selection.as_ref() == Some(&selection)
            && settings.effort.as_deref() == Some("high")
    }));
    app.execute(
        view,
        Command::SendCurrentTurn {
            source_runtime_id: "codex".into(),
            conversation_id: conversation.into(),
            turn: turn("Use the remembered request", None),
        },
    )
    .unwrap();
    let prompts: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(root.join("prompts.json")).unwrap()).unwrap();
    assert_eq!(prompts[1]["model"], "model-b");
    assert_eq!(prompts[1]["effort"], "high");
    assert!(
        !root.join("history-calls").exists(),
        "window reopen used a full read"
    );
}
