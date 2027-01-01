use super::*;
use axum::{
    Json, Router,
    extract::Request,
    http::{Method, StatusCode},
    response::IntoResponse,
};
use std::sync::atomic::{AtomicBool, Ordering};
use velune_application_api::runtime_catalog::EnvironmentAuth;
use velune_remote::{DiscoveryConfig, PathPolicy, RelayConfig};
use velune_test_support::TempRoot;

const TOKEN: &str = "synthetic-runtime-credential";

#[test]
fn runtime_management_uses_the_same_facade_on_local_and_paired_devices() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let stopped = Arc::new(AtomicBool::new(false));
    let observed_state = stopped.clone();
    let (address, server) = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new().fallback(move |request: Request| {
            let observed_state = observed_state.clone();
            async move {
                let token = request
                    .headers()
                    .get("authorization")
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.strip_prefix("Bearer "));
                if token != Some(TOKEN) {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                match (request.method(), request.uri().path()) {
                    (&Method::GET, "/v1/sandboxes/isolated/status")
                    | (&Method::POST, "/v1/sandboxes/isolated/configure") => {}
                    (&Method::POST, "/v1/sandboxes/isolated/stop") => {
                        observed_state.store(true, Ordering::Relaxed);
                    }
                    _ => return StatusCode::NOT_FOUND.into_response(),
                }
                let state = if observed_state.load(Ordering::Relaxed) {
                    "hibernated"
                } else {
                    "running"
                };
                Json(serde_json::json!({
                    "state": state,
                    "bootstrap_ready": true,
                    "resources_ready": true
                }))
                .into_response()
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (address, server)
    });
    let root = TempRoot::new("binding-runtime-catalog");
    let app = VeluneApplication::open(BindingOptions {
        home_directory: root.to_string_lossy().into_owned(),
        resources_directory: root.to_string_lossy().into_owned(),
    })
    .unwrap();
    let options = |name: &str| BindingRemoteOptions {
        identity_file: root
            .join(format!("{name}-identity"))
            .to_string_lossy()
            .into_owned(),
        state_file: root
            .join(format!("{name}-state.json"))
            .to_string_lossy()
            .into_owned(),
        device_name: name.into(),
        relay: RelayConfig::default(),
        discovery: DiscoveryConfig::None,
        path_policy: PathPolicy::Automatic,
        bind_addresses: vec!["127.0.0.1:0".into()],
        request_timeout_ms: 10_000,
    };
    let host = VeluneRemoteEndpoint::open(options("host"), Some(app.clone())).unwrap();
    let client = VeluneRemoteEndpoint::open(options("client"), None).unwrap();
    let invitation = host.create_invitation(60).unwrap();
    let pending = client.begin_pairing(invitation.encoded).unwrap();
    host.approve_pairing(pending.attempt_id, client.descriptor().unwrap().endpoint_id)
        .unwrap();
    let peer = host.descriptor().unwrap().endpoint_id;

    exercise_catalog(&app, "local-fixture", address, &root);
    stopped.store(false, Ordering::Relaxed);
    let workspace_runtime = install_workspace_fixture(&app, &root);
    exercise_workspaces(&app, &workspace_runtime, &root);

    client.pairing_status(peer.clone()).unwrap();
    let proxy = client.connect(peer, "runtime-settings".into()).unwrap();
    let editor = proxy.configuration_editor().unwrap().application;
    exercise_workspaces(&editor, &workspace_runtime, &root);
    exercise_catalog(&editor, "remote-fixture", address, &root);

    let stale_runtime = app
        .read_agent_runtime(workspace_runtime.clone())
        .unwrap()
        .runtime;
    let mut updated_runtime = stale_runtime.clone();
    updated_runtime.name = "Changed by owner".into();
    app.upsert_agent_runtime(updated_runtime.clone()).unwrap();
    exercise_workspaces(&editor, &workspace_runtime, &root);
    assert!(matches!(
        editor.upsert_agent_runtime(stale_runtime),
        Err(BindingError::Diagnostic {
            failure_class: velune_application_api::FailureClass::Stale,
            ..
        })
    ));
    assert_eq!(
        app.read_agent_runtime(workspace_runtime).unwrap().runtime,
        updated_runtime
    );

    editor.shutdown().unwrap();
    proxy.shutdown().unwrap();
    client.shutdown().unwrap();
    app.shutdown().unwrap();
    server.abort();
}

