use super::*;
use axum::{Json, Router, extract::Request, http::Method, response::IntoResponse};
use std::sync::{Arc, Mutex};
use velune_application_api::runtime_catalog::{
    AgentRuntimeView, EnvironmentAuth, RuntimeComputeProfile, RuntimeConfigurationReconciliation,
    RuntimeEnvironmentSettings, RuntimeHealthCheck, RuntimeLifecycleAction, RuntimeLifecycleState,
    RuntimeProxySettings,
};

fn environment(endpoint_url: String) -> AgentRuntime {
    AgentRuntime {
        id: "../cloud-runtime".into(),
        name: "Cloudflare fixture".into(),
        spec: RuntimeEnvironmentSpec::CloudflareSandbox {
            endpoint_url,
            sandbox_id: "isolated".into(),
            managed_home_root: None,
            remote_resources_directory: Some("/sandbox/resources".into()),
        },
        environment_settings: Default::default(),
        built_in: false,
        enabled: true,
    }
}

const AUTH_CATALOG_PLACEHOLDER: &str = concat!("synthetic-", "catalog-auth-marker");

mod auth_catalog;

#[derive(Default)]
struct Fixture {
    requests: Vec<(Method, String, Option<String>, serde_json::Value)>,
    stopped: bool,
    drop_next_configure_response: bool,
    applied_configuration: serde_json::Value,
}

const TOKEN: &str = "synthetic-environment-secret";

struct EnvironmentServer {
    address: std::net::SocketAddr,
    fixture: Arc<Mutex<Fixture>>,
    stop: tokio::sync::oneshot::Sender<()>,
    server: std::thread::JoinHandle<()>,
}

