#![cfg(unix)]

use axum::{Json, Router, extract::Request, http::StatusCode, response::IntoResponse};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    net::TcpListener,
    os::unix::fs::symlink,
    path::Path,
    process::Stdio,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use velune_application::{
    ApplicationService, ClientView, ClientViewId, Command, Options, Response,
};
use velune_application_api::{
    AgentRuntime, Failure, FailureClass, LogicalWorkspace, LogicalWorkspaceInput,
    RuntimeEnvironmentKind, RuntimeEnvironmentSettings, RuntimeEnvironmentSpec,
    RuntimeInstanceLifecycle, WorkspaceCatalog, WorkspaceCommandRequest, WorkspaceCommandResult,
    WorkspaceDetachmentReceipt, WorkspaceProjection, WorkspaceProjectionOutcome,
    WorkspaceProvisionRequest, WorkspaceStorageCapability,
};
use velune_test_support::TempRoot;

#[path = "workspace_architecture/contract.rs"]
mod contract;
#[path = "workspace_architecture/projections.rs"]
mod projections;

const SANDBOX: &str = "sandbox";
const LOCAL: &str = "local";
const ENV_MARKER: &str = "synthetic-secret-env";
const INPUT_MARKER: &str = "synthetic-secret-input";

fn view() -> ClientViewId {
    ClientViewId("workspace-architecture".into())
}

fn open(root: &TempRoot) -> ApplicationService {
    ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap()
}

fn send(app: &ApplicationService, command: Command) -> Response {
    app.execute(view(), command).unwrap()
}

