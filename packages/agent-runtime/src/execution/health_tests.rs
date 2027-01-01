use super::*;
use crate::probe::ProbeBudget;
use std::os::unix::fs::PermissionsExt;
use velune_test_support::TempRoot;

fn fake_program(root: &TempRoot, name: &str, source: &str) -> PathBuf {
    let binary = root.path().join(name);
    fs::write(&binary, format!("#!/bin/sh\n{source}")).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    binary
}

fn ssh(binary: PathBuf) -> SshTarget {
    SshTarget {
        binary,
        destination: "synthetic".into(),
        port: None,
    }
}

fn working_ssh(root: &TempRoot) -> SshTarget {
    ssh(fake_program(
        root,
        "ssh",
        r#"
case " $* " in
    *" BatchMode=yes "*" StrictHostKeyChecking=yes "*" UpdateHostKeys=no "*" ClearAllForwardings=yes "*) ;;
    *) exit 1 ;;
esac
for arg do remote=$arg; done
exec /bin/sh -c "$remote"
"#,
    ))
}

fn budget() -> ProbeBudget {
    ProbeBudget::new(Duration::from_secs(30))
}

#[test]
fn local_probe_checks_python_and_resources_without_creating_directories() {
    let root = TempRoot::new("local-health");
    let target = ExecutionTarget::Local;
    let bundle = root.path().join("read-only-bundle");
    fs::create_dir(&bundle).unwrap();
    fs::set_permissions(&bundle, fs::Permissions::from_mode(0o500)).unwrap();
    let report = target.probe_environment(Some(&bundle), &budget());
    fs::set_permissions(&bundle, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(report.connection, RuntimeHealthCheck::Available);
    assert_eq!(report.bootstrap, RuntimeHealthCheck::Available);
    assert_eq!(report.resources, RuntimeHealthCheck::Available);
    assert!(matches!(
        report.cage_agent,
        RuntimeHealthCheck::Unsupported { .. }
    ));

    let absent = root.path().join("uncreated");
    let report = target.probe_environment(Some(&absent), &budget());
    assert!(matches!(
        report.resources,
        RuntimeHealthCheck::Unavailable { .. }
    ));
    assert!(!absent.exists());
}

#[test]
fn ssh_probe_reports_connection_bootstrap_and_resource_directory_separately() {
    let root = TempRoot::new("ssh-health");
    let target = ExecutionTarget::Ssh(working_ssh(&root));
    let resources = root.path().join("resources with 'quotes'");
    let absent = target.probe_environment(Some(&resources), &budget());
    assert_eq!(absent.connection, RuntimeHealthCheck::Available);
    assert_eq!(absent.bootstrap, RuntimeHealthCheck::Available);
    assert!(matches!(
        absent.resources,
        RuntimeHealthCheck::Unavailable { .. }
    ));
    assert!(!resources.exists());

    fs::create_dir(&resources).unwrap();
    let present = target.probe_environment(Some(&resources), &budget());
    assert_eq!(present.resources, RuntimeHealthCheck::Available);
    if unsafe { libc::geteuid() } != 0 {
        let original = fs::metadata(&resources).unwrap().permissions();
        fs::set_permissions(&resources, fs::Permissions::from_mode(0o500)).unwrap();
        let read_only = target.probe_environment(Some(&resources), &budget());
        fs::set_permissions(&resources, original).unwrap();
        assert!(matches!(
            read_only.resources,
            RuntimeHealthCheck::Unavailable { .. }
        ));
    }

    let no_python = ExecutionTarget::Ssh(ssh(fake_program(
        &root,
        "ssh-no-python",
        r#"for arg do remote=$arg; done
[ "$remote" = true ]
"#,
    )));
    let failed = no_python.probe_environment(Some(&resources), &budget());
    assert_eq!(failed.connection, RuntimeHealthCheck::Available);
    assert!(matches!(
        failed.bootstrap,
        RuntimeHealthCheck::Unavailable { .. }
    ));
    assert!(matches!(
        failed.resources,
        RuntimeHealthCheck::Unknown { .. }
    ));
}

#[test]
fn failed_ssh_connection_does_not_probe_bootstrap_or_expose_stderr() {
    let root = TempRoot::new("ssh-health-failed");
    let target = ExecutionTarget::Ssh(ssh(fake_program(
        &root,
        "ssh",
        r#"
for arg do remote=$arg; done
printf '%s\n' "$remote" >> "${0%/*}/calls"
echo private-diagnostic >&2
exit 255
"#,
    )));
    let report = target.probe_environment(Some(root.path()), &budget());
    assert!(matches!(
        report.connection,
        RuntimeHealthCheck::Unavailable { .. }
    ));
    assert!(matches!(
        report.bootstrap,
        RuntimeHealthCheck::Unknown { .. }
    ));
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("private-diagnostic")
    );
    assert_eq!(
        fs::read_to_string(root.path().join("calls")).unwrap(),
        "true\n"
    );
}

