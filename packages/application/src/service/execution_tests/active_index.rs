use super::*;

fn single_repair_log(wire: &Path) -> String {
    let calls = fs::read_to_string(wire).unwrap();
    assert!(
        matches!(calls.as_str(), "repair\n" | "repair\nindexed\n"),
        "expected one repair shared by overlapping lists, got {calls:?}"
    );
    calls
}

#[test]
fn codex_startup_prewarms_the_active_list_without_blocking_the_owner() {
    let fixture = Fixture::codex_list_index();
    let options = Options {
        home_directory: fixture.0.join("app"),
        resources_directory: fixture.0.to_path_buf(),
    };
    let mut application = Application::open(options.clone()).unwrap();
    application
        .runtime
        .upsert_runtime_with_execution(
            crate::config::RuntimeInstance {
                enabled: true,
                id: "synthetic".into(),
                name: "Synthetic Codex".into(),
                type_id: crate::conversation::RuntimeKind::Codex166,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    (
                        "binary".into(),
                        fixture.0.join("codex").display().to_string(),
                    ),
                    (
                        "agentDir".into(),
                        fixture.0.join("native").display().to_string(),
                    ),
                    (
                        "nodeBinary".into(),
                        fixture
                            .0
                            .executable("node", "#!/bin/sh\nprintf 'v24.0.0\\n'\n")
                            .display()
                            .to_string(),
                    ),
                ]),
            },
            crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.display().to_string(),
                },
                ..Default::default()
            },
        )
        .unwrap();
    drop(application);

    let app = ApplicationService::open(options).unwrap();
    fixture.wait("entered-1");
    let cached = request_later(&app, "directory", Command::ReadIndexedConversationDirectory);
    assert!(matches!(
        cached
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap(),
        Response::ReadIndexedConversationDirectory(crate::IndexedDirectory::Unknown { .. })
    ));
    let (reply, first) = mpsc::channel();
    app.sender
        .send(Job::Execute(CommandRequest {
            view: ClientView::Primary(ClientViewId("list".into())),
            context: None,
            command: Box::new(Command::ReadConfiguration),
            cancellation: None,
            queued_at: Instant::now(),
            history_completion: app.sender.clone(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::none(),
            reply: reply.into(),
        }))
        .unwrap();
    fixture.wait("project-list-entered");
    assert_read_before_release(&app);
    let transcript = request_later(
        &app,
        "transcript",
        Command::ReadConversation {
            runtime_id: "synthetic".into(),
            conversation_id: "synthetic:00000000-0000-7000-8000-000000000010".into(),
        },
    );
    let read = transcript.recv_timeout(Duration::from_secs(3));
    let list_pending = matches!(first.try_recv(), Err(mpsc::TryRecvError::Empty));
    fs::write(fixture.0.join("release-1"), []).unwrap();
    assert!(list_pending);
    let Response::ReadConversation(history) = read.unwrap().unwrap() else {
        panic!("transcript response")
    };
    let history = history.snapshot.unwrap();
    assert_eq!(
        history.conversation.id,
        "synthetic:00000000-0000-7000-8000-000000000010"
    );
    assert_eq!(history.messages.len(), 1);

    let ids = |response| {
        let Response::ReadConfiguration(configuration) = response else {
            panic!("list response");
        };
        assert!(configuration.history_failures.is_empty());
        configuration
            .conversations
            .into_iter()
            .map(|row| row.conversation.id)
            .collect::<BTreeSet<_>>()
    };
    assert_eq!(
        ids(first
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap()
            .response),
        BTreeSet::from(["synthetic:00000000-0000-7000-8000-000000000010".into()])
    );
    let wire = fixture.0.join("list-wire");
    let startup = single_repair_log(&wire);
    let Response::ReadIndexedConversationDirectory(crate::IndexedDirectory::Complete {
        snapshot: directory,
    }) = app
        .execute(
            ClientViewId("directory".into()),
            Command::ReadIndexedConversationDirectory,
        )
        .unwrap()
    else {
        panic!("the indexed conversation is immediately available to a fresh view");
    };
    assert_eq!(
        directory.conversations[0].conversation.id,
        "synthetic:00000000-0000-7000-8000-000000000010"
    );
    assert_eq!(fs::read_to_string(&wire).unwrap(), startup);

    fs::write(
        fixture.0.join(
            "native/sessions/2026/11/23/rollout-2026-11-23T01-02-03-00000000-0000-7000-8000-000000000001.jsonl",
        ),
        "{}\n",
    )
    .unwrap();
    let refresh = || {
        ids(app
            .execute(ClientViewId("list".into()), Command::ReadConfiguration)
            .unwrap())
    };
    let complete = BTreeSet::from([
        "synthetic:00000000-0000-7000-8000-000000000010".into(),
        "synthetic:imported-thread".into(),
    ]);
    assert_eq!(refresh(), complete);
    assert_eq!(
        fs::read_to_string(&wire).unwrap().strip_prefix(&startup),
        Some("repair\n")
    );

    fs::write(fixture.0.join("list-db"), "[]").unwrap();
    assert_eq!(refresh(), complete);
    assert_eq!(
        fs::read_to_string(&wire).unwrap().strip_prefix(&startup),
        Some("repair\nindexed\nrepair\n")
    );
    app.close(false).unwrap();
}