fn environment_server() -> EnvironmentServer {
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let fixture = Arc::new(Mutex::new(Fixture::default()));
    let captured = fixture.clone();
    let router = Router::new().fallback(move |request: Request| {
        let captured = captured.clone();
        async move {
            let (parts, body) = request.into_parts();
            let path = parts.uri.path().to_owned();
            let bearer = parts
                .headers
                .get("authorization")
                .map(|value| value.to_str().unwrap().to_owned());
            let bytes = axum::body::to_bytes(body, 64 * 1024).await.unwrap();
            let body = if bytes.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap()
            };
            let mut state = captured.lock().unwrap();
            if path.ends_with("/stop") {
                state.stopped = true;
            }
            let drop_response = if path.ends_with("/configure") {
                state.applied_configuration = body.clone();
                std::mem::take(&mut state.drop_next_configure_response)
            } else {
                false
            };
            state.requests.push((parts.method, path, bearer, body));
            if drop_response {
                drop(state);
                // End the connection task after applying the request and before writing headers.
                std::panic::resume_unwind(Box::new("synthetic connection loss"));
            }
            Json(json!({
                "state": if state.stopped { "hibernated" } else { "running" },
                "bootstrap_ready": !state.stopped,
                "resources_ready": !state.stopped
            }))
            .into_response()
        }
    });
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = std::thread::spawn(move || {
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

    EnvironmentServer {
        address,
        fixture,
        stop,
        server,
    }
}

fn check_credential_scope(fixture: &Fixture) {
    let observed = &fixture.requests;
    let expected = [
        (Method::GET, "/original/v1/sandboxes/isolated/status", true),
        (Method::GET, "/draft/v1/sandboxes/isolated/status", false),
    ]
    .into_iter()
    .chain(std::iter::repeat_n(
        (
            Method::POST,
            "/original/v1/sandboxes/isolated/configure",
            true,
        ),
        7,
    ))
    .chain([
        (Method::POST, "/original/v1/sandboxes/isolated/stop", true),
        (Method::GET, "/original/v1/sandboxes/isolated/status", true),
        (
            Method::GET,
            "/replacement/v1/sandboxes/isolated/status",
            false,
        ),
        (Method::GET, "/original/v1/sandboxes/isolated/status", false),
    ])
    .collect::<Vec<_>>();
    assert_eq!(observed.len(), expected.len());
    for ((method, path, bearer, _), (expected_method, expected_path, authenticated)) in
        observed.iter().zip(expected)
    {
        assert_eq!(method, expected_method);
        assert_eq!(path, expected_path);
        assert_eq!(
            bearer.as_deref(),
            authenticated.then_some("Bearer synthetic-environment-secret")
        );
    }
    assert_eq!(
        observed[2].3,
        json!({
            "proxy": {
                "httpProxy": "http://user:synthetic-proxy-password@proxy.example:3128",
                "httpsProxy": "https://proxy.example:8443",
                "allProxy": "socks5h://proxy.example:1080",
                "noProxy": "localhost,.example.invalid",
            },
            "timezone": "UTC",
            "locale": "en_US.UTF-8",
            "computeProfile": {
                "instanceType": "medium",
                "cpuCores": 2,
                "memoryMib": 4096,
                "diskGib": 20,
            },
        })
    );
    assert!(!observed[2].3.to_string().contains(TOKEN));
}

fn check_draft_probe_isolation(
    app: &mut crate::Application,
    address: std::net::SocketAddr,
    original: &AgentRuntime,
) {
    let id = original.id.as_str();
    assert!(app.has_agent_runtime_bearer(id).unwrap());
    let report = app.probe_agent_runtime(id).unwrap();
    assert!(report.has_auth_token);
    assert_eq!(report.health.connection, RuntimeHealthCheck::Available);
    assert_eq!(
        report.health.lifecycle_state,
        RuntimeLifecycleState::Running
    );
    assert!(!serde_json::to_string(&report).unwrap().contains(TOKEN));

    let before_draft = config_bytes(&app.runtime);
    let draft = environment(format!("http://{address}/draft"));
    let draft_id = draft.id.clone();
    let outcome = app
        .runtime
        .prepare_environment_probe(&draft_id, Some(draft))
        .unwrap()
        .run(&velune_agent_runtime::probe::ProbeBudget::new(
            std::time::Duration::from_secs(2),
        ))
        .unwrap();
    let crate::Response::ProbeAgentRuntimeDraft(draft_report) = outcome.into_response() else {
        panic!("expected a draft probe report");
    };
    assert!(!draft_report.has_auth_token);
    assert_eq!(
        draft_report.health.connection,
        RuntimeHealthCheck::Available
    );
    assert_eq!(config_bytes(&app.runtime), before_draft);
    assert_eq!(app.read_agent_runtime(id).unwrap(), *original);
    assert_eq!(
        app.runtime
            .capture_agent_runtime_summaries()
            .read()
            .into_iter()
            .find(|item| item.id == id)
            .unwrap()
            .health,
        Some(report.health)
    );
}

#[test]
fn credential_scope_and_lifecycle_survive_restart_without_leaking_to_a_reconfigured_endpoint() {
    let EnvironmentServer {
        address,
        fixture,
        stop,
        server,
    } = environment_server();
    let root = TempRoot::new("cloudflare-environment");
    let original = environment(format!("http://{address}/original"));
    let id = original.id.as_str();
    let mut app = open(&root);
    app.upsert_agent_runtime(original.clone()).unwrap();
    assert!(!app.has_agent_runtime_bearer(id).unwrap());
    assert!(
        app.set_agent_runtime_bearer(id, "invalid\r\nBearer")
            .is_err()
    );
    app.set_agent_runtime_bearer(id, TOKEN).unwrap();
    let credential_path = app.runtime.environment_credential_path(id);
    assert_eq!(credential_path.file_stem().unwrap().len(), 64);
    assert!(credential_path.starts_with(root.path().join("app")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&credential_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(credential_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    assert!(
        !String::from_utf8(config_bytes(&app.runtime))
            .unwrap()
            .contains(TOKEN)
    );
    assert!(!format!("{:?}", app.list_agent_runtimes()).contains(TOKEN));
    drop(app);

    let mut app = open(&root);
    check_draft_probe_isolation(&mut app, address, &original);
    let settings = RuntimeEnvironmentSettings {
        proxy: Some(RuntimeProxySettings {
            http_proxy: Some("http://user:synthetic-proxy-password@proxy.example:3128".into()),
            https_proxy: Some("https://proxy.example:8443".into()),
            all_proxy: Some("socks5h://proxy.example:1080".into()),
            no_proxy: Some("localhost,.example.invalid".into()),
        }),
        timezone: Some("UTC".into()),
        locale: Some("en_US.UTF-8".into()),
        compute_profile: Some(RuntimeComputeProfile {
            instance_type: Some("medium".into()),
            cpu_cores: Some(2),
            memory_mib: Some(4096),
            disk_gib: Some(20),
        }),
    };
    assert!(!format!("{settings:?}").contains("synthetic-proxy-password"));
    let configure_count = || {
        fixture
            .lock()
            .unwrap()
            .requests
            .iter()
            .filter(|(method, path, _, _)| *method == Method::POST && path.ends_with("/configure"))
            .count()
    };
    let state = |app: &crate::Application| {
        app.runtime
            .capture_agent_runtime_view(id)
            .and_then(|read| read.read())
            .unwrap()
            .configuration_reconciliation
    };
    let intent_path = root
        .path()
        .join("app/cloudflare-configuration-intents.json");
    let intent_blocked = crate::repository::commit_failure_path(&intent_path);
    fs::create_dir(&intent_blocked).unwrap();
    let error = app
        .configure_agent_runtime(id, settings.clone())
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(error).code,
        "runtime_environment_configuration_intent_unsaved"
    );
    assert_eq!(
        configure_count(),
        0,
        "failed intent persistence must precede POST"
    );
    fs::remove_dir(&intent_blocked).unwrap();

    app.configure_agent_runtime(id, settings.clone()).unwrap();
    assert_eq!(
        app.read_agent_runtime(id).unwrap().environment_settings,
        settings
    );
    let blocked =
        crate::repository::commit_failure_path(&root.path().join("app/generic-config.json"));
    fs::create_dir(&blocked).unwrap();
    let error = app
        .configure_agent_runtime(id, RuntimeEnvironmentSettings::default())
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(error).code,
        "runtime_environment_configuration_accepted"
    );
    assert_eq!(
        configure_count(),
        2,
        "the endpoint accepted the configuration before the local commit failed"
    );
    assert!(
        intent_path.is_file(),
        "the accepted configuration must have a durable replay intent"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&intent_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    fs::remove_dir(&blocked).unwrap();
    drop(app);
    let mut app = open(&root);
    assert_eq!(
        state(&app),
        Some(RuntimeConfigurationReconciliation::Pending)
    );
    assert_eq!(
        app.read_agent_runtime(id).unwrap().environment_settings,
        settings
    );
    assert_eq!(
        configure_count(),
        2,
        "reading must leave replay to the user"
    );
    app.runtime
        .reconcile_agent_runtime_configuration(id)
        .unwrap();
    assert_eq!(configure_count(), 3);
    assert_eq!(state(&app), None);
    assert_eq!(
        app.read_agent_runtime(id).unwrap().environment_settings,
        RuntimeEnvironmentSettings::default()
    );
    {
        let mut fixture = fixture.lock().unwrap();
        assert_eq!(fixture.requests[3].3, fixture.requests[4].3);
        fixture.drop_next_configure_response = true;
    }
    let error = app
        .configure_agent_runtime(id, settings.clone())
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(error).code,
        "runtime_environment_configuration_pending"
    );
    assert_eq!(
        state(&app),
        Some(RuntimeConfigurationReconciliation::Pending)
    );
    assert_eq!(
        fixture.lock().unwrap().applied_configuration["timezone"],
        "UTC"
    );
    assert_eq!(
        app.read_agent_runtime(id).unwrap().environment_settings,
        RuntimeEnvironmentSettings::default()
    );
    app.runtime
        .reconcile_agent_runtime_configuration(id)
        .unwrap();
    assert_eq!(state(&app), None);
    assert_eq!(
        app.read_agent_runtime(id).unwrap().environment_settings,
        settings
    );

    fs::create_dir(&blocked).unwrap();
    app.configure_agent_runtime(id, RuntimeEnvironmentSettings::default())
        .unwrap_err();
    fs::remove_dir(&blocked).unwrap();
    let current = app.read_agent_runtime(id).unwrap();
    let mut newer = current.clone();
    newer.environment_settings.timezone = Some("Asia/Hong_Kong".into());
    app.upsert_agent_runtime(newer).unwrap();
    app.upsert_agent_runtime(current.clone()).unwrap();
    assert_eq!(
        state(&app),
        Some(RuntimeConfigurationReconciliation::Superseded)
    );
    let error = app
        .runtime
        .reconcile_agent_runtime_configuration(id)
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(error).code,
        "runtime_environment_configuration_superseded"
    );
    assert_eq!(
        configure_count(),
        6,
        "a local edit must invalidate the old intent even after changing back"
    );

    fs::create_dir(&blocked).unwrap();
    app.configure_agent_runtime(id, RuntimeEnvironmentSettings::default())
        .unwrap_err();
    fs::remove_dir(&blocked).unwrap();
    let report = app
        .control_agent_runtime_lifecycle(id, RuntimeLifecycleAction::Stop)
        .unwrap();
    assert!(report.has_auth_token);
    assert_eq!(
        report.health.lifecycle_state,
        RuntimeLifecycleState::Hibernated
    );
    assert!(report.health.capabilities.start_environment);
    assert!(report.health.capabilities.stop_environment);
    assert!(report.health.capabilities.restart_environment);
    assert!(report.health.capabilities.resize_compute);

    let replacement = environment(format!("http://{address}/replacement"));
    app.upsert_agent_runtime(replacement).unwrap();
    assert!(!credential_path.exists());
    assert!(!app.has_agent_runtime_bearer(id).unwrap());
    assert!(!app.probe_agent_runtime(id).unwrap().has_auth_token);
    app.upsert_agent_runtime(original.clone()).unwrap();
    assert!(!app.probe_agent_runtime(id).unwrap().has_auth_token);

    app.set_agent_runtime_bearer(id, TOKEN).unwrap();
    assert_eq!(
        state(&app),
        Some(RuntimeConfigurationReconciliation::Superseded)
    );
    let error = app
        .runtime
        .reconcile_agent_runtime_configuration(id)
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(error).code,
        "runtime_environment_configuration_superseded"
    );
    assert_eq!(
        configure_count(),
        7,
        "rebinding back must not revive the old intent"
    );

    app.clear_agent_runtime_bearer(id).unwrap();
    assert!(!credential_path.exists());
    app.set_agent_runtime_bearer(id, TOKEN).unwrap();
    app.delete_agent_runtime(id).unwrap();
    assert!(!credential_path.exists());
    app.upsert_agent_runtime(original.clone()).unwrap();
    assert!(!app.has_agent_runtime_bearer(id).unwrap());

    stop.send(()).unwrap();
    server.join().unwrap();

    check_credential_scope(&fixture.lock().unwrap());
}

