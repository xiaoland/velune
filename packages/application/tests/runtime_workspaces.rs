#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};
use velune_application::{
    ApplicationService, ClientViewId, Command, ExecutionContext, Options, Response,
};
use velune_application_api::{
    RuntimeKind, RuntimeWorkspace, RuntimeWorkspaceCatalog, WorkspaceExchangeMode,
    WorkspaceProvisionMode, WorkspaceProvisionOutcome, WorkspaceProvisionRequest,
    WorkspaceRemoveEffect,
    runtime_catalog::{AgentHarnessInput, AgentRuntime, HarnessHomePolicy, RuntimeEnvironmentSpec},
};
use velune_test_support::TempRoot;

fn open(root: &TempRoot) -> ApplicationService {
    ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap()
}

fn send(app: &ApplicationService, command: Command) -> Response {
    app.execute(ClientViewId("workspace-test".into()), command)
        .unwrap()
}

fn environment(id: &str, spec: RuntimeEnvironmentSpec) -> AgentRuntime {
    AgentRuntime {
        id: id.into(),
        name: id.into(),
        spec,
        environment_settings: Default::default(),
        built_in: false,
        enabled: true,
    }
}

fn save_environment(app: &ApplicationService, runtime: &AgentRuntime) {
    send(
        app,
        Command::UpsertAgentRuntime {
            runtime: runtime.clone(),
        },
    );
}

fn bind(app: &ApplicationService, root: &TempRoot, runtime_id: &str, id: &str) {
    send(
        app,
        Command::UpsertAgentHarness {
            harness: AgentHarnessInput {
                id: id.into(),
                name: id.into(),
                enabled: true,
                type_id: RuntimeKind::ClaudeCode,
                gateway_id: "default".into(),
                runtime_id: runtime_id.into(),
                home: HarnessHomePolicy::Existing {
                    path: path(&root.dir("harness-home")),
                },
                settings: BTreeMap::from([
                    ("binary".into(), path(&root.join("unused-claude"))),
                    ("agentDir".into(), path(&root.dir("history"))),
                ]),
                launch: None,
            },
        },
    );
}

