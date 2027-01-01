use super::*;

#[test]
fn runtime_reads_discard_results_from_before_a_configuration_edit() {
    use crate::{Command, Response};
    use std::time::Duration;
    use velune_agent_runtime::probe::ProbeBudget;
    use velune_application_api::FailureClass;

    let root = TempRoot::new("runtime-read-configuration-edit");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let mut environment = ssh_environment(&root, "fixture");
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let commands = [
        Command::ListAgentRuntimes,
        Command::ReadAgentRuntime {
            runtime_id: environment.id.clone(),
        },
    ];
    let budget = ProbeBudget::new(Duration::from_secs(10));
    let pending = commands.clone().map(|command| {
        core.prepare_workspace_work(command)
            .unwrap()
            .run(&budget)
            .unwrap()
    });
    environment.name = "更新后的环境".into();
    core.upsert_agent_runtime(environment.clone()).unwrap();

    for outcome in pending {
        let Err(failure) = core.finish_workspace_work(outcome) else {
            panic!("accepted a runtime read from before the edit");
        };
        assert_eq!(failure.class(), FailureClass::Stale);
    }
    for command in commands {
        let outcome = core
            .prepare_workspace_work(command)
            .unwrap()
            .run(&budget)
            .unwrap();
        let (response, _) = core.finish_workspace_work(outcome).unwrap();
        match response {
            Response::ListAgentRuntimes(runtimes) => assert!(runtimes
                .iter()
                .any(|runtime| runtime.id == environment.id && runtime.name == environment.name)),
            Response::ReadAgentRuntime(view) => assert_eq!(view.runtime.name, environment.name),
            _ => panic!("unexpected runtime read response"),
        }
    }
}

#[cfg(unix)]
fn history_source_capture_fixture(root: &TempRoot, delay: &str) -> (crate::Application, PathBuf) {
    let mut app = open(root);
    let guest_home = root.dir("guest");
    root.write("remote-home", guest_home.to_str().unwrap());
    let environment = ssh_with_movable_home(root);
    let ssh = root.join("ssh");
    let script = fs::read_to_string(&ssh).unwrap();
    let (shebang, body) = script.split_once('\n').unwrap();
    let calls = root.join("ssh-calls");
    fs::write(
        &ssh,
        format!(
            "{shebang}\nprintf 'ssh' >> '{}'\n{delay}\n{body}",
            calls.display()
        ),
    )
    .unwrap();
    let core = &mut app.runtime;
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let mut claude = harness(
        "remote-claude",
        &environment.id,
        HarnessHomePolicy::Inherit,
        "/bin/claude".into(),
    );
    claude.settings.insert(
        "agentDir".into(),
        root.dir("agent-config").to_string_lossy().into(),
    );
    core.upsert_agent_harness(claude).unwrap();
    let (target, _) = core.authenticated_environment_target(&environment).unwrap();
    core.forget_remote_resources(&target);
    if calls.exists() {
        fs::remove_file(&calls).unwrap();
    }
    (app, guest_home)
}

#[cfg(unix)]
#[test]
fn claude_background_tasks_read_external_transcript_without_launching_or_focusing() {
    use velune_conversation::BackgroundTaskStatus;

    let root = TempRoot::new("background-transcript");
    let (mut app, _) = history_source_capture_fixture(&root, "");
    let id = "00000000-0000-4000-8000-000000000001";
    let conversation = format!("remote-claude:{id}");
    root.write(
        format!("agent-config/projects/fixture/{id}.jsonl"),
        include_str!("fixtures/claude-background.jsonl"),
    );
    let key = app.runtime.session.key;
    let list = app
        .runtime
        .background_tasks("remote-claude", &conversation, false)
        .unwrap();
    assert_eq!(list.issue, None, "{list:?}");
    assert_eq!(list.tasks.len(), 3, "{list:?}");
    assert!(list.tasks.iter().all(|task| !task.can_stop));
    let shell = list
        .tasks
        .iter()
        .find(|task| task.title == "Synthetic shell")
        .unwrap();
    assert_eq!(shell.status, BackgroundTaskStatus::Completed);
    let monitor = list
        .tasks
        .iter()
        .find(|task| task.title == "Synthetic monitor")
        .unwrap();
    assert_eq!(monitor.kind, "monitor");
    assert_eq!(
        monitor.status,
        BackgroundTaskStatus::Unknown,
        "a start receipt without a living owner or end is not Running"
    );
    let mcp = list
        .tasks
        .iter()
        .find(|task| task.kind == "mcp_task")
        .unwrap();
    assert_eq!(mcp.title, "probe/experiment");
    assert_eq!(mcp.status, BackgroundTaskStatus::Completed);
    assert!(mcp.can_read_output);
    let output = app
        .runtime
        .read_background_task_output("remote-claude", &conversation, &mcp.id, None)
        .unwrap();
    assert_eq!(output.text, "synthetic MCP output");
    assert!(app.runtime.session.key == key);
    assert!(app.runtime.session.active_state.live().is_none());
}