#[test]
fn a_disabled_cloudflare_environment_rejects_start_but_can_still_stop() {
    let EnvironmentServer {
        address,
        fixture,
        stop,
        server,
    } = environment_server();
    let root = TempRoot::new("disabled-cloudflare-stop");
    let mut disabled = environment(format!("http://{address}/original"));
    let id = disabled.id.clone();
    let mut app = open(&root);
    app.upsert_agent_runtime(disabled.clone()).unwrap();
    app.set_agent_runtime_bearer(&id, TOKEN).unwrap();
    disabled.enabled = false;
    app.upsert_agent_runtime(disabled).unwrap();

    let start = app
        .control_agent_runtime_lifecycle(&id, RuntimeLifecycleAction::Start)
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(start).class(),
        crate::FailureClass::Unavailable
    );
    let report = app
        .control_agent_runtime_lifecycle(&id, RuntimeLifecycleAction::Stop)
        .unwrap();
    assert_eq!(
        report.health.lifecycle_state,
        RuntimeLifecycleState::Hibernated
    );
    assert!(fixture.lock().unwrap().stopped);

    stop.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn configure_builtin_local_validates_settings_and_preserves_one_catalog_entry() {
    let root = TempRoot::new("local-runtime-settings");
    let mut app = open(&root);
    let settings = RuntimeEnvironmentSettings {
        timezone: Some("UTC".into()),
        locale: Some("en_US.UTF-8".into()),
        ..Default::default()
    };
    app.configure_agent_runtime(LOCAL_RUNTIME_ID, settings.clone())
        .unwrap();
    let before = config_bytes(&app.runtime);
    let unsupported = RuntimeEnvironmentSettings {
        compute_profile: Some(RuntimeComputeProfile {
            cpu_cores: Some(2),
            ..Default::default()
        }),
        ..settings.clone()
    };
    let failure = app
        .configure_agent_runtime(LOCAL_RUNTIME_ID, unsupported)
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(failure).class(),
        crate::FailureClass::Unsupported
    );
    let failure = app
        .control_agent_runtime_lifecycle(LOCAL_RUNTIME_ID, RuntimeLifecycleAction::Restart)
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(failure).class(),
        crate::FailureClass::Unsupported
    );
    let mut renamed = app.read_agent_runtime(LOCAL_RUNTIME_ID).unwrap();
    renamed.name = "Replacement name".into();
    assert!(app.upsert_agent_runtime(renamed).is_err());
    assert_eq!(config_bytes(&app.runtime), before);
    drop(app);

    let app = open(&root);
    let local = app.read_agent_runtime(LOCAL_RUNTIME_ID).unwrap();
    assert_eq!(local.environment_settings, settings);
    assert!(local.built_in);
    assert_eq!(app.list_agent_runtimes(), vec![local]);
}