fn text(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn workspace(app: &ApplicationService, id: Option<String>) -> LogicalWorkspace {
    let Response::Workspace(workspace) = send(
        app,
        Command::UpsertWorkspace {
            workspace: LogicalWorkspaceInput {
                id,
                name: "  Velune project  ".into(),
                description: Some("Cross-runtime verification".into()),
                default_branch: Some("main".into()),
                repository_url: Some("https://example.org/fixture.git".into()),
            },
        },
    ) else {
        panic!("expected logical workspace")
    };
    assert_eq!(workspace.name, "Velune project");
    workspace
}

fn catalog(app: &ApplicationService) -> WorkspaceCatalog {
    let Response::WorkspaceCatalog(catalog) = send(app, Command::ListWorkspaces) else {
        panic!("expected workspace catalog")
    };
    catalog
}

fn attach(
    workspace_id: &str,
    runtime_id: &str,
    existing: Option<String>,
    provision: Option<WorkspaceProvisionRequest>,
) -> Command {
    Command::AttachWorkspaceProjection {
        workspace_id: workspace_id.into(),
        runtime_id: runtime_id.into(),
        runtime_workspace_id: existing,
        provision,
        branch: Some(" main ".into()),
        read_only: false,
    }
}

fn mkdir(path: &Path) -> WorkspaceProvisionRequest {
    WorkspaceProvisionRequest::CreateDirectory {
        name: None,
        runtime_path: text(path),
    }
}

fn attached(response: Response) -> WorkspaceProjection {
    let Response::WorkspaceProjection(WorkspaceProjectionOutcome::Attached {
        workspace,
        projection,
    }) = response
    else {
        panic!("expected an attached projection")
    };
    assert!(workspace.projections.contains(&projection));
    assert_eq!(projection.branch.as_deref(), Some("main"));
    projection
}

#[test]
fn ws_effect_workspace_preserves_creation_when_projection_save_fails() {
    let root = TempRoot::new("workspace-effect");
    let app = open(&root);
    let logical = workspace(&app, None);
    let directory = root.join("created-workspace");
    let file = root.join("state/workspaces.json");
    let saved = root.join("workspace-catalog-backup");
    fs::rename(&file, &saved).unwrap();
    fs::create_dir(&file).unwrap();
    let result = app.execute(
        view(),
        attach(&logical.id, LOCAL, None, Some(mkdir(&directory))),
    );
    assert!(
        directory.is_dir(),
        "the local creation must actually happen"
    );
    fs::remove_dir(&file).unwrap();
    fs::rename(saved, file).unwrap();
    let Ok(Response::WorkspaceProjection(WorkspaceProjectionOutcome::ProvisionedPending {
        recovery,
        ..
    })) = result
    else {
        panic!("creation evidence must survive projection failure");
    };
    assert_eq!(recovery.workspace.id, text(&directory));
    let marker = directory.join("retained");
    fs::write(&marker, "original directory").unwrap();
    let projection = attached(send(
        &app,
        attach(
            &logical.id,
            LOCAL,
            None,
            Some(WorkspaceProvisionRequest::Recover { recovery }),
        ),
    ));
    assert_eq!(projection.runtime_workspace_id, text(&directory));
    assert_eq!(fs::read_to_string(marker).unwrap(), "original directory");
    assert_eq!(
        catalog(&app).workspaces[0].created_at_unix_ms,
        logical.created_at_unix_ms
    );
}

#[test]
fn ws_effect_detachment_recovery_only_cleans_the_old_projection() {
    let root = TempRoot::new("workspace-detachment-effect");
    let app = open(&root);
    let logical = workspace(&app, None);
    let directory = root.dir("mounted-workspace");
    let cage = root.executable("cage", include_str!("fixtures/workspace-cage.py"));
    let projects =
        json!([{"path": text(&directory), "name": "Existing", "folders": [text(&directory)]}])
            .to_string();
    root.write("projects.json", &projects);
    send(
        &app,
        Command::UpsertAgentRuntime {
            runtime: AgentRuntime {
                enabled: true,
                id: "cage".into(),
                name: "Cage".into(),
                built_in: false,
                environment_settings: Default::default(),
                spec: RuntimeEnvironmentSpec::ClaudeCageLocal {
                    cage_binary: text(&cage),
                    managed_home_root: None,
                    remote_resources_directory: None,
                },
            },
        },
    );
    let project = attached(send(
        &app,
        attach(&logical.id, "cage", Some(text(&directory)), None),
    ));
    let detach = |recovery| Command::DetachWorkspaceProjection {
        workspace_id: logical.id.clone(),
        projection_id: project.projection_id.clone(),
        remove_runtime_workspace: true,
        recovery,
    };
    let file = root.join("state/workspaces.json");
    let saved = root.join("workspace-catalog-backup");
    fs::rename(&file, &saved).unwrap();
    fs::create_dir(&file).unwrap();
    let result = app.execute(view(), detach(None));
    assert_eq!(root.read("projects.json"), "[]");
    fs::remove_dir(&file).unwrap();
    fs::rename(saved, file).unwrap();
    let Ok(Response::WorkspaceDetachment(WorkspaceDetachmentReceipt::Pending {
        recovery,
        effect: velune_application_api::WorkspaceDetachmentEffect::NativeRemoved,
        ..
    })) = result
    else {
        panic!("the removed mount needs a receipt");
    };
    root.write("projects.json", &projects);
    let failure = app
        .execute(view(), detach(Some(recovery.clone())))
        .err()
        .expect("a restored mount must block stale recovery");
    assert_eq!(failure.class(), FailureClass::Stale);
    assert_eq!(root.read("projects.json"), projects);
    root.write("projects.json", "[]");
    assert!(matches!(
        send(&app, detach(Some(recovery))),
        Response::WorkspaceDetachment(WorkspaceDetachmentReceipt::Committed { workspace, .. })
            if workspace.projections.is_empty()
    ));
    assert_eq!(root.read("mutations"), "project.remove\n");
    assert!(directory.is_dir());
}

fn request(id: Option<&str>, runtime_id: &str, script: &str) -> WorkspaceCommandRequest {
    WorkspaceCommandRequest {
        workspace_id: id.map(str::to_owned),
        runtime_id: runtime_id.into(),
        runtime_path: None,
        argv: vec!["/bin/sh".into(), "-c".into(), script.into()],
        environment: Default::default(),
        timeout_ms: Some(5000),
        stdin: None,
    }
}

fn run(
    app: &ApplicationService,
    request: WorkspaceCommandRequest,
) -> Result<WorkspaceCommandResult, Failure> {
    let Response::RuntimeCommand(output) =
        app.execute(view(), Command::RunRuntimeCommand { request })?
    else {
        panic!("expected a command result")
    };
    Ok(output)
}

fn save_sandbox(app: &ApplicationService, endpoint_url: String, name: &str) {
    send(
        app,
        Command::UpsertAgentRuntime {
            runtime: AgentRuntime {
                enabled: true,
                id: SANDBOX.into(),
                name: name.into(),
                built_in: false,
                spec: RuntimeEnvironmentSpec::CloudflareSandbox {
                    endpoint_url,
                    sandbox_id: "fixture".into(),
                    managed_home_root: None,
                    remote_resources_directory: None,
                },
                environment_settings: Default::default(),
            },
        },
    );
}

fn mock_sandbox() -> (
    String,
    mpsc::Receiver<()>,
    Arc<tokio::sync::Notify>,
    mpsc::Sender<()>,
    thread::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (inventory_started, started) = mpsc::channel();
    let gate = Arc::new(tokio::sync::Notify::new());
    let worker_gate = gate.clone();
    let router = Router::new().fallback(move |request: Request| {
        let inventory_started = inventory_started.clone();
        let gate = worker_gate.clone();
        async move {
            let (parts, body) = request.into_parts();
            if parts.uri.path() != "/v1/sandboxes/fixture/exec" {
                return StatusCode::NOT_FOUND.into_response();
            }
            let body = axum::body::to_bytes(body, 256 * 1024).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            let argv = body["argv"].as_array().unwrap();
            let stdout = if argv.get(3) == Some(&json!("/workspace")) {
                inventory_started.send(()).unwrap();
                gate.notified().await;
                br#"["inventory"]"#.to_vec()
            } else {
                let argv = argv
                    .iter()
                    .map(|value| value.as_str().unwrap())
                    .collect::<Vec<_>>();
                assert_eq!(argv[0], "python3");
                let mut child = velune_process::command(argv[0])
                    .args(&argv[1..])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                let input = STANDARD
                    .decode(body["stdin_base64"].as_str().unwrap())
                    .unwrap();
                child.stdin.take().unwrap().write_all(&input).unwrap();
                let output = child.wait_with_output().unwrap();
                assert!(output.status.success());
                output.stdout
            };
            Json(json!({"exit_code":0,"stdout_base64":STANDARD.encode(stdout)})).into_response()
        }
    });
    let (stop, stopped) = mpsc::channel();
    let server = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        tokio::task::spawn_blocking(move || stopped.recv())
                            .await
                            .unwrap()
                            .ok();
                    })
                    .await
                    .unwrap();
            });
    });
    (url, started, gate, stop, server)
}