#[cfg(unix)]
#[test]
fn claude_history_works_without_remote_resource_installation() {
    let root = TempRoot::new("history-source-capture");
    let (app, guest_home) = history_source_capture_fixture(&root, "");
    let core = &app.runtime;
    let runtime = core
        .resolve_runtime_address("remote-claude")
        .configured_instance()
        .unwrap();
    let source = core.runtime_source_key(runtime).unwrap();
    assert!(source.is_current(core));
    assert!(
        !root.join("ssh-calls").exists(),
        "history capture started SSH"
    );
    let preparation = core.history_preparation(runtime, source.reader()).unwrap();
    assert!(preparation.prepare().unwrap().is_none());
    assert!(!root.join("ssh-calls").exists());
    // A guest may allow reads of the account but no writes to ~/.velune.
    fs::write(guest_home.join(".velune"), "not a directory").unwrap();
    let runtime_source::Reader::Native(config) = source.reader() else {
        panic!()
    };
    let id = "00000000-0000-4000-8000-000000000001";
    root.write(
        format!("agent-config/projects/fixture/{id}.jsonl"),
        r#"{"type":"user","uuid":"u","message":{"content":"fixture"}}"#,
    );
    let index = velune_agent_runtime::history::index(config).unwrap();
    assert_eq!(index[0].native_id, id);
    let rows = velune_agent_runtime::history::summaries(config, "remote-claude", &[id.to_owned()])
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert!(root.join("ssh-calls").exists());
}

#[cfg(unix)]
#[test]
#[ignore = "Eval 采样冷历史来源捕获和工作线程准备"]
fn remote_history_source_capture_eval() {
    use std::time::{Duration, Instant};
    let root = TempRoot::new("history-source-eval");
    let (app, _) = history_source_capture_fixture(&root, "sleep 0.08");
    let core = &app.runtime;
    let runtime = core
        .resolve_runtime_address("remote-claude")
        .configured_instance()
        .unwrap();
    let target = core.resolve_runtime_execution(runtime).unwrap().target;
    let mut capture = Vec::new();
    let mut total = Vec::new();
    for _ in 0..20 {
        core.forget_remote_resources(&target);
        let started = Instant::now();
        let source = core.runtime_source_key(runtime).unwrap();
        let work = core.history_preparation(runtime, source.reader()).unwrap();
        capture.push(started.elapsed());
        std::thread::scope(|scope| scope.spawn(|| work.prepare()).join().unwrap()).unwrap();
        total.push(started.elapsed());
    }
    for (phase, samples) in [("owner_capture", &mut capture), ("prepared", &mut total)] {
        samples.sort_unstable();
        eprintln!(
            "history_source_eval phase={phase} samples=20 p50_ms={:.3} p95_ms={:.3}",
            samples[9].as_secs_f64() * 1000.0,
            samples[18].as_secs_f64() * 1000.0
        );
    }
    assert!(capture[18] < Duration::from_millis(50));
}

