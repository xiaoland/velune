use super::*;

#[test]
fn d07_ssh_projection_cannot_run_on_the_rebound_target() {
    const RUNTIME: &str = "rebind-ssh";
    const GUEST_PATH: &str = "/fixture/workspace";
    let root = TempRoot::new("workspace-rebind-ssh");
    let ssh = root.executable("ssh", include_str!("../fixtures/workspace-ssh-targets.py"));
    root.write(
        "bootstrap-source",
        velune_test_support::REMOTE_BOOTSTRAP.as_bytes(),
    );
    root.write("target-a/workspace/marker", "A");
    root.write("target-b/workspace/marker", "B");
    let app = open(&root);
    let save_runtime = |app: &ApplicationService, destination: &str, name: &str| {
        send(
            app,
            Command::UpsertAgentRuntime {
                runtime: AgentRuntime {
                    enabled: true,
                    id: RUNTIME.into(),
                    name: name.into(),
                    built_in: false,
                    environment_settings: Default::default(),
                    spec: RuntimeEnvironmentSpec::Ssh {
                        binary: text(&ssh),
                        destination: destination.into(),
                        port: None,
                        managed_home_root: None,
                        remote_resources_directory: None,
                    },
                },
            },
        );
    };
    save_runtime(&app, "target-a", "A");
    let logical = workspace(&app, None);
    let projection = attached(send(
        &app,
        attach(
            &logical.id,
            RUNTIME,
            None,
            Some(mkdir(Path::new(GUEST_PATH))),
        ),
    ));
    let mut read_request = request(Some(&logical.id), RUNTIME, "/bin/cat marker");
    read_request.runtime_path = Some(GUEST_PATH.into());
    let read_marker = |app: &ApplicationService| run(app, read_request.clone());
    let before = read_marker(&app).unwrap();
    assert_eq!(before.exit_code, 0);
    assert_eq!(before.resolved_cwd, GUEST_PATH);
    assert_eq!(before.stdout, "A");
    assert!(root.exists("target-a/command-received"));

    save_runtime(&app, "target-a", "A renamed");
    assert!(catalog(&app).workspaces[0].projections[0].runtime_available);
    save_runtime(&app, "target-b", "B");
    let current = &catalog(&app).workspaces[0].projections[0];
    assert_eq!(current.projection_id, projection.projection_id);
    let outcome = read_marker(&app);
    let reached_b = root.exists("target-b/command-received");
    let receipt = outcome
        .as_ref()
        .map(|output| (output.exit_code, output.stdout.as_str()))
        .map_err(|failure| failure.class());
    app.close(false).unwrap();
    assert_eq!(
        (current.runtime_available, receipt, reached_b),
        (false, Err(FailureClass::Stale), false),
        "D07: old SSH projection after target rebind",
    );

    let app = open(&root);
    assert!(!catalog(&app).workspaces[0].projections[0].runtime_available);
    save_runtime(&app, "target-a", "A restored");
    assert_eq!(
        read_marker(&app).err().unwrap().class(),
        FailureClass::Stale
    );
    save_runtime(&app, "target-b", "B restored");
    let reconnected = attached(send(
        &app,
        attach(
            &logical.id,
            RUNTIME,
            None,
            Some(mkdir(Path::new(GUEST_PATH))),
        ),
    ));
    assert_ne!(reconnected.projection_id, projection.projection_id);
    assert_eq!(
        catalog(&app).workspaces[0].projections,
        std::slice::from_ref(&reconnected)
    );
    assert_eq!(read_marker(&app).unwrap().stdout, "B");
    app.close(false).unwrap();

    let app = open(&root);
    assert_eq!(read_marker(&app).unwrap().stdout, "B");
    send(
        &app,
        Command::DeleteAgentRuntime {
            runtime_id: RUNTIME.into(),
        },
    );
    save_runtime(&app, "target-b", "B recreated");
    assert_eq!(
        read_marker(&app).err().unwrap().class(),
        FailureClass::Stale
    );
    assert!(matches!(send(&app, Command::DetachWorkspaceProjection {
        workspace_id: logical.id, projection_id: reconnected.projection_id, remove_runtime_workspace: false, recovery: None,
    }), Response::WorkspaceDetachment(WorkspaceDetachmentReceipt::Committed { workspace, .. }) if workspace.projections.is_empty()));
    assert_eq!(root.read("target-b/workspace/marker"), "B");
    app.close(false).unwrap();
}