#[test]
fn cage_status_requires_an_explicit_read_only_capability() {
    let root = TempRoot::new("cage-health");
    let ssh = working_ssh(&root);
    let binary = fake_program(
        &root,
        "cage",
        r#"
printf '%s\n' "$*" >> "${0%/*}/cage-calls"
case "$*" in
    'agent capabilities') cat "${0%/*}/capabilities" ;;
    'agent call status') printf '%s\n' '{"protocol":1,"status":"completed","data":{"ready":false,"vm_running":true,"network_open":false,"config_path":"private-path"}}' ;;
    'agent doctor') printf '%s\n' '{"protocol":1,"status":"completed","data":{"checks":[],"environment":{"ready":false,"vm_running":false}}}' ;;
    *) exit 2 ;;
esac
"#,
    );

    let capabilities = root.path().join("capabilities");
    let calls = root.path().join("cage-calls");
    let target = |profile_or_instance| {
        ExecutionTarget::ClaudeCage(ClaudeCageTarget {
            ssh: ssh.clone(),
            cage_binary: Some(binary.clone()),
            profile_or_instance,
            allow_host_loopback_tunnel: false,
        })
    };
    for operations in [
        json!([{"name":"environment.start","mutates":true}]),
        json!([{"name":"status","mutates":true}]),
        json!([{"name":"status","mutates":false},{"name":"status","mutates":true}]),
    ] {
        fs::write(
            &capabilities,
            json!({"protocol":1,"status":"completed","data":{"operations":operations}}).to_string(),
        )
        .unwrap();
        let report = target(None).probe_environment(Some(root.path()), &budget());
        assert_eq!(report.resources, RuntimeHealthCheck::Available);
        assert!(matches!(
            report.cage_agent,
            RuntimeHealthCheck::Unsupported { .. }
        ));
        assert_eq!(report.cage_status, None);
        assert_eq!(fs::read_to_string(&calls).unwrap(), "agent capabilities\n");
        fs::remove_file(&calls).unwrap();
    }

    fs::write(
        &capabilities,
        r#"{"protocol":1,"status":"completed","data":{"operations":[{"name":"status","mutates":false}]}}"#,
    )
    .unwrap();
    let unbound = target(Some("another-instance".into())).probe_environment(None, &budget());
    assert!(matches!(
        unbound.cage_agent,
        RuntimeHealthCheck::Unsupported { .. }
    ));
    assert_eq!(fs::read_to_string(&calls).unwrap(), "agent capabilities\n");
    fs::remove_file(&calls).unwrap();

    let bound = target(None).probe_environment(None, &budget());
    assert_eq!(bound.cage_agent, RuntimeHealthCheck::Available);
    assert_eq!(
        bound.cage_status,
        Some(CageEnvironmentStatus {
            ready: false,
            vm_running: true,
            network_open: Some(false)
        })
    );
    assert!(
        !serde_json::to_string(&bound)
            .unwrap()
            .contains("private-path")
    );
    assert_eq!(
        fs::read_to_string(&calls).unwrap(),
        "agent capabilities\nagent call status\n"
    );
    fs::remove_file(&calls).unwrap();

    fs::write(
        &capabilities,
        r#"{"protocol":1,"status":"completed","data":{"operations":[],"commands":["doctor","init"]}}"#,
    )
    .unwrap();
    let doctor = target(None).probe_environment(None, &budget());
    assert_eq!(doctor.cage_agent, RuntimeHealthCheck::Available);
    assert_eq!(
        doctor.cage_status,
        Some(CageEnvironmentStatus {
            ready: false,
            vm_running: false,
            network_open: None
        }),
    );
    assert_eq!(
        fs::read_to_string(&calls).unwrap(),
        "agent capabilities\nagent doctor\n"
    );
}