#[test]
fn workspace_approval_and_invalid_inputs_leave_catalog_untouched() {
    let root = TempRoot::new("workspace-approval");
    let app = open(&root);
    let logical = workspace(&app, Some("approval-workspace".into()));
    let local = root.dir("approved later");
    let state = root.join("state/workspaces.json");
    let original = fs::read(&state).unwrap();
    for (id, provision) in [(None, None), (Some(text(&local)), Some(mkdir(&local)))] {
        assert_eq!(
            app.execute(view(), attach(&logical.id, LOCAL, id, provision))
                .err()
                .unwrap()
                .class(),
            FailureClass::Defect
        );
    }
    for (id, class, field) in [
        (Some("../bad-id".into()), FailureClass::Defect, None),
        (None, FailureClass::RejectedInput, Some("名称")),
    ] {
        let failure = app
            .execute(
                view(),
                Command::UpsertWorkspace {
                    workspace: LogicalWorkspaceInput {
                        id,
                        name: " ".into(),
                        description: None,
                        default_branch: None,
                        repository_url: None,
                    },
                },
            )
            .err()
            .unwrap();
        assert_eq!(
            (failure.class(), failure.rejected_field.as_deref()),
            (class, field)
        );
    }
    let failure = run(&app, request(None, LOCAL, "exit 0")).err().unwrap();
    assert_eq!(failure.class(), FailureClass::RejectedInput);
    assert_eq!(failure.rejected_field.as_deref(), Some("路径"));
    let cage = root.executable("cage", include_str!("fixtures/workspace-cage.py"));
    root.write(
        "projects.json",
        json!([{"path": text(&local), "name": "Existing", "folders": [text(&local)]}]).to_string(),
    );
    let source = root.write("approved later/source.txt", "keep this file");
    root.touch("approval");
    send(
        &app,
        Command::UpsertAgentRuntime {
            runtime: AgentRuntime {
                enabled: true,
                id: "cage".into(),
                name: "Cage".into(),
                built_in: false,
                environment_settings: Default::default(),
                spec: RuntimeEnvironmentSpec::ClaudeCageLocal {
                    cage_binary: text(&cage),
                    managed_home_root: None,
                    remote_resources_directory: None,
                },
            },
        },
    );
    let response = send(
        &app,
        attach(
            &logical.id,
            "cage",
            None,
            Some(WorkspaceProvisionRequest::HostMount {
                name: Some("Pending".into()),
                host_paths: vec![text(&local)],
                existing_workspace_id: None,
            }),
        ),
    );
    assert!(matches!(
        response,
        Response::WorkspaceProjection(WorkspaceProjectionOutcome::ApprovalRequired { .. })
    ));
    assert_eq!(fs::read(&state).unwrap(), original);

    let projection = attached(send(
        &app,
        attach(&logical.id, "cage", Some(text(&local)), None),
    ));
    assert!(matches!(send(&app, Command::DetachWorkspaceProjection {
        workspace_id: logical.id, projection_id: projection.projection_id, remove_runtime_workspace: true, recovery: None,
    }), Response::WorkspaceDetachment(WorkspaceDetachmentReceipt::Committed { workspace, .. }) if workspace.projections.is_empty()));
    assert_eq!(fs::read_to_string(source).unwrap(), "keep this file");
    assert_eq!(
        fs::read_to_string(root.join("mutations")).unwrap(),
        "project.save\nproject.remove\n"
    );
    app.close(false).unwrap();
}