#[test]
fn failed_catalog_write_preserves_the_original_endpoint_credential() {
    let root = TempRoot::new("cloudflare-credential-rollback");
    let original = environment("https://sandbox.example.invalid/original".into());
    let mut app = open(&root);
    app.upsert_agent_runtime(original.clone()).unwrap();
    app.set_agent_runtime_bearer(&original.id, "synthetic-token")
        .unwrap();
    let before = config_bytes(&app.runtime);
    let credential = app.runtime.environment_credential_path(&original.id);
    let original_bytes = fs::read(&credential).unwrap();

    let blocked =
        crate::repository::commit_failure_path(&root.path().join("app/generic-config.json"));
    fs::create_dir(&blocked).unwrap();
    let replacement = environment("https://sandbox.example.invalid/replacement".into());
    assert!(app.upsert_agent_runtime(replacement).is_err());
    fs::remove_dir(&blocked).unwrap();

    assert_eq!(config_bytes(&app.runtime), before);
    assert_eq!(fs::read(&credential).unwrap(), original_bytes);
    assert_eq!(app.read_agent_runtime(&original.id).unwrap(), original);
    assert!(app.has_agent_runtime_bearer(&original.id).unwrap());
    drop(app);
    assert!(open(&root).has_agent_runtime_bearer(&original.id).unwrap());
}