fn check_paged_composer(app: &ApplicationService) {
    use crate::conversation::InputAccess;
    use velune_application_api::{
        ComposerTargetRequest, ConversationHistoryPage, DeliveredSnapshot,
    };

    let view = ClientViewId("browse".into());
    let read = || Command::ReadConversationHistoryPage {
        runtime_id: "synthetic".into(),
        conversation_id: "synthetic:00000000-0000-7000-8000-000000000010".into(),
        before: None,
        retain: false,
    };
    let Response::ReadConversationHistoryPage(Some(page)) =
        app.execute(view.clone(), read()).unwrap()
    else {
        panic!("expected a browse window");
    };
    let basis = page.composer_target_basis.as_ref().unwrap();
    assert!(basis.history_input.is_some());
    assert_eq!(page.snapshot.actions.input_access, InputAccess::ReadOnly);
    assert!(
        !page.snapshot.actions.can_send,
        "legacy page remains read-only"
    );

    let wire = serde_json::to_value(&page).unwrap();
    #[derive(serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacyPage {
        snapshot: DeliveredSnapshot,
        older_cursor: Option<String>,
    }
    let legacy = serde_json::from_value::<LegacyPage>(wire).unwrap();
    assert_eq!(legacy.snapshot.cursor, page.snapshot.cursor);
    let decoded: ConversationHistoryPage =
        serde_json::from_value(serde_json::to_value(legacy).unwrap()).unwrap();
    assert!(decoded.composer_target_basis.is_none());

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let Response::ReadComposerTargetBasis(current) = app
            .execute(
                view.clone(),
                Command::ReadComposerTargetBasis {
                    request: ComposerTargetRequest {
                        runtime_id: "synthetic".into(),
                        conversation_id: Some(
                            "synthetic:00000000-0000-7000-8000-000000000010".into(),
                        ),
                    },
                    choices: Default::default(),
                },
            )
            .unwrap()
        else {
            panic!("expected execution basis");
        };
        let actions = current
            .history_input
            .expect("basis reads the page header")
            .actions;
        if actions.input_access == InputAccess::Editable {
            assert!(actions.can_send);
            break;
        }
        assert_eq!(actions.input_access, InputAccess::CheckingControl);
        assert!(
            Instant::now() < deadline,
            "native control should become available"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(
        matches!(
            app.execute(view, read()).unwrap(),
            Response::ReadConversationHistoryPage(Some(_)),
        ),
        "preparing input does not install a complete native session"
    );
    let cached_view = ClientViewId("cached-history".into());
    let full = app
        .execute(
            cached_view.clone(),
            Command::ReadConversation {
                runtime_id: "synthetic".into(),
                conversation_id: "synthetic:00000000-0000-7000-8000-000000000010".into(),
            },
        )
        .unwrap();
    assert!(matches!(full, Response::ReadConversation(result) if result.snapshot.is_some()));
    assert!(
        matches!(
            app.execute(cached_view, read()).unwrap(),
            Response::ReadConversationHistoryPage(Some(page)) if page.composer_target_basis.is_some(),
        ),
        "retaining an idle full transcript does not disable paging"
    );
}

