mod collaboration;
mod harnesses;
mod health;
mod migration;

#[cfg(unix)]
mod cage_activity;
mod cloudflare;

use super::runtime_environment::{bound_runtime_id, bound_to};
use super::*;
use velune_agent_runtime::execution::ExecutionTarget;
use velune_application_api::{
    AgentHarness, AgentRuntime, HarnessHomePolicy, HarnessRuntimeBinding, LOCAL_RUNTIME_ID,
    RuntimeEnvironmentSpec,
};
use velune_test_support::TempRoot;

fn open(root: &TempRoot) -> crate::Application {
    crate::Application::open(RuntimeOptions {
        home_directory: root.path().join("app"),
        resources_directory: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../agent-runtime/resources"),
    })
    .unwrap()
}

#[cfg(unix)]
fn cloudflare_target(worker: &velune_test_support::cloudflare::Worker) -> ExecutionTarget {
    use velune_agent_runtime::execution::CloudflareSandboxTarget;
    use velune_test_support::cloudflare::{SANDBOX, TOKEN};

    ExecutionTarget::CloudflareSandbox(
        CloudflareSandboxTarget::new(worker.endpoint.clone(), SANDBOX.into())
            .with_auth_token(Some(TOKEN.into())),
    )
}

fn config_bytes(core: &CoreRuntime) -> Vec<u8> {
    fs::read(core.options.home_directory.join("generic-config.json")).unwrap()
}

fn ssh_environment(root: &TempRoot, id: &str) -> AgentRuntime {
    AgentRuntime {
        id: id.into(),
        name: format!("Synthetic {id}"),
        spec: RuntimeEnvironmentSpec::Ssh {
            binary: root.path().join("ssh").to_string_lossy().into_owned(),
            destination: "old.example.invalid".into(),
            port: Some(2222),
            managed_home_root: Some("/remote/homes".into()),
            remote_resources_directory: Some("/remote/helpers".into()),
        },
        environment_settings: Default::default(),
        built_in: false,
        enabled: true,
    }
}

fn harness(id: &str, runtime_id: &str, home: HarnessHomePolicy, binary: String) -> AgentHarness {
    AgentHarness {
        id: id.into(),
        name: format!("Harness {id}"),
        enabled: true,
        type_id: RuntimeKind::ClaudeCode,
        gateway_id: "default".into(),
        runtime_binding: HarnessRuntimeBinding::Bound {
            runtime_id: runtime_id.into(),
            home,
        },
        legacy_execution_raw: None,
        settings: BTreeMap::from([("binary".into(), binary)]),
    }
}

#[cfg(unix)]
fn mock_program(root: &TempRoot, name: &str, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = root.path().join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path.into_os_string().into_string().unwrap()
}

#[cfg(unix)]
fn mock_ssh(root: &TempRoot) -> String {
    mock_program(
        root,
        "ssh",
        r#"for arg do remote=$arg; done
exec /bin/sh -c "$remote""#,
    )
}

#[cfg(unix)]
fn ssh_with_movable_home(root: &TempRoot) -> AgentRuntime {
    mock_program(
        root,
        "ssh",
        &format!(
            r#"for arg do remote=$arg; done
HOME="$(cat '{}')" exec /bin/sh -c "$remote""#,
            root.path().join("remote-home").display()
        ),
    );
    let mut runtime = ssh_environment(root, "movable-home");
    let RuntimeEnvironmentSpec::Ssh {
        remote_resources_directory,
        ..
    } = &mut runtime.spec
    else {
        unreachable!();
    };
    *remote_resources_directory = None;
    runtime
}

#[cfg(unix)]
fn seed_claude_history(agent_dir: &Path, cwd: &Path) -> String {
    use velune_agent_runtime::import::{ImportedConversation, import_claude_conversation};

    let context = serde_json::from_value(json!({"messages": [
        {"role":"user", "content":[{"type":"text","text":"synthetic question"}]},
        {"role":"assistant", "content":[{"type":"text","text":"synthetic reply"}]}
    ]}))
    .unwrap();
    let ImportedConversation::ClaudeCode { session_id } =
        import_claude_conversation(&ExecutionTarget::Local, agent_dir, cwd, &context, "2.1.286")
            .unwrap()
    else {
        panic!("fixture returned a different native history kind");
    };
    session_id
}

