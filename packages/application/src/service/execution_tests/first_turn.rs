use super::*;

const FIRST_INPUT: &str = "00000000-0000-4000-8000-000000000001";
const PROJECT_THREAD: &str = "synthetic:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

fn configure_project_runtime(app: &ApplicationService, fixture: &Fixture, view: ClientViewId) {
    app.execute(
        view,
        Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(fixture, "synthetic"),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    )
    .unwrap();
}

fn first_turn_with_composer(
    app: &ApplicationService,
    fixture: &Fixture,
    input_id: &str,
) -> velune_application_api::CreatedConversationTurn {
    let view = || ClientViewId("control-view".into());
    configure_project_runtime(app, fixture, view());
    let Response::ReadComposerOwner(owner) =
        app.execute(view(), Command::ReadComposerOwner).unwrap()
    else {
        panic!("composer owner")
    };
    let draft = velune_application_api::ComposerContextKey::Conversation {
        owner_id: owner.clone(),
        conversation_id: "draft:first".into(),
    };
    app.execute(
        view(),
        Command::ManageComposerInputs {
            operation: velune_application_api::ComposerInputOperation::Ensure {
                context: draft,
                input_id: FIRST_INPUT.into(),
                seed: velune_application_api::ComposerInputContent {
                    text: "synthetic input".into(),
                    attachments: vec![],
                },
            },
        },
    )
    .unwrap();
    let Response::CreateConversationWithTurn(created) = app
        .execute(
            view(),
            Command::CreateConversationWithTurn {
                runtime_id: "synthetic".into(),
                cwd: Some(fixture.0.to_string_lossy().into_owned()),
                temporary: false,
                project: None,
                selection: native_selection(),
                first_turn: velune_application_api::FirstTurn {
                    submission_id: Some("submission".into()),
                    target_runtime_id: "synthetic".into(),
                    turn: control_turn("synthetic input"),
                    composer: Some(velune_application_api::FirstTurnComposer {
                        input_id: input_id.into(),
                        owner_id: owner,
                        choices: None,
                        source_draft_id: Some("draft:first".into()),
                    }),
                },
            },
        )
        .unwrap()
    else {
        panic!("first turn response")
    };
    created
}

#[test]
fn first_turn_rebinds_the_draft_input_to_the_created_conversation() {
    let fixture = Fixture::codex_control("first-turn");
    let app = open_control_service(&fixture);
    let created = first_turn_with_composer(&app, &fixture, FIRST_INPUT);
    let id = created.created.snapshot.unwrap().conversation.id;
    assert!(matches!(
        created.turn,
        velune_application_api::FirstTurnOutcome::Sent { .. }
    ));
    let state = created.composer.unwrap().state.unwrap();
    let bound = |conversation: &str| {
        state.bindings.iter().find(|binding| {
            matches!(&binding.context, velune_application_api::ComposerContextKey::Conversation { conversation_id, .. }
                if conversation_id == conversation)
        })
    };
    assert_eq!(bound(&id).unwrap().input_id, FIRST_INPUT);
    assert!(bound("draft:first").is_none(), "the draft binding retires");
    app.close(true).unwrap();
}

#[test]
fn created_codex_conversation_includes_its_project_after_reopen() {
    let fixture = Fixture::codex_control("project-membership");
    let app = open_control_service(&fixture);
    let created = first_turn_with_composer(&app, &fixture, FIRST_INPUT);
    assert!(matches!(
        created.turn,
        velune_application_api::FirstTurnOutcome::Sent { .. }
    ));
    let snapshot = created.created.snapshot.unwrap();
    assert!(snapshot.resource_id.is_none(), "ordinary Codex session");
    snapshot.conversation.cwd.unwrap();
    let id = snapshot.conversation.id;
    assert_eq!(id, PROJECT_THREAD);
    app.close(true).unwrap();
    fs::write(fixture.0.join("project-history"), "").unwrap();
    {
        let (repository, _) = crate::repository::Repository::open(&fixture.0.join("app")).unwrap();
        let organization = repository.load_conversation_organization().unwrap();
        assert!(
            organization
                .conversations
                .iter()
                .all(|marks| marks.project.is_none())
        );
    }
    let reopened = open_control_service(&fixture);
    let Response::ReadConfiguration(list) = reopened
        .execute(
            ClientViewId("reopened-my-projects".into()),
            Command::ReadConfiguration,
        )
        .unwrap()
    else {
        panic!("expected the reopened conversation list")
    };
    assert!(
        list.conversations
            .iter()
            .any(|row| { row.conversation.id == id }),
        "the created session is listed after reopening: rows {:?}, failures {:?}",
        list.conversations
            .iter()
            .map(|row| (&row.conversation.id, &row.project))
            .collect::<Vec<_>>(),
        list.history_failures,
    );
    reopened.close(true).unwrap();
}