#[cfg(unix)]
#[test]
fn ws_intent_default_helpers_follow_ssh_home_live_and_after_reopen() {
    let root = TempRoot::new("remote-home-drift");
    let mut app = open(&root);
    let environment = ssh_with_movable_home(&root);
    let first = root.dir("guest-a");
    let second = root.dir("guest-b");
    let third = root.dir("guest-c");
    root.write("remote-home", first.to_str().unwrap());
    let core = &mut app.runtime;
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let mut claude = harness(
        "remote-claude",
        &environment.id,
        HarnessHomePolicy::Inherit,
        "/bin/claude".into(),
    );
    claude.settings.insert(
        "agentDir".into(),
        root.dir("agent-config").to_string_lossy().into(),
    );
    core.upsert_agent_harness(claude).unwrap();
    let runtime = core
        .resolve_runtime_address("remote-claude")
        .configured_instance()
        .unwrap()
        .clone();
    let initial = core.prepare_execution_context(&runtime).unwrap();
    let first_helpers = first.join(".velune/resources");
    assert_eq!(initial.resources, first_helpers);
    assert!(first_helpers.join("huihua_sessions.mts").is_file());

    root.write("remote-home", second.to_str().unwrap());
    let second_helpers = second.join(".velune/resources");
    let target = &initial.target;
    let budget = velune_agent_runtime::probe::ProbeBudget::new(std::time::Duration::from_secs(5));
    let cwd = root.dir("work");
    let launch = core.read_execution_context(&runtime).unwrap();
    let (relocated, key, _) = launch
        .prepare_launch(&runtime, Some(&cwd), &budget)
        .unwrap();
    let execution = core.resolve_runtime_execution(&runtime).unwrap();
    core.observe_prepared_creation_resources(&execution, &key.unwrap());
    let live_directory = relocated.resources;
    assert!(second_helpers.join("huihua_sessions.mts").is_file());
    assert_eq!(
        core.cached_remote_resources(target, None).unwrap(),
        second_helpers
    );
    let blocked = root.dir("blocked-guest");
    root.write("blocked-guest/.velune", b"not a directory");
    root.write("remote-home", blocked.to_str().unwrap());
    let blocked_launch = core.read_execution_context(&runtime).unwrap();
    assert!(
        blocked_launch
            .prepare_launch(&runtime, Some(&cwd), &budget)
            .is_err()
    );
    assert!(core.cached_remote_resources(target, None).is_none());

    let data = serde_json::to_vec(&BTreeMap::from([(
        relocated.target.target_identity_key(),
        first_helpers,
    )]))
    .unwrap();
    let old_cache = root.write("app/runtime-default-resources.json", &data);
    drop(app);
    root.write("remote-home", third.to_str().unwrap());
    let reopened = open(&root);
    let relocated = reopened
        .runtime
        .prepare_execution_context(&runtime)
        .unwrap();
    let third_helpers = third.join(".velune/resources");
    assert_eq!(
        [live_directory, relocated.resources],
        [second_helpers.clone(), third_helpers.clone()],
    );
    assert!(second_helpers.join("huihua_sessions.mts").is_file());
    assert!(third_helpers.join("huihua_sessions.mts").is_file());
    assert_eq!(fs::read(old_cache).unwrap(), data);
}

#[cfg(unix)]
#[test]
fn ws_intent_rejected_environment_probe_cannot_publish_old_home() {
    let root = TempRoot::new("late-remote-home");
    let mut app = open(&root);
    let mut environment = ssh_with_movable_home(&root);
    root.write("remote-home", root.dir("guest-a").to_str().unwrap());
    let core = &mut app.runtime;
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let old = core
        .prepare_environment_probe(&environment.id, None)
        .unwrap()
        .run(&velune_agent_runtime::probe::ProbeBudget::new(
            std::time::Duration::from_secs(5),
        ))
        .unwrap();
    let other_home = root.dir("guest-b");
    root.write("remote-home", other_home.to_str().unwrap());
    environment.name.push_str(" updated");
    core.upsert_agent_runtime(environment.clone()).unwrap();
    assert!(core.finish_environment_probe(&old).is_err());
    assert!(
        !root
            .path()
            .join("app/runtime-default-resources.json")
            .exists()
    );
    let (target, directory) = core.authenticated_environment_target(&environment).unwrap();
    assert!(
        core.cached_remote_resources(&target, directory.as_deref())
            .is_none()
    );
    assert_eq!(
        core.resolve_effective_remote_resources(&target, directory.as_deref())
            .unwrap(),
        other_home.join(".velune/resources")
    );
}