fn exercise_catalog(
    app: &VeluneApplication,
    id: &str,
    address: std::net::SocketAddr,
    home: &std::path::Path,
) {
    let runtime = AgentRuntime {
        id: id.into(),
        name: "Sandbox fixture".into(),
        spec: RuntimeEnvironmentSpec::CloudflareSandbox {
            endpoint_url: format!("http://{address}"),
            sandbox_id: "isolated".into(),
            managed_home_root: None,
            remote_resources_directory: Some("/sandbox/resources".into()),
        },
        environment_settings: RuntimeEnvironmentSettings::default(),
        built_in: false,
        enabled: true,
    };
    app.upsert_agent_runtime(runtime.clone()).unwrap();
    let initial = app.read_agent_runtime(id.into()).unwrap();
    assert_eq!(initial.runtime, runtime);
    assert_eq!(initial.auth, EnvironmentAuth::Missing);
    let harness_id = format!("{id}-harness");
    app.upsert_agent_harness(AgentHarnessInput {
        id: harness_id.clone(),
        name: "Harness fixture".into(),
        enabled: false,
        type_id: RuntimeKind::DeepSeek,
        gateway_id: "default".into(),
        runtime_id: id.into(),
        home: HarnessHomePolicy::Inherit,
        settings: Default::default(),
        launch: None,
    })
    .unwrap();
    let harness_catalog = app.list_agent_harnesses().unwrap();
    assert!(!harness_catalog.harness_types.is_empty());
    assert_eq!(
        harness_catalog
            .harnesses
            .iter()
            .find(|harness| harness.id == harness_id)
            .unwrap()
            .runtime_binding,
        AgentHarnessBindingSummary::Bound {
            runtime_id: id.into(),
            home: HarnessHomePolicy::Inherit,
        }
    );
    app.set_agent_runtime_credential(id.into(), TOKEN.into())
        .unwrap();
    let configured = app.read_agent_runtime(id.into()).unwrap();
    assert_eq!(configured.auth, EnvironmentAuth::Configured);
    assert!(!serde_json::to_string(&configured).unwrap().contains(TOKEN));
    let settings = RuntimeEnvironmentSettings {
        timezone: Some("UTC".into()),
        ..RuntimeEnvironmentSettings::default()
    };
    app.configure_agent_runtime(id.into(), settings.clone())
        .unwrap();
    assert_eq!(
        app.read_agent_runtime(id.into())
            .unwrap()
            .runtime
            .environment_settings,
        settings
    );
    let probe = app.probe_agent_runtime(id.into()).unwrap();
    assert_eq!(probe.runtime_id, id);
    assert!(probe.has_auth_token);
    assert_eq!(probe.health.lifecycle_state, RuntimeLifecycleState::Running);
    let catalog = app.list_agent_runtimes().unwrap();
    let summary = catalog.iter().find(|entry| entry.id == id).unwrap();
    assert_eq!(summary.auth, EnvironmentAuth::Configured);
    assert_eq!(summary.health.as_ref(), Some(&probe.health));
    let stopped = app
        .control_agent_runtime(id.into(), RuntimeLifecycleAction::Stop)
        .unwrap();
    assert_eq!(
        stopped.health.lifecycle_state,
        RuntimeLifecycleState::Hibernated
    );
    let credential_files: Vec<_> = std::fs::read_dir(home.join("runtime-environment-credentials"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [credential_file] = credential_files.as_slice() else {
        panic!("the fixture must have one credential file");
    };
    std::fs::write(
        credential_file,
        format!("synthetic malformed credential {TOKEN}"),
    )
    .unwrap();
    let damaged = app.read_agent_runtime(id.into()).unwrap();
    let EnvironmentAuth::Unavailable { cause } = &damaged.auth else {
        panic!("the facade did not return the environment's credential read failure");
    };
    assert_eq!(cause.code, "environment_credential_document_invalid");
    assert_eq!(cause.phase, "environment_auth_read");
    assert!(!serde_json::to_string(&damaged).unwrap().contains(TOKEN));
    let catalog = app.list_agent_runtimes().unwrap();
    assert!(
        catalog
            .iter()
            .any(|row| row.id == id && row.auth == damaged.auth)
    );
    assert!(
        catalog
            .iter()
            .any(|row| row.built_in && row.auth == EnvironmentAuth::NotApplicable)
    );
    app.clear_agent_runtime_credential(id.into()).unwrap();
    assert_eq!(
        app.read_agent_runtime(id.into()).unwrap().auth,
        EnvironmentAuth::Missing
    );
    app.delete_agent_harness(harness_id).unwrap();
    app.delete_agent_runtime(id.into()).unwrap();
    assert!(
        app.list_agent_runtimes()
            .unwrap()
            .iter()
            .all(|row| row.id != id)
    );
}

fn install_workspace_fixture(app: &VeluneApplication, root: &TempRoot) -> String {
    let binary = root.executable(
        "workspace-cage",
        r#"#!/usr/bin/env python3
import json, sys
from pathlib import Path

root = Path(__file__).parent
inventory = root / 'workspace-projects.json'
projects = json.loads(inventory.read_text()) if inventory.exists() else []
args = sys.argv[1:]
data = {}
if args == ['agent', 'capabilities']:
    data['operations'] = [
        dict(name='project.' + name, mutates=True) for name in ('save', 'remove', 'refresh')
    ]
elif args == ['agent', 'request', 'GET', '/api/mobile/cli/projects']:
    data['body'] = dict(projects=projects)
else:
    assert args[:2] == ['agent', 'call'] and args[3:] == ['--input', '-']
    body = json.load(sys.stdin)
    if args[2] == 'project.save':
        if body['name'] == 'Requires approval':
            sys.exit(3)
        assert not projects and 'workspace' not in body
        projects = [dict(path=body['folders'][0], name=body['name'], folders=body['folders'])]
    elif args[2] == 'project.refresh':
        assert projects and body == {}
        (root / 'workspace-refreshed').touch()
    else:
        assert args[2] == 'project.remove' and body == dict(workspace=projects[0]['path'])
        projects = []
    inventory.write_text(json.dumps(projects))
print(json.dumps(dict(protocol=1, status='completed', data=data)))
"#,
    );
    let id = String::from("workspace-fixture");
    app.upsert_agent_runtime(AgentRuntime {
        id: id.clone(),
        name: "Workspace fixture".into(),
        spec: RuntimeEnvironmentSpec::ClaudeCageLocal {
            cage_binary: binary.to_string_lossy().into_owned(),
            managed_home_root: None,
            remote_resources_directory: None,
        },
        environment_settings: RuntimeEnvironmentSettings::default(),
        built_in: false,
        enabled: true,
    })
    .unwrap();
    id
}

fn exercise_workspaces(app: &VeluneApplication, id: &str, root: &TempRoot) {
    let catalog = app.list_runtime_workspaces(id.into()).unwrap();
    assert_eq!(catalog.runtime_id, id);
    assert!(catalog.workspaces.is_empty());
    assert!(catalog.capabilities.can_list);
    assert_eq!(
        catalog.capabilities.provision_modes,
        [WorkspaceProvisionMode::HostMount]
    );
    assert!(catalog.capabilities.can_edit);
    assert!(catalog.capabilities.can_remove);
    assert!(catalog.capabilities.can_refresh);
    assert_eq!(
        catalog.capabilities.remove_effect,
        WorkspaceRemoveEffect::UnbindKeepHostFiles
    );

    let host_paths: Vec<_> = ["source", "second source"]
        .map(|name| {
            let path = root.join(name);
            std::fs::create_dir_all(&path).unwrap();
            path.to_string_lossy().into_owned()
        })
        .into();
    let mount = |name: &str| WorkspaceProvisionRequest::HostMount {
        name: Some(name.into()),
        host_paths: host_paths.clone(),
        existing_workspace_id: None,
    };
    assert!(matches!(
        app.provision_runtime_workspace(id.into(), mount("Requires approval"))
            .unwrap(),
        WorkspaceProvisionOutcome::ApprovalRequired { .. }
    ));
    assert!(
        app.list_runtime_workspaces(id.into())
            .unwrap()
            .workspaces
            .is_empty()
    );

    let WorkspaceProvisionOutcome::Provisioned { workspace } = app
        .provision_runtime_workspace(id.into(), mount("Mounted fixture"))
        .unwrap()
    else {
        panic!("fixture did not provision a workspace");
    };
    assert_eq!(workspace.id, host_paths[0]);
    assert_eq!(workspace.name, "Mounted fixture");
    assert_eq!(workspace.exchange_mode, WorkspaceExchangeMode::HostMount);
    assert_eq!(
        workspace.remove_effect,
        WorkspaceRemoveEffect::UnbindKeepHostFiles
    );
    assert_eq!(
        workspace.roots,
        host_paths
            .iter()
            .map(|path| RuntimeWorkspaceRoot {
                runtime_path: path.clone(),
                host_path: Some(path.clone()),
                source_device_id: None,
                read_only: false,
            })
            .collect::<Vec<_>>()
    );
    assert_eq!(
        app.list_runtime_workspaces(id.into()).unwrap().workspaces,
        std::slice::from_ref(&workspace)
    );
    let refreshed = root.join("workspace-refreshed");
    assert!(!refreshed.exists());
    app.refresh_runtime_workspace(id.into(), Some(workspace.id.clone()))
        .unwrap();
    assert!(refreshed.exists());
    std::fs::remove_file(refreshed).unwrap();
    app.remove_runtime_workspace(id.into(), workspace.id)
        .unwrap();
    assert!(
        app.list_runtime_workspaces(id.into())
            .unwrap()
            .workspaces
            .is_empty()
    );
    assert!(
        host_paths
            .iter()
            .all(|path| std::path::Path::new(path).is_dir())
    );
}