#[test]
fn replying_to_an_old_codex_conversation_does_not_include_its_project() {
    let fixture = Fixture::codex_control("project-membership");
    fs::write(fixture.0.join("project-history"), "").unwrap();
    let app = open_control_service(&fixture);
    let view = || ClientViewId("control-view".into());
    configure_project_runtime(&app, &fixture, view());
    let id = PROJECT_THREAD;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let snapshot = control_snapshot(&app, id);
        if snapshot.actions.input_access == crate::conversation::InputAccess::Editable {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{:?}",
            snapshot.actions.input_access
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let Response::SendTurn(result) = app
        .execute(
            view(),
            Command::SendTurn {
                submission_id: Some("reply-to-existing".into()),
                source_runtime_id: "synthetic".into(),
                conversation_id: id.into(),
                target_runtime_id: "synthetic".into(),
                selection: native_selection(),
                turn: control_turn("Continue the existing conversation"),
            },
        )
        .unwrap()
    else {
        panic!("expected a sent reply");
    };
    let summary = result.snapshot.unwrap().conversation;
    assert_eq!(summary.id, id);
    assert_eq!(summary.cwd.as_deref(), fixture.0.to_str());
    let Response::ManageProjectLibrary(velune_application_api::ProjectLibraryResult::Library {
        library: snapshot,
        ..
    }) = app
        .execute(
            view(),
            Command::ManageProjectLibrary {
                operation: velune_application_api::ProjectLibraryOperation::Read,
            },
        )
        .unwrap()
    else {
        panic!("expected the project library");
    };
    assert!(
        snapshot.projects.is_empty(),
        "a reply must not turn its working directory into a project"
    );
    app.close(true).unwrap();
    let (repository, _) = crate::repository::Repository::open(&fixture.0.join("app")).unwrap();
    let organization = repository.load_conversation_organization().unwrap();
    assert!(
        organization
            .conversations
            .iter()
            .all(|marks| marks.project.is_none())
    );
}

#[test]
fn a_failed_input_move_keeps_the_conversation_and_does_not_send() {
    let fixture = Fixture::codex_control("first-turn-unsent");
    let app = open_control_service(&fixture);
    let created = first_turn_with_composer(&app, &fixture, "00000000-0000-4000-8000-00000000000f");
    assert!(created.created.snapshot.is_some());
    assert!(created.composer.is_none());
    assert!(
        matches!(
            created.turn,
            velune_application_api::FirstTurnOutcome::NotSent { .. }
        ),
        "{:?}",
        created.turn
    );
    assert!(
        !fixture
            .wire()
            .iter()
            .any(|row| row["method"] == "turn/start")
    );
    app.close(true).unwrap();
}

#[test]
fn temporary_first_turns_allocate_a_fresh_directory_on_the_execution_host() {
    let fixture = Fixture::codex_control("first-turn");
    let app = open_control_service(&fixture);
    let view = || ClientViewId("control-view".into());
    app.execute(
        view(),
        Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(&fixture, "synthetic"),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Managed { remote_root: None },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let create = |cwd, temporary| Command::CreateConversation {
        runtime_id: "synthetic".into(),
        cwd,
        temporary,
        project: None,
        selection: native_selection(),
    };
    let fixed = fixture.0.to_string_lossy().into_owned();
    assert!(
        app.execute(view(), create(Some(fixed.clone()), true))
            .is_err()
    );
    app.execute(view(), create(Some(fixed.clone()), false))
        .unwrap();
    app.execute(view(), create(None, true)).unwrap();
    let Response::CreateConversationWithTurn(first) = app
        .execute(
            view(),
            Command::CreateConversationWithTurn {
                runtime_id: "synthetic".into(),
                cwd: None,
                temporary: true,
                project: None,
                selection: native_selection(),
                first_turn: velune_application_api::FirstTurn {
                    submission_id: None,
                    target_runtime_id: "synthetic".into(),
                    turn: control_turn("synthetic input"),
                    composer: None,
                },
            },
        )
        .unwrap()
    else {
        panic!("first turn response")
    };
    assert!(first.created.snapshot.is_some());
    assert!(matches!(
        first.turn,
        velune_application_api::FirstTurnOutcome::Sent { .. }
    ));
    let wire = fixture.wire();
    let directories: Vec<_> = wire
        .iter()
        .filter(|line| line["method"] == "thread/start")
        .filter_map(|line| line["params"]["cwd"].as_str())
        .map(Path::new)
        .collect();
    assert_eq!(directories.len(), 3);
    assert_eq!(directories[0], Path::new(&fixed));
    assert_ne!(directories[1], directories[2]);
    for directory in &directories[1..] {
        assert!(directory.is_dir());
        assert!(directory.starts_with(&fixture.0));
        assert!(
            directory
                .parent()
                .unwrap()
                .ends_with("Documents/Velune/Temporary")
        );
    }
    app.close(true).unwrap();
}
