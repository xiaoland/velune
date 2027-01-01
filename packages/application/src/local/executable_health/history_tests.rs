use super::*;

#[test]
fn pinned_local_cohub_history_can_read_after_a_version_probe_times_out() {
    let root = velune_test_support::TempRoot::new("cohub-history-probe-timeout");
    let node = root.executable("cohub-node", velune_test_support::COHUB_PYTHON_NODE);
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let mut runtime = RuntimeInstance {
        id: "cohub-fixture".into(),
        name: "Cohub Fixture".into(),
        enabled: true,
        type_id: RuntimeKind::Cohub,
        gateway_id: "default".into(),
        settings: BTreeMap::from([("nodeBinary".into(), node.to_string_lossy().into_owned())]),
    };
    let timeout = ProbeTimeout {
        field: NodeBinary,
        path: None,
    };
    let version_mismatch = NodeVersionUnsupported {
        field: NodeBinary,
        path: node.to_string_lossy().into_owned(),
        detected: "22.0.0".into(),
        required: "24.0.0".into(),
    };
    for (failure, searched, can_read_history) in [
        (timeout.clone(), false, true),
        (version_mismatch, false, false),
        (timeout, true, false),
    ] {
        if searched {
            runtime
                .settings
                .insert("nodeBinary".into(), FOLLOW_SEARCH.into());
        }
        core.runtime_instances = vec![runtime.clone()];
        let probe = core.executable_probe(&runtime);
        assert!(core.observe_executables(vec![ExecutableObservation {
            runtime: probe.runtime,
            generation: probe.generation,
            diagnostic: None,
            location: probe.location,
            resolved: Vec::new(),
            failure: Some(failure.clone()),
            started: Instant::now(),
            files: BTreeMap::new(),
        }]));

        assert!(matches!(
            &core.executable_health_map()[&runtime.id],
            HarnessExecutableHealth::Unavailable { reason, .. } if reason == &failure
        ));
        let source = core.list_source_key(&runtime);
        assert_eq!(source.is_ok(), can_read_history, "{failure:?}");
        if let Ok(source) = source {
            let runtime_source::Reader::Cohub(config) = source.reader() else {
                panic!("expected Cohub history source");
            };
            assert_eq!(config.node_binary, node);
        }
    }
    app.close().unwrap();
}
