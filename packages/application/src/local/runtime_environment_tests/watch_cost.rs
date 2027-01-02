use super::*;

#[test]
fn watch_cost_quota_capture_and_file_store_planning_do_not_probe_remote_resources() {
    let root = TempRoot::new("watch-cost");
    let mut app = open(&root);
    let core = &mut app.runtime;
    let home = root.dir("guest");
    let calls = root.path().join("ssh-calls");
    let ssh = root.executable(
        "ssh",
        &format!(
            r#"#!/bin/sh
set -eu
printf 'ssh\n' >> '{}'
for arg do remote=$arg; done
HOME='{}' exec /bin/sh -c "$remote"
"#,
            calls.display(),
            home.display()
        ),
    );
    let mut environment = ssh_environment(&root, "quota-no-probe");
    let RuntimeEnvironmentSpec::Ssh {
        binary,
        managed_home_root,
        remote_resources_directory,
        ..
    } = &mut environment.spec
    else {
        unreachable!()
    };
    *binary = ssh.display().to_string();
    *managed_home_root = Some(root.dir("managed").display().to_string());
    *remote_resources_directory = None;
    core.upsert_agent_runtime(environment.clone()).unwrap();
    let entry = harness(
        "quota-watch-agent",
        &environment.id,
        HarnessHomePolicy::Managed,
        root.path().join("claude").display().to_string(),
    );
    core.upsert_agent_harness(entry.clone()).unwrap();
    let runtime = core
        .resolve_runtime_address(&entry.id)
        .configured_instance()
        .unwrap();
    let count = || fs::read_to_string(&calls).map_or(0, |text| text.lines().count());
    // The old quota capture constructed a full execution context each time.
    let before = count();
    let started = std::time::Instant::now();
    let _ = core.execution_context(runtime);
    let baseline = started.elapsed();
    assert_eq!(
        count(),
        before + 1,
        "fixture must observe the old context's SSH probe"
    );
    let started = std::time::Instant::now();
    for _ in 0..4 {
        assert!(core.native_quota_source(runtime).is_ok());
    }
    let captures = started.elapsed();
    let started = std::time::Instant::now();
    for _ in 0..4 {
        assert!(!core.native_file_stores().contains_key(&entry.id));
    }
    let stores = started.elapsed();
    assert_eq!(
        count(),
        before + 1,
        "idle quota and watch planning must not perform SSH"
    );
    eprintln!(
        "old quota context: {:?}, one SSH; four quota captures: {:?}, four file-store plans: {:?}, zero SSH",
        baseline, captures, stores
    );
}