fn path(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

fn list(app: &ApplicationService, runtime_id: &str) -> RuntimeWorkspaceCatalog {
    let Response::RuntimeWorkspaceCatalog(catalog) = send(
        app,
        Command::ListRuntimeWorkspaces {
            runtime_id: runtime_id.into(),
        },
    ) else {
        panic!("expected runtime workspace catalog");
    };
    assert_eq!(catalog.runtime_id, runtime_id);
    catalog
}

fn provision(
    app: &ApplicationService,
    runtime_id: &str,
    request: WorkspaceProvisionRequest,
) -> WorkspaceProvisionOutcome {
    let Response::RuntimeWorkspaceProvisioned(outcome) = send(
        app,
        Command::ProvisionRuntimeWorkspace {
            runtime_id: runtime_id.into(),
            request,
        },
    ) else {
        panic!("expected workspace provision result");
    };
    outcome
}

fn provisioned(
    app: &ApplicationService,
    runtime_id: &str,
    request: WorkspaceProvisionRequest,
) -> RuntimeWorkspace {
    let WorkspaceProvisionOutcome::Provisioned { workspace } = provision(app, runtime_id, request)
    else {
        panic!("expected a provisioned workspace");
    };
    workspace
}

fn create(runtime_path: &str) -> WorkspaceProvisionRequest {
    WorkspaceProvisionRequest::CreateDirectory {
        name: None,
        runtime_path: runtime_path.into(),
    }
}

fn clone_repo(target_path: &str) -> WorkspaceProvisionRequest {
    WorkspaceProvisionRequest::GitClone {
        name: None,
        repo_url: "https://example.org/team/repo.git".into(),
        target_path: target_path.into(),
        git_ref: Some("release/v1".into()),
    }
}

fn remove(app: &ApplicationService, runtime_id: &str, workspace_id: &str) {
    assert!(matches!(
        send(
            app,
            Command::RemoveRuntimeWorkspace {
                runtime_id: runtime_id.into(),
                workspace_id: workspace_id.into()
            }
        ),
        Response::RemoveRuntimeWorkspace
    ));
}

fn suggestions(
    app: &ApplicationService,
    harness_id: &str,
    workspace_name: &str,
) -> Option<Vec<String>> {
    let Response::ReadConfiguration(configuration) = send(app, Command::ReadConfiguration) else {
        panic!("expected configuration");
    };
    assert!(configuration.conversations.is_empty());
    configuration
        .working_directory_projects
        .get(harness_id)?
        .iter()
        .find(|project| project.name == workspace_name)
        .map(|project| project.directories.clone())
}

#[test]
fn runtime_workspace_cage_catalog_projects_every_root_then_refreshes_and_unbinds_without_deleting_files()
 {
    let root = TempRoot::new("application-workspace-cage");
    let cage = root.executable("cage", include_str!("fixtures/workspace-cage.py"));
    let first = path(&root.dir("first"));
    let second = path(&root.dir("second root"));
    let extra = path(&root.dir("extra"));
    let source = root.write("second root/source.txt", "keep me");
    let initial = vec![first.clone(), second.clone()];
    let reported_roots = vec![first.clone(), second.clone(), second.clone()];
    root.write(
        "projects.json",
        json!([{ "path": first, "name": "Existing", "folders": reported_roots }]).to_string(),
    );
    let app = open(&root);
    let id = "cage";
    save_environment(
        &app,
        &environment(
            id,
            RuntimeEnvironmentSpec::ClaudeCageLocal {
                cage_binary: path(&cage),
                managed_home_root: None,
                remote_resources_directory: Some(path(&root.dir("remote-resources"))),
            },
        ),
    );
    bind(&app, &root, id, "cage-a");
    bind(&app, &root, id, "cage-b");
    bind(&app, &root, "local", "unrelated");

    let catalog = list(&app, id);
    assert!(catalog.capabilities.can_list && catalog.capabilities.can_edit);
    assert_eq!(
        catalog.capabilities.remove_effect,
        WorkspaceRemoveEffect::UnbindKeepHostFiles
    );
    assert_eq!(catalog.workspaces.len(), 1);
    let workspace = &catalog.workspaces[0];
    assert_eq!(workspace.id, first);
    assert_eq!(workspace.exchange_mode, WorkspaceExchangeMode::HostMount);
    assert_eq!(
        workspace
            .roots
            .iter()
            .map(|r| r.runtime_path.clone())
            .collect::<Vec<_>>(),
        reported_roots
    );
    for root in &workspace.roots {
        assert_eq!(root.host_path.as_ref(), Some(&root.runtime_path));
    }
    for harness in ["cage-a", "cage-b"] {
        assert_eq!(
            suggestions(&app, harness, "Existing"),
            Some(initial.clone())
        );
    }
    assert_eq!(suggestions(&app, "unrelated", "Existing"), None);

    let paths = vec![first.clone(), second, extra];
    let mount = || WorkspaceProvisionRequest::HostMount {
        name: Some("Expanded".into()),
        host_paths: paths.clone(),
        existing_workspace_id: Some(first.clone()),
    };
    let checked = |command| {
        app.execute_checked(
            ClientViewId("workspace-revision".into()),
            ExecutionContext::default(),
            command,
        )
        .unwrap()
    };
    let before = checked(Command::ReadConfiguration).revision;
    let mount_command = || Command::ProvisionRuntimeWorkspace {
        runtime_id: id.into(),
        request: mount(),
    };
    root.touch("approval");
    let approval = checked(mount_command());
    assert!(matches!(
        approval.response,
        Response::RuntimeWorkspaceProvisioned(WorkspaceProvisionOutcome::ApprovalRequired { .. })
    ));
    assert_eq!(approval.revision, before);
    assert_eq!(suggestions(&app, "cage-a", "Existing"), Some(initial));
    assert_eq!(suggestions(&app, "cage-a", "Expanded"), None);
    fs::remove_file(root.join("approval")).unwrap();
    let success = checked(mount_command());
    let Response::RuntimeWorkspaceProvisioned(WorkspaceProvisionOutcome::Provisioned {
        workspace: expanded,
    }) = success.response
    else {
        panic!("expected a provisioned workspace");
    };
    assert!(success.revision.0 > before.0);
    assert_eq!(expanded.id, first);
    assert_eq!(suggestions(&app, "cage-b", "Expanded"), Some(paths.clone()));

    assert!(matches!(
        send(
            &app,
            Command::RefreshRuntimeWorkspace {
                runtime_id: id.into(),
                workspace_id: Some(first.clone())
            }
        ),
        Response::RefreshRuntimeWorkspace
    ));
    assert_eq!(suggestions(&app, "cage-a", "Expanded"), None);
    assert_eq!(suggestions(&app, "cage-a", "Refreshed"), Some(paths));
    remove(&app, id, &first);
    for harness in ["cage-a", "cage-b"] {
        assert_eq!(suggestions(&app, harness, "Refreshed"), None);
    }
    assert!(list(&app, id).workspaces.is_empty());
    assert_eq!(fs::read_to_string(source).unwrap(), "keep me");
    assert_eq!(
        root.read("mutations"),
        "project.save\nproject.save\nproject.refresh\nproject.remove\n"
    );
}

#[test]
fn runtime_workspace_ssh_and_ssh_only_cage_bookmarks_survive_restart_and_unbind_without_deleting_guest_files()
 {
    for ssh_only_cage in [false, true] {
        check_ssh_bookmark_lifecycle(ssh_only_cage);
    }
}

fn check_ssh_bookmark_lifecycle(ssh_only_cage: bool) {
    let root = TempRoot::new(if ssh_only_cage {
        "application-workspace-cage-ssh"
    } else {
        "application-workspace-ssh"
    });
    let ssh = root.executable("ssh", include_str!("fixtures/workspace-ssh.py"));
    root.executable("git", include_str!("fixtures/workspace-git.py"));
    let id = "ssh-guest";
    let remote_resources_directory = Some(path(&root.dir("remote-resources")));
    let spec = if ssh_only_cage {
        RuntimeEnvironmentSpec::ClaudeCage {
            binary: path(&ssh),
            destination: "mock".into(),
            port: None,
            managed_home_root: None,
            remote_resources_directory,
            cage_binary: None,
            profile_or_instance: None,
            allow_host_loopback_tunnel: false,
        }
    } else {
        RuntimeEnvironmentSpec::Ssh {
            binary: path(&ssh),
            destination: "mock".into(),
            port: None,
            managed_home_root: None,
            remote_resources_directory,
        }
    };
    let guest = environment(id, spec);
    let app = open(&root);
    save_environment(&app, &guest);
    bind(&app, &root, id, "ssh-harness");
    let catalog = list(&app, id);
    assert!(catalog.capabilities.can_list && catalog.capabilities.can_remove);
    assert_eq!(
        catalog.capabilities.remove_effect,
        WorkspaceRemoveEffect::UnbindKeepHostFiles
    );
    assert!(!catalog.capabilities.can_edit && !catalog.capabilities.can_refresh);
    assert_eq!(
        catalog.capabilities.provision_modes,
        [
            WorkspaceProvisionMode::CreateDirectory,
            WorkspaceProvisionMode::GitClone
        ],
    );
    assert!(catalog.workspaces.is_empty());

    let directory = path(&root.join("guest/new folder"));
    let checkout = path(&root.join("guest/checkout"));
    let created = provisioned(&app, id, create(&directory));
    assert_eq!(
        created.exchange_mode,
        WorkspaceExchangeMode::RemoteDirectory
    );
    assert!(created.roots[0].host_path.is_none());
    assert!(Path::new(&directory).is_dir());
    let bookmark = root.join("state/runtime-workspaces.json");
    let old_bookmark = fs::File::open(&bookmark).unwrap();
    let cloned = provisioned(&app, id, clone_repo(&checkout));
    assert_eq!(cloned.exchange_mode, WorkspaceExchangeMode::GitClone);
    assert!(Path::new(&checkout).is_dir());
    assert_eq!(
        serde_json::from_str::<Value>(&root.read("git-args.json")).unwrap(),
        json!([
            "clone",
            "--branch",
            "release/v1",
            "--",
            "https://example.org/team/repo.git",
            checkout
        ])
    );
    let metadata = fs::metadata(&bookmark).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    assert_ne!(metadata.ino(), old_bookmark.metadata().unwrap().ino());
    let old: Value = serde_json::from_reader(old_bookmark).unwrap();
    assert!(!old.to_string().contains(&checkout));
    assert_eq!(
        suggestions(&app, "ssh-harness", "checkout"),
        Some(vec![checkout.clone()])
    );
    let source = root.write("guest/new folder/source.txt", "keep me");
    app.close(false).unwrap();

    let reopened = open(&root);
    let mut workspaces = list(&reopened, id).workspaces;
    workspaces.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(workspaces, [cloned, created.clone()]);
    assert_eq!(
        suggestions(&reopened, "ssh-harness", "new folder"),
        Some(vec![directory.clone()])
    );
    remove(&reopened, id, &created.id);
    assert_eq!(suggestions(&reopened, "ssh-harness", "new folder"), None);
    assert_eq!(fs::read_to_string(source).unwrap(), "keep me");
    send(
        &reopened,
        Command::DeleteAgentHarness {
            harness_id: "ssh-harness".into(),
        },
    );
    send(
        &reopened,
        Command::DeleteAgentRuntime {
            runtime_id: id.into(),
        },
    );
    assert!(!fs::read_to_string(bookmark).unwrap().contains(&checkout));
    reopened.close(false).unwrap();

    let reopened = open(&root);
    save_environment(&reopened, &guest);
    assert!(list(&reopened, id).workspaces.is_empty());
    assert!(Path::new(&checkout).is_dir());
}

#[test]
fn runtime_workspace_cloudflare_inventory_and_provision_results_become_directory_suggestions() {
    use axum::{Json, Router, extract::Request, http::StatusCode, response::IntoResponse};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::{
        net::TcpListener,
        sync::{Arc, Mutex},
        thread,
    };

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint_url = format!("http://{}", listener.local_addr().unwrap());
    let directories = Arc::new(Mutex::new(vec!["existing project".to_owned()]));
    let router = Router::new().fallback(move |request: Request| {
        let directories = directories.clone();
        async move {
            let (parts, body) = request.into_parts();
            if parts.uri.path() != "/v1/sandboxes/isolated/exec" {
                return StatusCode::NOT_FOUND.into_response();
            }
            let body = axum::body::to_bytes(body, 128 * 1024).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            let args = body["argv"].as_array().unwrap();
            let loader = args.get(2).and_then(Value::as_str).unwrap_or_default();
            let mut directories = directories.lock().unwrap();
            let output = if args.get(3) == Some(&json!("/workspace")) {
                let source = STANDARD
                    .decode(body["stdin_base64"].as_str().unwrap())
                    .unwrap();
                assert!(
                    std::str::from_utf8(&source)
                        .unwrap()
                        .contains("os.scandir(sys.argv[1])")
                );
                serde_json::to_vec(&*directories).unwrap()
            } else if args[0] == "git" {
                assert_eq!(
                    body["argv"],
                    json!([
                        "git",
                        "clone",
                        "--branch",
                        "release/v1",
                        "--",
                        "https://example.org/team/repo.git",
                        "/workspace/checkout"
                    ])
                );
                assert_eq!(body["environment"]["GIT_TERMINAL_PROMPT"], "0");
                directories.push("checkout".into());
                Vec::new()
            } else if loader.contains("\"executable_metadata.py\"") {
                assert_eq!(args[0], "python3");
                assert_eq!(args[1], "-c");
                assert_eq!(args.len(), 5);
                assert!(args[3].as_str().unwrap().ends_with("/unused-claude"));
                assert_eq!(args[4], "native");
                let source = STANDARD
                    .decode(body["stdin_base64"].as_str().unwrap())
                    .unwrap();
                let size = format!("remaining = {}", source.len());
                assert!(loader.lines().any(|line| line.trim() == size));
                assert!(
                    std::str::from_utf8(&source)
                        .unwrap()
                        .contains("os.stat(sys.argv[1])")
                );
                b"missing\n".to_vec()
            } else if loader.contains("\"remote_bootstrap.py\"") {
                let frame = STANDARD
                    .decode(body["stdin_base64"].as_str().unwrap())
                    .unwrap();
                let frame = frame
                    .strip_prefix(velune_test_support::REMOTE_BOOTSTRAP.as_bytes())
                    .expect("Cloudflare bootstrap prefix");
                let Some(line) = frame.iter().position(|byte| *byte == b'\n') else {
                    return Json(json!({"exit_code":1})).into_response();
                };
                let input: Value = serde_json::from_slice(&frame[line + 1..]).unwrap();
                if input["operation"] != "mkdir" || input["path"] != "/workspace/new project" {
                    return Json(json!({"exit_code":1})).into_response();
                }
                directories.push("new project".into());
                Vec::new()
            } else {
                return Json(json!({"exit_code":1})).into_response();
            };
            Json(json!({"exit_code":0,"stdout_base64":STANDARD.encode(output)})).into_response()
        }
    });
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, router)
                    .with_graceful_shutdown(async {
                        let _ = stopped.await;
                    })
                    .await
                    .unwrap();
            });
    });

    let root = TempRoot::new("application-workspace-cloudflare");
    let app = open(&root);
    let id = "sandbox";
    save_environment(
        &app,
        &environment(
            id,
            RuntimeEnvironmentSpec::CloudflareSandbox {
                endpoint_url,
                sandbox_id: "isolated".into(),
                managed_home_root: None,
                remote_resources_directory: Some("/isolated/resources".into()),
            },
        ),
    );
    bind(&app, &root, id, "sandbox-harness");

    let catalog = list(&app, id);
    assert!(catalog.capabilities.can_list);
    assert_eq!(
        catalog.capabilities.remove_effect,
        WorkspaceRemoveEffect::Unsupported
    );
    let [existing] = catalog.workspaces.as_slice() else {
        panic!("expected one sandbox workspace");
    };
    assert_eq!(existing.id, "/workspace/existing project");
    assert_eq!(existing.exchange_mode, WorkspaceExchangeMode::CloudManaged);
    assert!(existing.roots[0].host_path.is_none());
    assert_eq!(
        suggestions(&app, "sandbox-harness", "existing project"),
        Some(vec![existing.id.clone()])
    );
    for (runtime_path, name, request, mode) in [
        (
            "/workspace/new project",
            "new project",
            create("/workspace/new project"),
            WorkspaceExchangeMode::CloudManaged,
        ),
        (
            "/workspace/checkout",
            "checkout",
            clone_repo("/workspace/checkout"),
            WorkspaceExchangeMode::GitClone,
        ),
    ] {
        let workspace = provisioned(&app, id, request);
        assert_eq!(workspace.exchange_mode, mode);
        assert_eq!(workspace.roots[0].runtime_path, runtime_path);
        assert!(workspace.roots[0].host_path.is_none());
        assert_eq!(
            suggestions(&app, "sandbox-harness", name),
            Some(vec![runtime_path.into()])
        );
    }
    assert_eq!(list(&app, id).workspaces.len(), 3);
    app.close(false).unwrap();
    stop.send(()).unwrap();
    server.join().unwrap();
}