#[test]
fn d07_legacy_remote_projections_read_as_pending_without_rewriting_the_file() {
    let root = TempRoot::new("workspace-projection-v1");
    let app = open(&root);
    let logical = workspace(&app, None);
    let path = root.dir("same-path");
    let local = attached(send(
        &app,
        attach(&logical.id, LOCAL, None, Some(mkdir(&path))),
    ));
    save_sandbox(&app, "http://127.0.0.1:9".into(), "Synthetic sandbox");
    app.close(false).unwrap();

    let state = root.join("state/workspaces.json");
    let mut legacy: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    legacy["schemaVersion"] = json!(1);
    legacy.as_object_mut().unwrap().remove("projectionOwners");
    let mut remote = local.clone();
    remote.projection_id = "legacy-remote".into();
    remote.runtime_id = SANDBOX.into();
    remote.runtime_kind = Some(RuntimeEnvironmentKind::CloudflareSandbox);
    let mut removed = remote.clone();
    removed.projection_id = "legacy-missing".into();
    removed.runtime_id = "removed-sandbox".into();
    legacy["workspaces"][&logical.id]["projections"] = json!([local, remote, removed]);
    let bytes = serde_json::to_vec(&legacy).unwrap();
    fs::write(&state, &bytes).unwrap();

    let app = open(&root);
    let catalog = catalog(&app);
    let availability = catalog.workspaces[0]
        .projections
        .iter()
        .map(|projection| projection.runtime_available)
        .collect::<Vec<_>>();
    assert_eq!(availability, [true, false, false]);
    for runtime in [SANDBOX, "removed-sandbox"] {
        assert_eq!(
            run(&app, request(Some(&logical.id), runtime, "exit 0"))
                .err()
                .unwrap()
                .class(),
            FailureClass::Stale
        );
    }
    assert_eq!(fs::read(state).unwrap(), bytes);
    app.close(false).unwrap();
}

#[test]
fn d07_cage_projection_cannot_remove_the_rebound_targets_workspace() {
    const RUNTIME: &str = "rebind-cage";
    let root = TempRoot::new("workspace-rebind-cage");
    let source = root.write("host-source/marker", "keep this file");
    let directory = source.parent().unwrap();
    let app = open(&root);
    let save_runtime = |target: &str| {
        let cage = root.executable(
            format!("{target}/cage"),
            include_str!("../fixtures/workspace-cage.py"),
        );
        root.write(
            format!("{target}/projects.json"),
            json!([{"path": directory, "name": target, "folders": [directory]}]).to_string(),
        );
        send(
            &app,
            Command::UpsertAgentRuntime {
                runtime: AgentRuntime {
                    enabled: true,
                    id: RUNTIME.into(),
                    name: target.into(),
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
    };
    save_runtime("target-a");
    let logical = workspace(&app, None);
    let projection = attached(send(
        &app,
        attach(&logical.id, RUNTIME, Some(text(directory)), None),
    ));
    save_runtime("target-b");
    let target_b_projects = root.read("target-b/projects.json");
    let outcome = app.execute(
        view(),
        Command::DetachWorkspaceProjection {
            workspace_id: logical.id,
            projection_id: projection.projection_id,
            remove_runtime_workspace: true,
            recovery: None,
        },
    );
    let receipt = outcome.map(|_| ()).map_err(|failure| failure.class());
    let recorded_removal = root
        .exists("target-b/mutations")
        .then(|| root.read("target-b/mutations"));
    let target_b_workspace_retained = root.read("target-b/projects.json") == target_b_projects;
    let projection_retained = !catalog(&app).workspaces[0].projections.is_empty();
    assert_eq!(fs::read_to_string(source).unwrap(), "keep this file");
    assert!(!root.exists("target-a/mutations"));
    app.close(false).unwrap();
    assert_eq!(
        (
            receipt,
            recorded_removal,
            target_b_workspace_retained,
            projection_retained
        ),
        (Err(FailureClass::Stale), None, true, true),
        "D07: old Cage projection after target rebind",
    );
}