#[test]
fn an_unavailable_or_invalid_cage_cli_preserves_guest_observations() {
    let root = TempRoot::new("cage-health-legacy");
    let host_cli = fake_program(
        &root,
        "legacy-cage",
        r#"
printf '%s\n' "$*" >> "${0%/*}/legacy-calls"
echo unknown command >&2
exit 2
"#,
    );
    for binary in [host_cli, "relative/cage".into()] {
        let mut cage = ClaudeCageTarget::new(working_ssh(&root));
        cage.cage_binary = Some(binary);
        let report =
            ExecutionTarget::ClaudeCage(cage).probe_environment(Some(root.path()), &budget());
        assert_eq!(report.connection, RuntimeHealthCheck::Available);
        assert_eq!(report.bootstrap, RuntimeHealthCheck::Available);
        assert_eq!(report.resources, RuntimeHealthCheck::Available);
        assert_ne!(report.cage_agent, RuntimeHealthCheck::Available);
        assert_eq!(report.cage_status, None);
    }
    assert_eq!(
        fs::read_to_string(root.path().join("legacy-calls")).unwrap(),
        "agent capabilities\n"
    );
}

#[test]
fn cage_restart_requires_unique_mutating_operations_and_a_confirmed_stop() {
    let root = TempRoot::new("cage-lifecycle");
    let cli = fake_program(
        &root,
        "cage",
        r#"
if [ "$3" = 'environment.stop' ]; then
    [ "$4" = '--wait' ] && [ "${5%ms}" -gt 0 ] && [ "${5%ms}" -le 30000 ] || exit 3
    printf '%s\n' 'agent call environment.stop' >> "${0%/*}/calls"
else
    printf '%s\n' "$*" >> "${0%/*}/calls"
fi
case "$*" in
    'agent capabilities') cat "${0%/*}/capabilities" ;;
    'agent call environment.stop --wait '*ms) cat "${0%/*}/stop" ;;
    'agent call environment.start') printf '%s\n' '{"protocol":1,"status":"accepted","data":{"id":"synthetic-start","kind":"start","running":true}}' ;;
    'agent call status') printf '%s\n' '{"protocol":1,"status":"completed","data":{"ready":false,"vm_running":false,"job":{"kind":"start","running":true}}}' ;;
    *) exit 2 ;;