#[test]
fn interrupted_cleanup_cannot_reactivate_a_credential_for_an_earlier_endpoint() {
    let root = TempRoot::new("cloudflare-credential-recovery");
    let original = environment("https://sandbox.example.invalid/original".into());
    let replacement = environment("https://sandbox.example.invalid/replacement".into());
    let mut app = open(&root);
    app.upsert_agent_runtime(original.clone()).unwrap();
    app.set_agent_runtime_bearer(&original.id, "synthetic-token")
        .unwrap();

    let credential = app.runtime.environment_credential_path(&original.id);
    let old_credential = fs::read(&credential).unwrap();
    app.upsert_agent_runtime(replacement.clone()).unwrap();
    assert!(!credential.exists());
    crate::repository::commit(&credential, &old_credential).unwrap();
    drop(app);

    let mut app = open(&root);
    assert_eq!(
        app.read_agent_runtime(&replacement.id).unwrap(),
        replacement
    );
    assert!(!app.has_agent_runtime_bearer(&original.id).unwrap());
    app.upsert_agent_runtime(original.clone()).unwrap();
    assert!(!app.has_agent_runtime_bearer(&original.id).unwrap());
    assert!(!credential.exists());
}

#[test]
fn reopening_after_interrupted_deletion_removes_only_orphaned_credential_files() {
    let root = TempRoot::new("cloudflare-credential-delete-recovery");
    let deleted = environment("https://sandbox.example.invalid/deleted".into());
    let mut retained = environment("https://sandbox.example.invalid/retained".into());
    retained.id = "retained".into();
    let mut app = open(&root);
    for environment in [&deleted, &retained] {
        app.upsert_agent_runtime(environment.clone()).unwrap();
        app.set_agent_runtime_bearer(&environment.id, "synthetic-token")
            .unwrap();
    }
    let credential = app.runtime.environment_credential_path(&deleted.id);
    let old = fs::read(&credential).unwrap();
    app.delete_agent_runtime(&deleted.id).unwrap();
    let catalog = config_bytes(&app.runtime);
    crate::repository::commit(&credential, &old).unwrap();
    let temporary = credential.with_extension("json.tmp");
    fs::write(&temporary, &old).unwrap();
    let unrelated = credential.with_file_name("unrelated.json");
    fs::write(&unrelated, b"unrelated").unwrap();
    drop(app);

    let app = open(&root);
    assert!(!credential.exists());
    assert!(!temporary.exists());
    assert_eq!(fs::read(unrelated).unwrap(), b"unrelated");
    assert!(app.has_agent_runtime_bearer(&retained.id).unwrap());
    assert_eq!(config_bytes(&app.runtime), catalog);
}