#[test]
fn settings_only_local_edit_is_used_by_new_launch_and_preserves_inflight_capture() {
    use velune_application_api::runtime_catalog::RuntimeProxySettings;

    let root = TempRoot::new("environment-governance-capture");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let mut environment = core.read_agent_runtime(LOCAL_RUNTIME_ID).unwrap();
    environment.environment_settings.timezone = Some("Etc/UTC".into());
    core.upsert_agent_runtime(environment.clone()).unwrap();
    core.upsert_agent_harness(harness(
        "governed-claude",
        LOCAL_RUNTIME_ID,
        HarnessHomePolicy::Managed,
        root.path().join("claude").to_string_lossy().into_owned(),
    ))
    .unwrap();

    let runtime = core
        .resolve_runtime_address("governed-claude")
        .configured_instance()
        .unwrap()
        .clone();
    let captured = core.capture_session_execution(&runtime).unwrap();
    let old_settings = captured.execution.environment_settings.clone();
    core.session.install_execution(
        ActiveState::Empty,
        execution::SessionExecution::native(runtime.clone()).with_capture(captured),
    );
    core.session.pi_edit_advancing = true;

    environment.environment_settings.timezone = Some("Asia/Hong_Kong".into());
    environment.environment_settings.locale = Some("en_US.UTF-8".into());
    environment.environment_settings.proxy = Some(RuntimeProxySettings {
        https_proxy: Some("https://test-user:test-password@proxy.example".into()),
        ..Default::default()
    });
    core.upsert_agent_runtime(environment.clone()).unwrap();
    assert!(core.session.configuration_changed);
    let still_captured = core.session.execution().unwrap().captured.as_ref().unwrap();
    let old_context = core
        .execution_context_from(&runtime, &still_captured.execution)
        .unwrap();
    let old_launch = CoreRuntime::native_config_at(&runtime, old_context, None).unwrap();
    assert_eq!(old_launch.environment_settings, old_settings);

    let new_context = core.execution_context(&runtime).unwrap();
    let new_launch = CoreRuntime::native_config_at(&runtime, new_context, None).unwrap();
    let expected =
        crate::runtime_catalog::driver_environment_settings(&environment.environment_settings);
    assert_eq!(new_launch.environment_settings, expected);
    assert!(!format!("{environment:?}").contains("test-password"));

    let mut invalid = environment.clone();
    invalid.environment_settings.locale = Some("en_US\0.UTF-8".into());
    let before = config_bytes(core);
    assert!(core.upsert_agent_runtime(invalid).is_err());
    assert_eq!(config_bytes(core), before);

    drop(app);
    let app = open(&root);
    assert_eq!(
        app.runtime.read_agent_runtime(LOCAL_RUNTIME_ID).unwrap(),
        environment
    );
}

#[test]
fn owner_saves_acp_launch_and_binding_together() {
    use crate::{
        ApplicationService, ClientViewId, Command, ExecutionContext, FailureClass, Response,
    };
    use velune_application_api::{AgentHarnessBindingSummary, AgentHarnessInput};

    let root = TempRoot::new("environment-wire-owner");
    let mut app = open(&root);
    let environment = ssh_environment(&root, "ssh");
    app.upsert_agent_runtime(environment.clone()).unwrap();
    drop(app);
    let config_path = root.path().join("app/generic-config.json");
    let service = ApplicationService::open(RuntimeOptions {
        home_directory: root.path().join("app"),
        resources_directory: root.path().to_path_buf(),
    })
    .unwrap();
    let view = ClientViewId("remote".into());
    let read = service
        .execute_checked(
            view.clone(),
            ExecutionContext::default(),
            Command::ListAgentRuntimes,
        )
        .unwrap();
    let Response::ListAgentRuntimes(runtimes) = read.response else {
        panic!("expected environment catalog");
    };
    assert!(
        runtimes
            .iter()
            .any(|item| item.id == LOCAL_RUNTIME_ID && item.built_in)
    );
    assert!(
        runtimes
            .iter()
            .any(|item| item.id == environment.id && item.health.is_none())
    );

    let launch = crate::AcpLaunch {
        args: vec!["run".into()],
        environment: BTreeMap::from([("PRIVATE_VAR".into(), "synthetic-private-value".into())]),
    };
    let input = AgentHarnessInput {
        id: "acp".into(),
        name: "ACP fixture".into(),
        enabled: true,
        type_id: RuntimeKind::Acp,
        gateway_id: "default".into(),
        runtime_id: environment.id.clone(),
        home: HarnessHomePolicy::Managed,
        settings: BTreeMap::from([("binary".into(), "/bin/fixture".into())]),
        launch: Some(launch.clone()),
    };
    let context = ExecutionContext {
        expected_revision: Some(read.revision),
    };
    let command = Command::UpsertAgentHarness {
        harness: input.clone(),
    };
    let result = service
        .execute_checked(view.clone(), context, command)
        .unwrap();
    assert!(matches!(result.response, Response::UpsertAgentHarness(_)));
    assert!(
        !serde_json::to_string(&result.response)
            .unwrap()
            .contains("synthetic-private-value")
    );
    let read = service
        .execute_checked(
            view.clone(),
            ExecutionContext::default(),
            Command::ListAgentHarnesses,
        )
        .unwrap();
    assert!(
        !serde_json::to_string(&read.response)
            .unwrap()
            .contains("synthetic-private-value")
    );
    let Response::ListAgentHarnesses(catalog) = read.response else {
        panic!("expected Harness catalog");
    };
    assert_eq!(catalog.harnesses.len(), 1);
    assert_eq!(
        catalog.harnesses[0].runtime_binding,
        AgentHarnessBindingSummary::Bound {
            runtime_id: environment.id,
            home: HarnessHomePolicy::Managed,
        }
    );
    let saved = fs::read(&config_path).unwrap();
    let mut invalid = input;
    invalid
        .launch
        .as_mut()
        .unwrap()
        .args
        .push("bad\0argument".into());
    invalid.home = HarnessHomePolicy::Inherit;
    let err = service
        .execute_checked(
            view,
            ExecutionContext {
                expected_revision: Some(read.revision),
            },
            Command::UpsertAgentHarness { harness: invalid },
        )
        .err()
        .unwrap();
    assert_eq!(err.class(), FailureClass::Defect);
    assert_eq!(fs::read(&config_path).unwrap(), saved);
    service.close(false).unwrap();
    let app = open(&root);
    assert_eq!(
        app.runtime
            .resolve_runtime_address("acp")
            .configured_instance()
            .unwrap()
            .acp_launch()
            .unwrap(),
        launch
    );
}