esac
"#,
    );
    let target = |profile_or_instance| {
        ExecutionTarget::ClaudeCage(ClaudeCageTarget {
            ssh: working_ssh(&root),
            cage_binary: Some(cli.clone()),
            profile_or_instance,
            allow_host_loopback_tunnel: false,
        })
    };
    let calls = root.path().join("calls");
    let write_capabilities = |operations| {
        fs::write(
            root.path().join("capabilities"),
            json!({"protocol":1,"status":"completed","data":{"operations":operations}}).to_string(),
        )
        .unwrap();
    };
    let action = RuntimeLifecycleAction::Restart;
    let scoped = target(Some("unverified-instance".into()));
    assert_eq!(
        scoped
            .lifecycle(action, None, &budget())
            .unwrap_err()
            .code(),
        "unsupported"
    );
    assert!(!calls.exists());
    let target = target(None);
    let start = json!({"name":"environment.start","mutates":true});
    let stop = json!({"name":"environment.stop","mutates":true});
    let status = json!({"name":"status","mutates":false});
    fs::write(root.path().join("capabilities"), " ".repeat(128 * 1024 + 1)).unwrap();
    assert_eq!(
        target
            .lifecycle(action, None, &budget())
            .unwrap_err()
            .code(),
        "output_limit"
    );
    assert_eq!(fs::read_to_string(&calls).unwrap(), "agent capabilities\n");
    fs::remove_file(&calls).unwrap();
    for operations in [
        json!([start, {"name":"environment.stop","mutates":false}]),
        json!([start, stop, stop]),
        json!([stop]),
    ] {
        write_capabilities(operations);
        assert_eq!(
            target
                .lifecycle(action, None, &budget())
                .unwrap_err()
                .code(),
            "unsupported"
        );
        assert_eq!(fs::read_to_string(&calls).unwrap(), "agent capabilities\n");
        fs::remove_file(&calls).unwrap();
    }

    write_capabilities(json!([start, stop, status]));
    let stop_reply = root.path().join("stop");
    fs::write(
        &stop_reply,
        r#"{"protocol":1,"status":"accepted","data":{"kind":"stop","running":true}}"#,
    )
    .unwrap();
    assert!(target.lifecycle(action, None, &budget()).is_err());
    assert_eq!(
        fs::read_to_string(&calls).unwrap(),
        "agent capabilities\nagent call environment.stop\n"
    );
    fs::remove_file(&calls).unwrap();

    fs::write(
        stop_reply,
        r#"{"protocol":1,"status":"completed","data":{}}"#,
    )
    .unwrap();
    let health = target.lifecycle(action, None, &budget()).unwrap();
    assert_eq!(health.lifecycle_state, RuntimeLifecycleState::Starting);
    assert!(health.capabilities.start_environment);
    assert!(health.capabilities.stop_environment);
    assert!(health.capabilities.restart_environment);
    assert_eq!(
        fs::read_to_string(&calls).unwrap(),
        "agent capabilities\nagent call environment.stop\nagent call environment.start\nagent capabilities\nagent call status\n"
    );
}

#[test]
fn stopped_cage_reports_start_capability_without_waiting_for_guest_ssh() {
    let root = TempRoot::new("stopped-cage-health");
    let ssh = ssh(fake_program(
        &root,
        "ssh",
        r#"
touch "${0%/*}/ssh-started"
exec /bin/sleep 30
"#,
    ));
    let cli = fake_program(
        &root,
        "cage",
        r#"
case "$*" in
    'agent capabilities') printf '%s\n' '{"protocol":1,"status":"completed","data":{"operations":[{"name":"status","mutates":false},{"name":"environment.start","mutates":true}]}}' ;;
    'agent call status') printf '%s\n' '{"protocol":1,"status":"completed","data":{"ready":false,"vm_running":false}}' ;;
    *) exit 2 ;;
esac
"#,
    );
    let mut cage = ClaudeCageTarget::new(ssh);
    cage.cage_binary = Some(cli);
    let report = ExecutionTarget::ClaudeCage(cage).probe_environment(Some(root.path()), &budget());
    assert_eq!(report.lifecycle_state, RuntimeLifecycleState::Stopped);
    assert!(report.capabilities.start_environment);
    assert!(!report.capabilities.stop_environment);
    assert!(matches!(
        report.connection,
        RuntimeHealthCheck::Unavailable { .. }
    ));
    assert!(matches!(
        report.bootstrap,
        RuntimeHealthCheck::Unknown { .. }
    ));
    assert!(!root.path().join("ssh-started").exists());
}

