use super::*;
use velune_application_api::{
    ComposerContextKey, ComposerInputContent, ComposerInputOperation,
    ComposerSubmissionRegistration, ComposerSubmissionStatus,
};

const TRACKED_INPUT: &str = "00000000-0000-4000-8000-000000000101";
const TRACKED_NONCE: &str = "00000000-0000-4000-8000-000000000102";

fn configure(fixture: &Fixture, app: &ApplicationService, view: &ClientViewId) {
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
}

fn open_fixture() -> (Fixture, ApplicationService, ClientViewId) {
    let fixture = Fixture::new();
    let app = ApplicationService::open(Options {
        home_directory: fixture.0.join("app"),
        resources_directory: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap();
    let view = ClientViewId("tracked-view".into());
    configure(&fixture, &app, &view);
    (fixture, app, view)
}

fn open_tracked_conversation() -> (Fixture, ApplicationService, ClientViewId, String) {
    let (fixture, app, view) = open_fixture();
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
    (fixture, app, view, id)
}

fn manage(
    app: &ApplicationService,
    view: &ClientViewId,
    operation: ComposerInputOperation,
) -> velune_application_api::ComposerInputUpdate {
    let Response::ManageComposerInputs(update) = app
        .execute(view.clone(), Command::ManageComposerInputs { operation })
        .unwrap()
    else {
        panic!("composer response")
    };
    update
}

fn write_input(
    app: &ApplicationService,
    view: &ClientViewId,
    context: ComposerContextKey,
    text: &str,
) -> (String, u64, ComposerInputContent) {
    let content = ComposerInputContent {
        text: text.into(),
        attachments: vec![],
    };
    let ensured = manage(
        app,
        view,
        ComposerInputOperation::Ensure {
            context: context.clone(),
            input_id: TRACKED_INPUT.into(),
            seed: content.clone(),
        },
    );
    let state = ensured.state.unwrap();
    let binding = state
        .bindings
        .iter()
        .find(|binding| binding.context == context)
        .unwrap();
    let input = state
        .inputs
        .iter()
        .find(|input| input.id == binding.input_id)
        .unwrap();
    manage(
        app,
        view,
        ComposerInputOperation::Save {
            input_id: input.id.clone(),
            expected_revision: Some(input.revision),
            content: content.clone(),
        },
    );
    let state = manage(
        app,
        view,
        ComposerInputOperation::Read {
            since_revision: None,
        },
    )
    .state
    .unwrap();
    let input = state
        .inputs
        .iter()
        .find(|input| input.id == binding.input_id)
        .unwrap();
    (input.id.clone(), input.revision, content)
}

fn register_input(
    app: &ApplicationService,
    view: &ClientViewId,
    context: ComposerContextKey,
    input_id: String,
    expected_revision: u64,
    content: ComposerInputContent,
) -> String {
    let submission_id = velune_application_api::composer_submission_id(TRACKED_NONCE.into());
    let registered = manage(
        app,
        view,
        ComposerInputOperation::RegisterSubmission {
            registration: ComposerSubmissionRegistration {
                submission_id: submission_id.clone(),
                context,
                input_id,
                expected_revision,
                content,
            },
        },
    );
    assert_eq!(
        registered.submission.unwrap().status,
        ComposerSubmissionStatus::Registered
    );
    submission_id
}

fn composer_owner(app: &ApplicationService, view: &ClientViewId) -> String {
    let Response::ReadComposerOwner(owner) = app
        .execute(view.clone(), Command::ReadComposerOwner)
        .unwrap()
    else {
        panic!("composer owner")
    };
    owner
}

fn register_original(
    app: &ApplicationService,
    view: &ClientViewId,
    conversation_id: &str,
    text: &str,
) -> String {
    let context = ComposerContextKey::Conversation {
        owner_id: composer_owner(app, view),
        conversation_id: conversation_id.into(),
    };
    let (input_id, revision, content) = write_input(app, view, context.clone(), text);
    register_input(app, view, context, input_id, revision, content)
}

fn send_command(conversation_id: &str, submission_id: Option<String>, text: &str) -> Command {
    Command::SendTurn {
        submission_id,
        source_runtime_id: "synthetic".into(),
        conversation_id: conversation_id.into(),
        target_runtime_id: "synthetic".into(),
        selection: None,
        turn: crate::ComposedTurn {
            ignore_daily_limit: false,
            text: text.into(),
            effort: None,
            permission_mode: None,
            attachments: Vec::new(),
        },
    }
}

fn wait_for_status(
    app: &ApplicationService,
    view: &ClientViewId,
    submission_id: &str,
    expected: ComposerSubmissionStatus,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let update = manage(
            app,
            view,
            ComposerInputOperation::QuerySubmission {
                submission_id: submission_id.into(),
                original: None,
            },
        );
        let status = update.submission.unwrap().status;
        if status == expected {
            return;
        }
        assert!(Instant::now() < deadline, "submission stayed {status:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn expect_failure(result: Result<Response, Failure>) -> Failure {
    match result {
        Ok(_) => panic!("command must fail"),
        Err(error) => error,
    }
}

fn wire_lines(fixture: &Fixture) -> Vec<String> {
    fs::read_to_string(fixture.0.join("steer-wire"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn accepted_tracked_send_is_settled_once_and_duplicate_send_does_not_dispatch() {
    let (fixture, app, view, conversation) = open_tracked_conversation();
    let submission = register_original(&app, &view, &conversation, "tracked accepted");
    let Response::SendTurn(_) = app
        .execute(
            view.clone(),
            send_command(&conversation, Some(submission.clone()), "tracked accepted"),
        )
        .unwrap()
    else {
        panic!("send response")
    };
    wait_for_status(&app, &view, &submission, ComposerSubmissionStatus::Accepted);
    let before = wire_lines(&fixture);
    assert!(before.iter().any(|line| line == "tracked accepted"));
    let error = expect_failure(app.execute(
        view.clone(),
        send_command(&conversation, Some(submission), "tracked accepted"),
    ));
    assert_eq!(error.code, "message_delivery_accepted");
    assert_eq!(wire_lines(&fixture), before);
    app.close(true).unwrap();
}

#[test]
fn unregistered_send_is_not_dispatched_and_is_sealed_not_sent() {
    let (fixture, app, view, conversation) = open_tracked_conversation();
    let submission = velune_application_api::composer_submission_id(TRACKED_NONCE.into());
    let error = expect_failure(app.execute(
        view.clone(),
        send_command(&conversation, Some(submission.clone()), "must not dispatch"),
    ));
    assert_eq!(error.code, "submission_not_dispatched");
    assert!(
        !wire_lines(&fixture)
            .iter()
            .any(|line| line == "must not dispatch")
    );
    wait_for_status(&app, &view, &submission, ComposerSubmissionStatus::NotSent);
    app.close(true).unwrap();
}

#[test]
fn definite_dispatch_failure_restores_the_original_input() {
    let (fixture, app, view, conversation) = open_tracked_conversation();
    let submission = register_original(&app, &view, &conversation, "restore after rejection");
    let error = expect_failure(app.execute(
        view.clone(),
        send_command(
            "missing-conversation",
            Some(submission.clone()),
            "restore after rejection",
        ),
    ));
    assert_ne!(error.class(), FailureClass::OutcomeUnknown);
    wait_for_status(&app, &view, &submission, ComposerSubmissionStatus::NotSent);
    let update = manage(
        &app,
        &view,
        ComposerInputOperation::Read {
            since_revision: None,
        },
    );
    let state = update.state.unwrap();
    let input = state
        .inputs
        .iter()
        .find(|input| input.id == TRACKED_INPUT)
        .unwrap();
    assert_eq!(input.content.text, "restore after rejection");
    assert!(
        !wire_lines(&fixture)
            .iter()
            .any(|line| line == "restore after rejection")
    );
    app.close(true).unwrap();
}

#[test]
fn remote_clients_may_query_but_not_forge_dispatch_conclusions() {
    let (_fixture, app, view, _conversation) = open_tracked_conversation();
    let submission = velune_application_api::composer_submission_id(TRACKED_NONCE.into());
    for operation in [
        ComposerInputOperation::BeginSubmission {
            submission_id: submission.clone(),
        },
        ComposerInputOperation::ResolveSubmission {
            submission_id: submission.clone(),
            status: ComposerSubmissionStatus::Accepted,
            conversation_id: None,
            queued: None,
        },
    ] {
        let error = match app.execute_checked(
            view.clone(),
            ExecutionContext::default(),
            Command::ManageComposerInputs { operation },
        ) {
            Ok(_) => panic!("remote conclusion must be rejected"),
            Err(error) => error,
        };
        assert_eq!(error.message, "发送结论由宿主确定");
    }
    let Response::ManageComposerInputs(update) = app
        .execute_checked(
            view.clone(),
            ExecutionContext::default(),
            Command::ManageComposerInputs {
                operation: ComposerInputOperation::QuerySubmission {
                    submission_id: submission,
                    original: None,
                },
            },
        )
        .unwrap()
        .response
    else {
        panic!("query response")
    };
    assert_eq!(
        update.submission.unwrap().status,
        ComposerSubmissionStatus::NotSent
    );
    app.close(true).unwrap();
}

#[test]
fn first_turn_that_cannot_associate_settles_not_sent_before_dispatch() {
    let (fixture, app, view) = open_fixture();
    let text = "first turn must not dispatch";
    let (input_id, revision, content) =
        write_input(&app, &view, ComposerContextKey::NewConversation, text);
    let submission = register_input(
        &app,
        &view,
        ComposerContextKey::NewConversation,
        input_id.clone(),
        revision,
        content,
    );
    let Response::CreateConversationWithTurn(result) = app
        .execute(
            view.clone(),
            Command::CreateConversationWithTurn {
                runtime_id: "synthetic".into(),
                cwd: Some(fixture.0.to_string_lossy().into_owned()),
                temporary: false,
                project: None,
                selection: None,
                first_turn: velune_application_api::FirstTurn {
                    submission_id: Some(submission.clone()),
                    target_runtime_id: "synthetic".into(),
                    turn: crate::ComposedTurn {
                        ignore_daily_limit: false,
                        text: text.into(),
                        effort: None,
                        permission_mode: None,
                        attachments: Vec::new(),
                    },
                    composer: Some(velune_application_api::FirstTurnComposer {
                        input_id: input_id.clone(),
                        owner_id: "broken-owner".into(),
                        choices: None,
                        source_draft_id: None,
                    }),
                },
            },
        )
        .unwrap()
    else {
        panic!("first-turn response")
    };
    assert!(matches!(
        result.turn,
        velune_application_api::FirstTurnOutcome::NotSent { .. }
    ));
    wait_for_status(&app, &view, &submission, ComposerSubmissionStatus::NotSent);
    assert!(!wire_lines(&fixture).iter().any(|line| line == text));
    let state = manage(
        &app,
        &view,
        ComposerInputOperation::Read {
            since_revision: None,
        },
    )
    .state
    .unwrap();
    assert_eq!(
        state
            .inputs
            .iter()
            .find(|input| input.id == input_id)
            .unwrap()
            .content
            .text,
        text
    );
    app.close(true).unwrap();
}

#[test]
fn settlement_write_failure_stays_dispatching_then_retries_to_accepted() {
    let (fixture, app, view, conversation) = open_tracked_conversation();
    let submission = register_original(&app, &view, &conversation, "hold submission receipt");
    let retries = crate::service::tracked_submission::settlement_retry_count();
    let pending = request_later(
        &app,
        "tracked-view",
        send_command(
            &conversation,
            Some(submission.clone()),
            "hold submission receipt",
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fixture.0.join("submission-hold-entered").exists() {
        assert!(
            Instant::now() < deadline,
            "synthetic helper did not hold the receipt"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let composer = fixture.0.join("app").join("composer-inputs.json");
    let obstruction = crate::repository::commit_failure_path(&composer);
    fs::create_dir(&obstruction).unwrap();
    fs::write(fixture.0.join("submission-hold-release"), []).unwrap();
    let Response::SendTurn(_) = pending
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap()
    else {
        panic!("send response")
    };
    while crate::service::tracked_submission::settlement_retry_count() == retries {
        assert!(
            Instant::now() < deadline,
            "settlement failure was not observed"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let update = manage(
        &app,
        &view,
        ComposerInputOperation::QuerySubmission {
            submission_id: submission.clone(),
            original: None,
        },
    );
    assert_eq!(
        update.submission.unwrap().status,
        ComposerSubmissionStatus::Dispatching,
        "a live host must not convert an unwritten receipt into Unknown"
    );
    fs::remove_dir(&obstruction).unwrap();
    wait_for_status(&app, &view, &submission, ComposerSubmissionStatus::Accepted);
    app.close(true).unwrap();
}

#[cfg(target_os = "linux")]
fn receipt_thread_count() -> usize {
    fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|entry| fs::read_to_string(entry.ok()?.path().join("comm")).ok())
        .filter(|name| name.trim_end() == "velune-submission-receipt")
        .count()
}

#[cfg(target_os = "linux")]
#[test]
fn waiting_for_a_send_receipt_does_not_create_a_thread_per_message() {
    let (fixture, app, view, conversation) = open_tracked_conversation();
    let submission = register_original(&app, &view, &conversation, "hold submission receipt");
    let pending = request_later(
        &app,
        "tracked-view",
        send_command(
            &conversation,
            Some(submission.clone()),
            "hold submission receipt",
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !fixture.0.join("submission-hold-entered").exists() {
        assert!(
            Instant::now() < deadline,
            "synthetic helper did not hold the receipt"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        receipt_thread_count(),
        0,
        "receipt settlement must use the owner queue, not a thread per message"
    );
    fs::write(fixture.0.join("submission-hold-release"), []).unwrap();
    let response = pending
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(matches!(response, Response::SendTurn(_)));
    wait_for_status(&app, &view, &submission, ComposerSubmissionStatus::Accepted);
    app.close(true).unwrap();
}

#[test]
fn submission_queries_do_not_reread_the_restart_ledger_without_queue_change() {
    let (fixture, app, view, _conversation) = open_tracked_conversation();
    let (input_id, revision, content) = write_input(
        &app,
        &view,
        ComposerContextKey::NewConversation,
        "unknown without queue evidence",
    );
    let submission = register_input(
        &app,
        &view,
        ComposerContextKey::NewConversation,
        input_id,
        revision,
        content,
    );
    manage(
        &app,
        &view,
        ComposerInputOperation::BeginSubmission {
            submission_id: submission.clone(),
        },
    );
    manage(
        &app,
        &view,
        ComposerInputOperation::ResolveSubmission {
            submission_id: submission.clone(),
            status: ComposerSubmissionStatus::Unknown,
            conversation_id: None,
            queued: None,
        },
    );
    let home = fixture.0.join("app");
    let startup_deadline = Instant::now() + Duration::from_secs(5);
    while crate::local::restart_resume::ledger_read_count(&home) == 0 {
        assert!(
            Instant::now() < startup_deadline,
            "the initial restart ledger load did not finish"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let reads = crate::local::restart_resume::ledger_read_count(&home);
    let scans = crate::service::tracked_submission::submission_evidence_scan_count(&home);
    for _ in 0..6 {
        app.session_waker.wake_by_ref();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while crate::service::tracked_submission::submission_evidence_scan_count(&home) == scans {
        assert!(
            Instant::now() < deadline,
            "the test session event did not reach the submission evidence scan"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        crate::local::restart_resume::ledger_read_count(&home),
        reads,
        "session events must not reread the ledger without queue evidence changes"
    );
    app.close(true).unwrap();
}