#[cfg(unix)]
#[test]
fn local_cage_start_is_noninteractive_single_flight_and_recovers_guest_access() {
    use velune_application_api::{
        RuntimeHealthCheck, RuntimeLifecycleAction, RuntimeLifecycleState,
    };
    let root = TempRoot::new("local-cage-start");
    let cage = mock_program(
        &root,
        "cage",
        r#"
here=${0%/*}
case "$*" in
    start)
        test ! -t 0 || exit 1
        printf 'start\n' >> "$here/calls"
        while [ ! -f "$here/release" ]; do sleep 0.02; done
        touch "$here/ready"
        ;;
    'agent capabilities')
        printf '%s\n' '{"protocol":1,"status":"completed","data":{"operations":[{"name":"status","mutates":false},{"name":"environment.start","mutates":true}]}}'
        ;;
    'agent call status')
        [ -f "$here/ready" ] || exit 1
        printf '%s\n' '{"protocol":1,"status":"completed","data":{"ready":true,"vm_running":true,"network_open":true}}'
        ;;
    'run --workdir / python3 -c '*)
        [ -f "$here/ready" ] || exit 1
        shift 3
        exec "$@"
        ;;
    *) exit 2 ;;
esac
"#,
    );
    let mut app = open(&root);
    let core = &mut app.runtime;
    let mut runtime = ssh_environment(&root, "native-cage");
    runtime.spec = RuntimeEnvironmentSpec::ClaudeCageLocal {
        cage_binary: cage,
        managed_home_root: None,
        remote_resources_directory: Some(root.path().to_string_lossy().into_owned()),
    };
    core.upsert_agent_runtime(runtime.clone()).unwrap();
    let initial = core.probe_agent_runtime(&runtime.id).unwrap().health;
    assert!(initial.capabilities.start_environment);
    assert_ne!(initial.connection, RuntimeHealthCheck::Available);
    assert!(!root.path().join("calls").exists());
    for _ in 0..2 {
        let report = core
            .control_agent_runtime_lifecycle(&runtime.id, RuntimeLifecycleAction::Start)
            .unwrap();
        assert_eq!(
            report.health.lifecycle_state,
            RuntimeLifecycleState::Starting
        );
    }
    assert!(
        core.control_agent_runtime_lifecycle(&runtime.id, RuntimeLifecycleAction::Stop)
            .is_err()
    );
    fs::write(root.path().join("release"), "").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let report = core.probe_agent_runtime(&runtime.id).unwrap();
        if report.health.lifecycle_state != RuntimeLifecycleState::Starting {
            assert_eq!(
                report.health.lifecycle_state,
                RuntimeLifecycleState::Running
            );
            assert_eq!(report.health.connection, RuntimeHealthCheck::Available);
            assert_eq!(report.health.bootstrap, RuntimeHealthCheck::Available);
            assert_eq!(report.health.resources, RuntimeHealthCheck::Available);
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        fs::read_to_string(root.path().join("calls")).unwrap(),
        "start\n"
    );
    let (target, _) = crate::runtime_catalog::environment_target(runtime.spec.clone());
    let probe = root.path().join("native-path");
    target
        .write_file_atomic(&probe, b"native cage transport")
        .unwrap();
    assert_eq!(target.read_file(&probe).unwrap(), b"native cage transport");
    assert_eq!(core.read_agent_runtime(&runtime.id).unwrap(), runtime);
}

#[cfg(unix)]
#[test]
fn local_cage_without_explicit_resources_probes_binds_claude_and_installs_helpers_across_reopen() {
    use velune_application_api::runtime_catalog::RuntimeHealthCheck;

    let root = TempRoot::new("local-cage-default-resources");
    let guest_home = root.path().join("guest-home");
    let claude_dir = guest_home.join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    let expected_resources = guest_home.join(".velune").join("resources");
    let cage = mock_program(
        &root,
        "cage",
        &format!(
            r#"case "$*" in
    'agent capabilities')
        printf '%s\n' '{{"protocol":1,"status":"completed","data":{{"operations":[{{"name":"status","mutates":false}}]}}}}'
        ;;
    'agent call status')
        printf '%s\n' '{{"protocol":1,"status":"completed","data":{{"ready":true,"vm_running":true,"network_open":true}}}}'
        ;;
    'run --workdir / python3 -c '*)
        shift 3
        HOME='{}' exec "$@"
        ;;
    *) exit 2 ;;
esac"#,
            guest_home.display()
        ),
    );

    let mut app = open(&root);
    let core = &mut app.runtime;
    let mut runtime = ssh_environment(&root, "local-cage-auto");
    runtime.spec = RuntimeEnvironmentSpec::ClaudeCageLocal {
        cage_binary: cage,
        managed_home_root: None,
        remote_resources_directory: None,
    };
    core.upsert_agent_runtime(runtime.clone()).unwrap();
    let config_before_probe = config_bytes(core);

    let probe = core.probe_agent_runtime(&runtime.id).unwrap();
    assert_eq!(probe.health.connection, RuntimeHealthCheck::Available);
    assert_eq!(probe.health.bootstrap, RuntimeHealthCheck::Available);
    assert_eq!(probe.health.resources, RuntimeHealthCheck::Available);
    assert_eq!(
        config_bytes(core),
        config_before_probe,
        "probe must remain read-only for config.json"
    );
    assert!(
        !expected_resources.exists(),
        "probe must not create ~/.velune/resources"
    );

    let mut claude = harness(
        "cage-claude",
        &runtime.id,
        HarnessHomePolicy::Inherit,
        "/usr/local/bin/claude".into(),
    );
    claude.type_id = RuntimeKind::ClaudeCode;
    claude.settings = BTreeMap::from([
        ("binary".into(), "/usr/local/bin/claude".into()),
        ("agentDir".into(), claude_dir.to_string_lossy().into_owned()),
    ]);
    core.upsert_agent_harness(claude).unwrap();

    let instance = core
        .resolve_runtime_address("cage-claude")
        .configured_instance()
        .unwrap()
        .clone();
    let context = core.prepare_execution_context(&instance).unwrap();
    assert_eq!(context.resources, expected_resources);
    assert!(
        expected_resources.join("huihua_sessions.mts").is_file(),
        "first execution preparation auto-creates and populates ~/.velune/resources"
    );

    drop(app);
    let reopened = open(&root);
    let instance = reopened
        .runtime
        .resolve_runtime_address("cage-claude")
        .configured_instance()
        .unwrap();
    let context = reopened.runtime.execution_context(instance).unwrap();
    assert_eq!(context.resources, expected_resources);
}

#[cfg(unix)]
#[test]
fn probing_saved_ssh_and_cage_projects_environment_health_without_a_harness() {
    use velune_application_api::runtime_catalog::{EnvironmentToHostLoopback, RuntimeHealthCheck};
    let root = TempRoot::new("environment-probe");
    let ssh = mock_ssh(&root);
    let cage = mock_program(
        &root,
        "cage",
        r#"case "$*" in
    'agent capabilities') printf '%s\n' '{"protocol":1,"status":"completed","data":{"operations":[{"name":"status","mutates":false}]}}' ;;
    'agent call status') printf '%s\n' '{"protocol":1,"status":"completed","data":{"ready":true,"vm_running":true,"network_open":false}}' ;;
    *) exit 2 ;;
esac"#,
    );
    let resource_dir = root.path().join("guest resources");
    fs::create_dir(&resource_dir).unwrap();

    let mut app = open(&root);
    let core = &mut app.runtime;
    let mut environment = ssh_environment(&root, "ssh-probe");
    let mut cage_environment = ssh_environment(&root, "cage-probe");
    cage_environment.spec = RuntimeEnvironmentSpec::ClaudeCage {
        binary: ssh,
        destination: "synthetic-cage".into(),
        port: None,
        managed_home_root: None,
        remote_resources_directory: Some(resource_dir.to_string_lossy().into_owned()),
        cage_binary: Some(cage),
        profile_or_instance: None,
        allow_host_loopback_tunnel: false,
    };
    let absent_resource_dir = root.path().join("absent");
    let RuntimeEnvironmentSpec::Ssh {
        remote_resources_directory,
        ..
    } = &mut environment.spec
    else {
        unreachable!();
    };
    *remote_resources_directory = Some(absent_resource_dir.to_string_lossy().into_owned());
    core.upsert_agent_runtime(environment.clone()).unwrap();
    core.upsert_agent_runtime(cage_environment.clone()).unwrap();
    assert!(core.list_agent_harnesses().is_empty());
    let initial = config_bytes(core);

    let ssh = core.probe_agent_runtime(&environment.id).unwrap();
    assert_eq!(ssh.runtime_id, environment.id);
    let ssh = ssh.health;
    assert_eq!(ssh.connection, RuntimeHealthCheck::Available);
    assert_eq!(ssh.bootstrap, RuntimeHealthCheck::Available);
    assert!(matches!(
        ssh.resources,
        RuntimeHealthCheck::Unavailable { .. }
    ));
    assert_eq!(
        ssh.capabilities.environment_to_host_loopback,
        EnvironmentToHostLoopback::ReverseTunnel,
    );
    assert!(!absent_resource_dir.exists());

    let cage = core.probe_agent_runtime(&cage_environment.id).unwrap();
    assert_eq!(cage.runtime_id, cage_environment.id);
    let cage = cage.health;
    assert_eq!(cage.connection, RuntimeHealthCheck::Available);
    assert_eq!(cage.resources, RuntimeHealthCheck::Available);
    assert_eq!(cage.cage_agent, RuntimeHealthCheck::Available);
    assert!(cage.cage_status.as_ref().unwrap().ready);
    assert_eq!(
        cage.capabilities.environment_to_host_loopback,
        EnvironmentToHostLoopback::Unsupported,
    );
    let summaries = core.capture_agent_runtime_summaries().read();
    assert_eq!(
        summaries
            .iter()
            .find(|item| item.id == cage_environment.id)
            .unwrap()
            .health
            .as_ref(),
        Some(&cage),
    );
    assert_eq!(config_bytes(core), initial);
}
