use super::*;

fn auth_catalog_fixture(root: &TempRoot, endpoint: String) -> (crate::Application, AgentRuntime) {
    let mut app = open(root);
    app.upsert_agent_runtime(ssh_environment(root, "catalog-ssh"))
        .unwrap();
    let cloud = environment(endpoint);
    app.upsert_agent_runtime(cloud.clone()).unwrap();
    app.set_agent_runtime_bearer(&cloud.id, AUTH_CATALOG_PLACEHOLDER)
        .unwrap();
    (app, cloud)
}

fn damage_catalog_credential(app: &crate::Application, id: &str) {
    fs::write(
        app.runtime.environment_credential_path(id),
        format!("malformed credential fixture {AUTH_CATALOG_PLACEHOLDER}"),
    )
    .unwrap();
}

fn read_catalog_environment(app: &mut crate::Application, id: &str) -> AgentRuntimeView {
    let response = app.execute_command(
        crate::Command::ReadAgentRuntime {
            runtime_id: id.into(),
        },
        false,
        &crate::ClientViewId("auth-catalog".into()),
    );
    let Ok(crate::Response::ReadAgentRuntime(view)) = response else {
        panic!("a credential read must leave the environment configuration readable");
    };
    assert!(
        !serde_json::to_string(&view)
            .unwrap()
            .contains(AUTH_CATALOG_PLACEHOLDER)
    );
    view
}

fn assert_credential_failure(cause: &velune_application_api::Failure, code: &str) {
    assert_eq!(cause.code, code);
    assert_eq!(cause.phase, "environment_auth_read");
    assert!(!format!("{cause:?}").contains(AUTH_CATALOG_PLACEHOLDER));
}

fn assert_damaged_credential(auth: &EnvironmentAuth, code: &str) {
    let EnvironmentAuth::Unavailable { cause } = auth else {
        panic!("a damaged credential must be reported as unavailable");
    };
    assert_credential_failure(cause, code);
}

#[test]
fn environment_auth_catalog_lists_healthy_and_damaged_configurations() {
    let root = TempRoot::new("environment-auth-catalog");
    let (mut app, cloud) = auth_catalog_fixture(&root, "http://127.0.0.1:1".into());
    damage_catalog_credential(&app, &cloud.id);
    let response = app.execute_command(
        crate::Command::ListAgentRuntimes,
        false,
        &crate::ClientViewId("auth-catalog".into()),
    );
    let Ok(crate::Response::ListAgentRuntimes(rows)) = response else {
        panic!(
            "the environment catalog must keep listing healthy rows when one credential is damaged"
        );
    };
    for id in [LOCAL_RUNTIME_ID, "catalog-ssh"] {
        let row = rows
            .iter()
            .find(|row| row.id == id)
            .expect("healthy environment missing");
        assert_eq!(row.auth, EnvironmentAuth::NotApplicable);
        assert_eq!(
            read_catalog_environment(&mut app, id).auth,
            EnvironmentAuth::NotApplicable
        );
    }
    let damaged = rows
        .iter()
        .find(|row| row.id == cloud.id)
        .expect("damaged environment missing");
    assert_damaged_credential(&damaged.auth, "environment_credential_document_invalid");
    let encoded = serde_json::to_string(&rows).unwrap();
    assert!(!encoded.contains(AUTH_CATALOG_PLACEHOLDER));
    let decoded: Vec<velune_application_api::runtime_catalog::AgentRuntimeSummary> =
        serde_json::from_str(&encoded).unwrap();
    assert!(decoded == rows);
}

#[test]
fn environment_auth_catalog_keeps_damaged_configuration_readable() {
    let root = TempRoot::new("environment-auth-details");
    let (mut app, mut cloud) = auth_catalog_fixture(&root, "http://127.0.0.1:1".into());
    assert_eq!(
        read_catalog_environment(&mut app, &cloud.id).auth,
        EnvironmentAuth::Configured
    );
    let path = app.runtime.environment_credential_path(&cloud.id);
    let original = fs::read(&path).unwrap();

    damage_catalog_credential(&app, &cloud.id);
    let damaged = read_catalog_environment(&mut app, &cloud.id);
    assert!(damaged.runtime == cloud);
    assert_damaged_credential(&damaged.auth, "environment_credential_document_invalid");

    let mut invalid: serde_json::Value = serde_json::from_slice(&original).unwrap();
    invalid["bearer"] = serde_json::json!(format!("{AUTH_CATALOG_PLACEHOLDER} "));
    fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert_damaged_credential(
        &read_catalog_environment(&mut app, &cloud.id).auth,
        "environment_credential_bearer_invalid",
    );

    app.set_agent_runtime_bearer(&cloud.id, AUTH_CATALOG_PLACEHOLDER)
        .unwrap();
    assert_eq!(
        read_catalog_environment(&mut app, &cloud.id).auth,
        EnvironmentAuth::Configured
    );
    app.clear_agent_runtime_bearer(&cloud.id).unwrap();
    assert_eq!(
        read_catalog_environment(&mut app, &cloud.id).auth,
        EnvironmentAuth::Missing
    );

    if let RuntimeEnvironmentSpec::CloudflareSandbox { endpoint_url, .. } = &mut cloud.spec {
        *endpoint_url = "http://127.0.0.1:2".into();
    }
    app.upsert_agent_runtime(cloud.clone()).unwrap();
    fs::write(&path, original).unwrap();
    assert_eq!(
        read_catalog_environment(&mut app, &cloud.id).auth,
        EnvironmentAuth::Missing
    );
}

#[test]
fn environment_auth_catalog_damaged_credential_stops_probe_and_lifecycle() {
    let root = TempRoot::new("environment-auth-strict");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let (mut app, cloud) =
        auth_catalog_fixture(&root, format!("http://{}", listener.local_addr().unwrap()));
    assert!(app.has_agent_runtime_bearer(&cloud.id).unwrap());
    damage_catalog_credential(&app, &cloud.id);
    let Err(probe) = app.probe_agent_runtime(&cloud.id) else {
        panic!("a damaged credential must stop the probe");
    };
    let Err(lifecycle) =
        app.control_agent_runtime_lifecycle(&cloud.id, RuntimeLifecycleAction::Stop)
    else {
        panic!("a damaged credential must stop lifecycle operations");
    };
    assert_credential_failure(
        &velune_application_api::Failure::from(probe),
        "environment_credential_document_invalid",
    );
    assert_credential_failure(
        &velune_application_api::Failure::from(lifecycle),
        "environment_credential_document_invalid",
    );
    assert!(app.has_agent_runtime_bearer(&cloud.id).is_err());
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
}

#[test]
fn scheduling_cloudflare_history_does_not_read_the_environment_credential() {
    let root = TempRoot::new("cloudflare-history-credential");
    let (mut app, environment) = auth_catalog_fixture(&root, "http://127.0.0.1:1".into());
    let mut claude = harness(
        "remote-claude",
        &environment.id,
        HarnessHomePolicy::Inherit,
        "/bin/claude".into(),
    );
    claude
        .settings
        .insert("agentDir".into(), "/sandbox/.claude".into());
    let core = &mut app.runtime;
    core.upsert_agent_harness(claude).unwrap();
    damage_catalog_credential(&app, &environment.id);

    let core = &app.runtime;
    let runtime = core
        .resolve_runtime_address("remote-claude")
        .configured_instance()
        .unwrap();
    let source = core
        .runtime_source_key(runtime)
        .expect("capture without a credential read");
    assert!(source.is_current(core));
    let _ = core.history_preparation(runtime, source.reader()).unwrap();
}
