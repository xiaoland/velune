use super::*;

#[test]
fn workspace_golden_case_dual_projection_and_zero_harness_commands() {
    let root = TempRoot::new("workspace-golden");
    let local = root.dir("local repo");
    let project_file = root.write("local repo/main.txt", "preserve my source");
    let outside = root.dir("outside");
    symlink(&outside, local.join("escape")).unwrap();
    let subdirectory = root.dir("local repo/sub");
    let sandbox_directory = root.join("sandbox repo");
    let (endpoint, inventory_started, inventory_gate, stop, server) = mock_sandbox();
    let app = open(&root);

    save_sandbox(&app, endpoint.clone(), "Loopback sandbox");
    let Response::ListAgentHarnesses(harnesses) = send(&app, Command::ListAgentHarnesses) else {
        panic!("expected Harness catalog")
    };
    assert!(harnesses.harnesses.is_empty());
    send(
        &app,
        Command::ConfigureAgentRuntime {
            runtime_id: LOCAL.into(),
            settings: RuntimeEnvironmentSettings {
                timezone: Some("Etc/UTC".into()),
                locale: Some("C".into()),
                ..Default::default()
            },
        },
    );

    let logical = workspace(&app, None);
    assert_eq!(logical.default_branch.as_deref(), Some("main"));
    let local_projection = attached(send(
        &app,
        attach(&logical.id, LOCAL, None, Some(mkdir(&local))),
    ));
    let sandbox_projection = attached(send(
        &app,
        attach(&logical.id, SANDBOX, None, Some(mkdir(&sandbox_directory))),
    ));
    assert!(sandbox_directory.is_dir());
    let cached = attached(send(
        &app,
        attach(&logical.id, LOCAL, Some(text(&local)), None),
    ));
    assert_eq!(cached.projection_id, local_projection.projection_id);
    let current = catalog(&app);
    assert_eq!(current.workspaces.len(), 1);
    assert_eq!(
        current.workspaces[0].projections,
        [local_projection.clone(), sandbox_projection.clone()]
    );
    for (projection, runtime_id, runtime_kind, lifecycle, storage) in [
        (
            &local_projection,
            LOCAL,
            RuntimeEnvironmentKind::Local,
            RuntimeInstanceLifecycle::PersistentHost,
            WorkspaceStorageCapability::PersistentHostDisk,
        ),
        (
            &sandbox_projection,
            SANDBOX,
            RuntimeEnvironmentKind::CloudflareSandbox,
            RuntimeInstanceLifecycle::OnDemandSandbox,
            WorkspaceStorageCapability::EphemeralDisk,
        ),
    ] {
        assert_eq!(projection.runtime_kind, Some(runtime_kind));
        assert!(projection.runtime_available);
        assert_eq!(projection.instance_lifecycle, lifecycle);
        assert_eq!(projection.storage_capability, storage);
        assert!(
            current
                .runtime_descriptors
                .iter()
                .any(|descriptor| descriptor.runtime_id == runtime_id
                    && descriptor.instance_lifecycle == lifecycle
                    && descriptor.storage_capability == storage)
        );
    }
    assert_eq!(current.runtime_descriptors.len(), 2);

    let mut command = request(
        Some(&logical.id),
        LOCAL,
        "test \"$(cat main.txt)\" = 'preserve my source' || exit 1; \
         printf '%s|%s|%s' \"$TZ\" \"$LC_ALL\" \"$WORKSPACE_TEST\"; cat >&2",
    );
    command
        .environment
        .insert("TZ".into(), "Asia/Hong_Kong".into());
    command
        .environment
        .insert("WORKSPACE_TEST".into(), ENV_MARKER.into());
    command.stdin = Some(INPUT_MARKER.into());
    assert!(!format!("{command:?}").contains("synthetic-secret"));
    let telemetry_home = root.dir("diagnostics");
    let telemetry = velune_telemetry::ClientTelemetry::open(
        &telemetry_home,
        velune_telemetry::TelemetryIdentity::new("test", "golden").unwrap(),
        true,
        None,
    )
    .unwrap();
    let local_output =
        tracing::dispatcher::with_default(&telemetry.dispatch(), || run(&app, command)).unwrap();
    assert_eq!(local_output.exit_code, 0);
    assert_eq!(
        local_output.workspace_id.as_deref(),
        Some(logical.id.as_str())
    );
    assert_eq!(local_output.resolved_cwd, text(&local));
    assert_eq!(
        local_output.stdout,
        format!("Asia/Hong_Kong|C|{ENV_MARKER}")
    );
    assert_eq!(local_output.stderr, INPUT_MARKER);
    assert!(!format!("{local_output:?}").contains("synthetic-secret"));
    assert!(telemetry.flush());
    let logs = fs::read_dir(telemetry_home.join("logs"))
        .unwrap()
        .map(|entry| {
            String::from_utf8_lossy(&fs::read(entry.unwrap().path()).unwrap()).into_owned()
        })
        .collect::<String>();
    assert!(logs.contains("workspace_worker") && logs.contains("RunRuntimeCommand"));
    assert!(!logs.contains(ENV_MARKER) && !logs.contains(INPUT_MARKER));
    telemetry.shutdown().unwrap();

    let mut command = request(
        Some(&logical.id),
        LOCAL,
        "printf 'different directory'; exit 23",
    );
    command.runtime_path = Some(text(&subdirectory));
    let nonzero = run(&app, command).unwrap();
    assert_eq!(nonzero.exit_code, 23);
    assert_eq!(nonzero.resolved_cwd, text(&subdirectory));
    assert_eq!(nonzero.stdout, "different directory");

    for path in [
        local.join("../outside"),
        outside.clone(),
        local.join("escape"),
    ] {
        let mut command = request(Some(&logical.id), LOCAL, "exit 0");
        command.runtime_path = Some(text(&path));
        assert_eq!(
            run(&app, command).err().unwrap().class(),
            FailureClass::Defect
        );
    }
    let mut standalone = request(None, LOCAL, "printf '%s' \"$TZ\"");
    standalone.runtime_path = Some(text(&outside));
    assert_eq!(run(&app, standalone).unwrap().stdout, "Etc/UTC");

    let mut command = request(Some(&logical.id), LOCAL, "printf started; sleep 30 & wait");
    command.timeout_ms = Some(400);
    let started = Instant::now();
    let timeout = run(&app, command).unwrap();
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(timeout.timed_out && timeout.duration_ms >= 350);
    assert_eq!(timeout.exit_code, 124);
    assert_eq!(timeout.stdout, "started");

    let mut command = request(
        Some(&logical.id),
        SANDBOX,
        "printf sandbox; cat >&2; exit 9",
    );
    command.stdin = Some("sandbox stdin".into());
    let sandbox_output = run(&app, command).unwrap();
    assert_eq!(sandbox_output.runtime_id, SANDBOX);
    assert_eq!(sandbox_output.resolved_cwd, text(&sandbox_directory));
    assert_eq!(sandbox_output.exit_code, 9);
    assert_eq!(sandbox_output.stdout, "sandbox");
    assert_eq!(sandbox_output.stderr, "sandbox stdin");

    let inventory_workspace = workspace(&app, None);
    let inventory_command = attach(
        &inventory_workspace.id,
        SANDBOX,
        Some("/workspace/inventory".into()),
        None,
    );
    let service = app.clone();
    let pending = thread::spawn(move || send(&service, inventory_command));
    inventory_started
        .recv_timeout(Duration::from_secs(3))
        .unwrap();
    let service = app.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(catalog(&service)).unwrap());
    let while_loading = rx.recv_timeout(Duration::from_secs(2));
    inventory_gate.notify_one();
    assert_eq!(while_loading.unwrap().workspaces.len(), 2);
    assert_eq!(
        attached(pending.join().unwrap()).runtime_workspace_id,
        "/workspace/inventory"
    );
    send(
        &app,
        Command::DeleteWorkspace {
            workspace_id: inventory_workspace.id,
        },
    );

    let updated = workspace(&app, Some(logical.id.clone()));
    assert_eq!(updated.created_at_unix_ms, logical.created_at_unix_ms);
    assert_eq!(updated.projections.len(), 2);
    save_sandbox(&app, endpoint, "Renamed sandbox");
    assert_eq!(
        catalog(&app).workspaces[0].projections[1].runtime_name,
        "Renamed sandbox"
    );
    app.close(false).unwrap();

    let app = open(&root);
    assert_eq!(catalog(&app).workspaces[0].projections.len(), 2);
    let state_file = root.join("state/workspaces.json");
    let saved: Value = serde_json::from_slice(&fs::read(&state_file).unwrap()).unwrap();
    assert_eq!(saved["schemaVersion"], 2);
    assert_eq!(saved["projectionOwners"].as_object().unwrap().len(), 2);
    send(
        &app,
        Command::DeleteAgentRuntime {
            runtime_id: SANDBOX.into(),
        },
    );
    let after_delete = catalog(&app);
    assert!(after_delete.workspaces[0].projections[0].runtime_available);
    assert!(!after_delete.workspaces[0].projections[1].runtime_available);
    assert_eq!(after_delete.runtime_descriptors.len(), 1);
    let Response::WorkspaceDetachment(WorkspaceDetachmentReceipt::Committed {
        workspace: remaining,
        ..
    }) = send(
        &app,
        Command::DetachWorkspaceProjection {
            workspace_id: logical.id.clone(),
            projection_id: local_projection.projection_id,
            remove_runtime_workspace: true,
            recovery: None,
        },
    )
    else {
        panic!("expected remaining projections")
    };
    assert_eq!(remaining.projections.len(), 1);
    assert_eq!(
        fs::read_to_string(&project_file).unwrap(),
        "preserve my source"
    );
    attached(send(
        &app,
        attach(&logical.id, LOCAL, None, Some(mkdir(&local))),
    ));
    assert!(matches!(
        send(
            &app,
            Command::DeleteWorkspace {
                workspace_id: logical.id
            }
        ),
        Response::Ack
    ));
    assert!(catalog(&app).workspaces.is_empty());
    assert_eq!(
        fs::read_to_string(&project_file).unwrap(),
        "preserve my source"
    );
    assert!(sandbox_directory.exists());
    app.close(false).unwrap();
    stop.send(()).unwrap();
    server.join().unwrap();
}