#[test]
fn lifecycle_refuses_to_interrupt_work_using_another_id_for_the_same_sandbox() {
    let root = TempRoot::new("cloudflare-shared-target");
    let mut app = open(&root);
    let primary = environment("https://sandbox.example.invalid/".into());
    let mut alias = environment("https://sandbox.example.invalid:443".into());
    alias.id = "cloudflare-alias".into();
    let mut harness = harness(
        "active-on-alias",
        &alias.id,
        HarnessHomePolicy::Inherit,
        "/sandbox/bin/claude".into(),
    );
    harness
        .settings
        .insert("agentDir".into(), "/sandbox/.claude".into());
    app.upsert_agent_runtime(primary.clone()).unwrap();
    app.upsert_agent_runtime(alias).unwrap();
    app.upsert_agent_harness(harness.clone()).unwrap();
    let core = &mut app.runtime;
    let runtime = core
        .resolve_runtime_address(&harness.id)
        .configured_instance()
        .unwrap()
        .clone();
    core.session.install_execution(
        ActiveState::Empty,
        execution::SessionExecution::native(runtime),
    );
    core.session.pi_edit_advancing = true;

    for action in [
        RuntimeLifecycleAction::Stop,
        RuntimeLifecycleAction::Restart,
    ] {
        let error = app
            .control_agent_runtime_lifecycle(&primary.id, action)
            .unwrap_err();
        assert!(matches!(error, RuntimeError::Busy(_)));
    }
}
