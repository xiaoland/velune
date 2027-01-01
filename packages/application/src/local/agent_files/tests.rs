use super::*;
use velune_test_support::{BOOTSTRAP_SSH, TempRoot};

#[test]
fn a_reopened_file_origin_does_not_follow_a_harness_rebinding() {
    let root = TempRoot::new("agent-file-origin");
    let options = || crate::Options {
        home_directory: root.dir("application"),
        resources_directory: root.dir("resources"),
    };
    let binary = root.executable("ssh", BOOTSTRAP_SSH);
    let execution = crate::RuntimeExecution {
        transport: crate::RuntimeTransport::Ssh {
            binary: binary.display().to_string(),
            destination: "retained-guest".into(),
            port: None,
        },
        remote_resources_directory: Some(root.dir("guest-resources").display().to_string()),
        ..Default::default()
    };
    let mut runtime: RuntimeInstance = serde_json::from_value(json!({
        "id":"source", "name":"Source", "enabled":true, "typeId":"claude-code-2.1",
        "gatewayId":"default", "settings":{
            "binary":"/usr/bin/false", "nodeBinary":"/usr/bin/false", "agentDir":root.dir("claude")
        }
    }))
    .unwrap();
    let old_id = "source:old-native";
    let remote = {
        runtime.set_execution(execution).unwrap();
        let mut app = crate::Application::open(options()).unwrap();
        let core = &mut app.runtime;
        core.upsert_legacy_harness(runtime.clone()).unwrap();
        let files = core
            .agent_files_for_runtime(
                core.resolve_runtime_address("source")
                    .configured_instance()
                    .unwrap(),
            )
            .unwrap();
        let machine = files.machine().unwrap();
        core.record_file_origin(old_id, || Ok(files)).unwrap();
        machine
    };
    let mut retained = runtime.clone();
    retained.id = "retained".into();
    let mut app = crate::Application::open(options()).unwrap();
    let core = &mut app.runtime;
    core.upsert_legacy_harness(retained).unwrap();
    runtime.set_execution(Default::default()).unwrap();
    core.upsert_legacy_harness(runtime).unwrap();
    let configured = core
        .agent_files_for_runtime(
            core.resolve_runtime_address("source")
                .configured_instance()
                .unwrap(),
        )
        .unwrap();
    assert!(configured.native().unwrap().is_host());
    let recorded = core.recorded_agent_files("source", old_id).unwrap();
    assert_eq!(recorded.machine().as_deref(), Some(remote.as_str()));
    assert!(!recorded.native().unwrap().is_host());
}