#[test]
fn workspace_future_schema_is_preserved_and_v13_inventory_stays_available() {
    let root = TempRoot::new("workspace-future-schema");
    let app = open(&root);
    let logical = workspace(&app, None);
    let snapshot = br#"{"schemaVersion":99,"opaqueFutureData":["must","survive"]}"#;
    let path = root.join("state/workspaces.json");
    fs::write(&path, snapshot).unwrap();

    let delete = || Command::DeleteWorkspace {
        workspace_id: logical.id.clone(),
    };
    assert_eq!(
        app.execute(view(), delete()).err().unwrap().class(),
        FailureClass::Unsupported
    );
    assert_eq!(fs::read(&path).unwrap(), snapshot);
    app.close(false).unwrap();
    let app = open(&root);
    assert_eq!(
        app.execute(view(), Command::ListWorkspaces)
            .err()
            .unwrap()
            .class(),
        FailureClass::Unsupported
    );
    assert_eq!(
        app.execute(view(), delete()).err().unwrap().class(),
        FailureClass::Unsupported
    );
    assert!(matches!(
        send(
            &app,
            Command::ListRuntimeWorkspaces {
                runtime_id: LOCAL.into()
            }
        ),
        Response::RuntimeWorkspaceCatalog(_)
    ));
    assert_eq!(fs::read(&path).unwrap(), snapshot);
    app.close(false).unwrap();
}

#[test]
fn workspace_command_cancellation_frees_owner_and_hides_private_diagnostics() {
    let root = TempRoot::new("workspace-command-cancel");
    let app = open(&root);
    let local = root.dir("runtime command");
    let marker = local.join("started");
    let mut running = request(None, LOCAL, "printf 'started' > started; sleep 30 & wait");
    running.runtime_path = Some(text(&local));
    running.timeout_ms = Some(10_000);
    let flag = velune_application::SubmissionCancellation::default();
    let worker_flag = flag.clone();
    let service = app.clone();
    let child = thread::spawn(move || {
        service.submit(
            ClientView::Primary(view()),
            Command::RunRuntimeCommand { request: running },
            Some(worker_flag),
        )
    });
    let until = Instant::now() + Duration::from_secs(3);
    while !marker.is_file() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(catalog(&app).workspaces.is_empty());
    flag.cancel();
    let error = child.join().unwrap().err().unwrap();
    assert_eq!(error.code, "cancelled");

    for program in ["/unavailable/command", "/bin/sh"] {
        let mut command = request(None, LOCAL, "exit 0");
        command.argv[0] = program.into();
        command.runtime_path = Some(text(&local));
        command.environment.insert(
            "SECRETS".into(),
            if program == "/bin/sh" {
                format!("{ENV_MARKER}\0")
            } else {
                ENV_MARKER.into()
            },
        );
        command.stdin = Some(INPUT_MARKER.into());
        let error = run(&app, command).unwrap_err();
        assert!(!format!("{error:?}").contains("synthetic-secret"));
    }
    app.close(false).unwrap();
}