#[test]
fn cancelling_a_probe_stops_the_in_flight_step_and_skips_later_steps() {
    let root = TempRoot::new("cage-health-cancel");
    let ssh = ssh(fake_program(&root, "ssh", r#"touch "${0%/*}/ssh-started""#));
    let cage_binary = fake_program(
        &root,
        "cage",
        r#"
touch "${0%/*}/cage-started"
exec /bin/sleep 30
"#,
    );
    let target = ExecutionTarget::ClaudeCage(ClaudeCageTarget {
        ssh,
        cage_binary: Some(cage_binary),
        profile_or_instance: None,
        allow_host_loopback_tunnel: false,
    });
    let budget = budget();
    let report = thread::scope(|scope| {
        let job = scope.spawn(|| target.probe_environment(Some(root.path()), &budget));
        while !root.path().join("cage-started").exists() && !budget.finished() {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(root.path().join("cage-started").exists());
        budget.cancel();
        job.join().unwrap()
    });
    assert!(matches!(
        report.connection,
        RuntimeHealthCheck::Unknown { .. }
    ));
    assert!(matches!(
        report.bootstrap,
        RuntimeHealthCheck::Unknown { .. }
    ));
    assert!(matches!(
        report.cage_agent,
        RuntimeHealthCheck::Unknown { .. }
    ));
    assert!(!root.path().join("ssh-started").exists());
}

#[test]
fn ready_cage_behind_a_dead_ssh_target_points_to_the_cli_connection() {
    let root = TempRoot::new("cage-ssh-stale");
    let ssh = ssh(fake_program(
        &root,
        "ssh",
        "echo 'Connection refused' >&2\nexit 255\n",
    ));
    let binary = fake_program(
        &root,
        "cage",
        r#"
case "$*" in
    'agent capabilities') printf '%s\n' '{"protocol":1,"status":"completed","data":{"operations":[{"name":"status","mutates":false}]}}' ;;
    'agent call status') printf '%s\n' '{"protocol":1,"status":"completed","data":{"ready":true,"vm_running":true,"network_open":true}}' ;;
    *) exit 2 ;;
esac
"#,
    );
    let report = ExecutionTarget::ClaudeCage(ClaudeCageTarget {
        ssh,
        cage_binary: Some(binary),
        profile_or_instance: None,
        allow_host_loopback_tunnel: false,
    })
    .probe_environment(None, &budget());
    let RuntimeHealthCheck::Unavailable { reason } = report.connection else {
        panic!("unexpected connection check: {:?}", report.connection);
    };
    assert!(reason.contains("Cage 命令行"), "{reason}");
}

#[test]
fn local_cage_and_ssh_probe_default_resources_dir_without_mutating_guest_fs() {
    let root = TempRoot::new("default-resources-probe");
    let guest_home = root.path().join("guest-home");
    fs::create_dir(&guest_home).unwrap();
    let expected = guest_home.join(".velune").join("resources");
    let target = guest_cage(&root, &guest_home);
    let (report, resolved) = target.probe_environment_with_resolved_resources(None, &budget());
    assert_eq!(report.connection, RuntimeHealthCheck::Available);
    assert_eq!(report.bootstrap, RuntimeHealthCheck::Available);
    assert_eq!(report.resources, RuntimeHealthCheck::Available);
    assert_eq!(resolved.as_deref(), Some(expected.as_path()));
    assert!(
        !guest_home.join(".velune").exists(),
        "read-only probe must not create ~/.velune"
    );

    fs::write(guest_home.join(".velune"), b"not-a-dir").unwrap();
    let (blocked, resolved_blocked) =
        target.probe_environment_with_resolved_resources(None, &budget());
    assert!(matches!(
        blocked.resources,
        RuntimeHealthCheck::Unavailable { .. }
    ));
    assert_eq!(resolved_blocked, None);
}

fn guest_cage(root: &TempRoot, guest_home: &Path) -> ExecutionTarget {
    let cage = fake_program(
        root,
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
    ExecutionTarget::ClaudeCageLocal(LocalCageTarget { binary: cage })
}

#[test]
fn environment_identity_is_created_in_the_cage_guest_not_its_host() {
    let root = TempRoot::new("cage-identity");
    let guest_home = root.dir("guest-home");
    let host = root.dir("host");
    let cage = guest_cage(&root, &guest_home);
    let id = cage.environment_identity(&host, None, &budget()).unwrap();
    assert!(!host.join("environment-id").exists());
    let guest = ExecutionTarget::Local
        .environment_identity(&guest_home.join(".velune"), None, &budget())
        .unwrap();
    assert_eq!(guest, id);
    assert_ne!(
        ExecutionTarget::Local
            .environment_identity(&host, None, &budget())
            .unwrap(),
        id
    );
}