#[test]
fn codex_active_index_persists_across_restarts_and_repairs_on_external_change() {
    let fixture = Fixture::codex_list_index();
    let options = Options {
        home_directory: fixture.0.join("app"),
        resources_directory: fixture.0.to_path_buf(),
    };
    let mut application = Application::open(options.clone()).unwrap();
    application
        .runtime
        .upsert_runtime_with_execution(
            crate::config::RuntimeInstance {
                enabled: true,
                id: "synthetic".into(),
                name: "Synthetic Codex".into(),
                type_id: crate::conversation::RuntimeKind::Codex166,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    (
                        "binary".into(),
                        fixture.0.join("codex").display().to_string(),
                    ),
                    (
                        "agentDir".into(),
                        fixture.0.join("native").display().to_string(),
                    ),
                    ("nodeBinary".into(), "/synthetic/not-executed-node".into()),
                ]),
            },
            crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.display().to_string(),
                },
                ..Default::default()
            },
        )
        .unwrap();
    drop(application);

    let ids = |response| {
        let Response::ReadConfiguration(configuration) = response else {
            panic!("list response");
        };
        assert!(configuration.history_failures.is_empty());
        configuration
            .conversations
            .into_iter()
            .map(|row| row.conversation.id)
            .collect::<BTreeSet<_>>()
    };
    let wire = fixture.0.join("list-wire");

    fs::write(fixture.0.join("release-1"), []).unwrap();
    let app = ApplicationService::open(options.clone()).unwrap();
    assert_eq!(
        ids(app
            .execute(ClientViewId("list".into()), Command::ReadConfiguration)
            .unwrap()),
        BTreeSet::from(["synthetic:00000000-0000-7000-8000-000000000010".into()])
    );
    single_repair_log(&wire);
    app.close(false).unwrap();

    let proof_dir = options.home_directory.join("codex-active-index");
    let proof_files = fs::read_dir(&proof_dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(proof_files.len(), 1);
    let proof_path = proof_files[0].clone();

    fs::remove_file(&wire).unwrap();
    fs::remove_file(fixture.0.join("release-1")).unwrap();
    let app = ApplicationService::open(options.clone()).unwrap();
    assert_eq!(
        ids(app
            .execute(ClientViewId("list".into()), Command::ReadConfiguration)
            .unwrap()),
        BTreeSet::from(["synthetic:00000000-0000-7000-8000-000000000010".into()])
    );
    assert_eq!(fs::read_to_string(&wire).unwrap(), "indexed\n");
    let Response::ResolveAgentUri(resolved) = app
        .execute(
            ClientViewId("link".into()),
            Command::ResolveAgentUri {
                uri: "agents://codex?q=original".into(),
                runtime_id: None,
            },
        )
        .unwrap()
    else {
        panic!("agent URI resolution response");
    };
    assert!(resolved.failures.is_empty());
    assert_eq!(resolved.conversations.len(), 1);
    assert_eq!(
        resolved.conversations[0].conversation.id,
        "synthetic:00000000-0000-7000-8000-000000000010"
    );
    assert_eq!(fs::read_to_string(&wire).unwrap(), "indexed\nindexed\n");
    let Response::ResolveAgentUri(exact) = app
        .execute(
            ClientViewId("link".into()),
            Command::ResolveAgentUri {
                uri: "agents://codex/00000000-0000-7000-8000-000000000010".into(),
                runtime_id: None,
            },
        )
        .unwrap()
    else {
        panic!("agent URI resolution response");
    };
    assert!(exact.failures.is_empty());
    assert_eq!(
        exact
            .conversations
            .iter()
            .map(|item| item.conversation.id.as_str())
            .collect::<Vec<_>>(),
        ["synthetic:00000000-0000-7000-8000-000000000010"]
    );
    assert_eq!(fs::read_to_string(&wire).unwrap(), "indexed\nindexed\n");
    check_paged_composer(&app);
    app.close(false).unwrap();

    fs::write(fixture.0.join("list-db"), "[]").unwrap();
    fs::remove_file(&wire).unwrap();
    fs::write(fixture.0.join("release-1"), []).unwrap();
    let app = ApplicationService::open(options.clone()).unwrap();
    assert_eq!(
        ids(app
            .execute(ClientViewId("list".into()), Command::ReadConfiguration)
            .unwrap()),
        BTreeSet::from(["synthetic:00000000-0000-7000-8000-000000000010".into()])
    );
    assert_eq!(fs::read_to_string(&wire).unwrap(), "indexed\nrepair\n");
    app.close(false).unwrap();

    fs::write(
        fixture.0.join(
            "native/sessions/2026/11/23/rollout-2026-11-23T01-02-03-00000000-0000-7000-8000-000000000001.jsonl",
        ),
        "{}\n",
    )
    .unwrap();
    fs::remove_file(&wire).unwrap();
    let complete = BTreeSet::from([
        "synthetic:00000000-0000-7000-8000-000000000010".into(),
        "synthetic:imported-thread".into(),
    ]);
    let app = ApplicationService::open(options.clone()).unwrap();
    assert_eq!(
        ids(app
            .execute(ClientViewId("list".into()), Command::ReadConfiguration)
            .unwrap()),
        complete
    );
    single_repair_log(&wire);
    app.close(false).unwrap();

    let unknown = br#"{"schemaVersion":99,"future":true}"#;
    fs::write(&proof_path, unknown).unwrap();
    fs::remove_file(&wire).unwrap();
    let app = ApplicationService::open(options).unwrap();
    assert_eq!(
        ids(app
            .execute(ClientViewId("list".into()), Command::ReadConfiguration)
            .unwrap()),
        complete
    );
    single_repair_log(&wire);
    assert_eq!(fs::read(&proof_path).unwrap(), unknown);
    app.close(false).unwrap();
}