#[test]
fn legacy_metadata_save_preserves_ssh_and_execution_edit_respects_governance() {
    let root = TempRoot::new("environment-legacy-ssh-governance");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let environment = ssh_environment(&root, "shared");
    core.upsert_agent_runtime(environment.clone()).unwrap();
    for id in ["first", "second"] {
        core.upsert_agent_harness(harness(
            id,
            &environment.id,
            HarnessHomePolicy::Managed,
            "/bin/claude".into(),
        ))
        .unwrap();
    }

    let mut old_form = core
        .resolve_runtime_address("first")
        .configured_instance()
        .unwrap()
        .clone();
    let mut changed = old_form.execution().unwrap();
    let crate::RuntimeTransport::Ssh { destination, .. } = &mut changed.transport else {
        panic!("expected SSH form");
    };
    *destination = "new.example.invalid".into();
    old_form.settings.remove("execution");
    old_form.name = "Renamed by old client".into();

    let mut environment = environment;
    environment.environment_settings.timezone = Some("UTC".into());
    core.upsert_agent_runtime(environment.clone()).unwrap();
    core.upsert_runtime(old_form.clone()).unwrap();
    assert!(
        core.list_agent_harnesses()
            .iter()
            .all(|item| bound_to(item, &environment.id))
    );
    assert_eq!(
        core.read_agent_runtime(&environment.id).unwrap(),
        environment
    );

    let unchanged = config_bytes(core);
    let error = core
        .upsert_runtime_with_execution(old_form.clone(), changed.clone())
        .unwrap_err();
    assert_eq!(
        crate::Failure::from(error).class(),
        crate::FailureClass::Unsupported
    );
    assert_eq!(config_bytes(core), unchanged);

    let mut governed_destination = ssh_environment(&root, "governed-target");
    let RuntimeEnvironmentSpec::Ssh { destination, .. } = &mut governed_destination.spec else {
        unreachable!();
    };
    *destination = "new.example.invalid".into();
    governed_destination.environment_settings.timezone = Some("UTC".into());
    core.upsert_agent_runtime(governed_destination.clone())
        .unwrap();
    environment.environment_settings = Default::default();
    core.upsert_agent_runtime(environment.clone()).unwrap();

    core.upsert_runtime_with_execution(old_form, changed)
        .unwrap();
    let harnesses = core.list_agent_harnesses();
    assert!(bound_to(&harnesses[1], &environment.id));
    let new_environment = bound_runtime_id(&harnesses[0]).unwrap();
    assert_ne!(new_environment, environment.id);
    assert_ne!(new_environment, governed_destination.id);
    let new = core.read_agent_runtime(new_environment).unwrap();
    assert_eq!(new.spec, governed_destination.spec);
    assert!(new.environment_settings.is_empty());
}

#[cfg(unix)]
mod watch_cost;
