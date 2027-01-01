use super::*;
use velune_application_api::RuntimeKind;

fn instance(id: &str, execution: Option<&str>) -> RuntimeInstance {
    let mut settings = std::collections::BTreeMap::from([
        ("acpLaunch".into(), "test launch".into()),
        ("newConversation".into(), "test policy".into()),
        ("modelAutoCompactions".into(), "test rules".into()),
    ]);
    if let Some(raw) = execution {
        settings.insert(EXECUTION_SETTING.into(), raw.into());
    }
    RuntimeInstance {
        id: id.into(),
        name: format!("Harness {id}"),
        enabled: false,
        type_id: RuntimeKind::Acp,
        gateway_id: "custom".into(),
        settings,
    }
}

fn ssh_binary() -> &'static str {
    if cfg!(windows) {
        r"C:\synthetic\ssh.exe"
    } else {
        "/synthetic/ssh"
    }
}

fn ssh(home: serde_json::Value, port: Option<u16>, resources: Option<&str>) -> String {
    serde_json::json!({
        "transport": {"ssh": {
            "binary": ssh_binary(),
            "destination": "dev@build.example",
            "port": port,
        }},
        "home": home,
        "remoteResourcesDirectory": resources,
    })
    .to_string()
}

#[test]
fn deduplicates_exact_ssh_specs_and_keeps_harness_ids_and_home_policies() {
    use serde_json::json;

    let raw_inherit = ssh(json!("inherit"), None, Some("/srv/res"));
    let raw_existing = ssh(
        json!({"existing": {"path": "/home/existing"}}),
        None,
        Some("/srv/res"),
    );
    let raw_managed = ssh(
        json!({"managed": {"remote_root": "/managed"}}),
        None,
        Some("/srv/res"),
    );
    let raw_explicit_port = ssh(json!("inherit"), Some(22), Some("/srv/res"));
    let instances = vec![
        instance("z-inherit", Some(&raw_inherit)),
        instance("a-existing", Some(&raw_existing)),
        instance("managed", Some(&raw_managed)),
        instance("explicit-port", Some(&raw_explicit_port)),
        instance("local", None),
    ];
    let (runtimes, harnesses) = migrate_runtime_instances(instances.clone()).unwrap();
    assert_eq!(runtimes.len(), 3);
    #[cfg(not(windows))]
    assert_eq!(
        runtimes[0].id,
        "ssh-ce053a8bb267e9392133c13a11c7ea87b4119b1f0d8641f381bd57d8f91e702e",
    );
    assert_eq!(
        serde_json::to_value(&runtimes[0].spec).unwrap(),
        json!({
            "kind": "ssh",
            "binary": ssh_binary(),
            "destination": "dev@build.example",
            "port": null,
            "managedHomeRoot": null,
            "remoteResourcesDirectory": "/srv/res",
        }),
    );
    assert_eq!(
        serde_json::to_value(&harnesses[1].runtime_binding).unwrap(),
        json!({
            "kind": "bound",
            "runtimeId": runtimes[0].id,
            "home": {"kind": "existing", "path": "/home/existing"},
        }),
    );
    let (spec, home) = resolve_binding(&runtimes, &harnesses[2]).unwrap();
    assert_eq!(spec, runtimes[1].spec);
    assert_eq!(
        home,
        RuntimeHome::Managed {
            remote_root: Some("/managed".into())
        }
    );
    assert_ne!(runtimes[0].id, runtimes[2].id);
    assert_eq!(runtimes[2].name, "dev@build.example");
    assert_eq!(
        project_instance(&runtimes, &harnesses[4]).unwrap(),
        instances[4]
    );
    for (harness, old) in harnesses.iter().zip(instances) {
        assert_eq!(harness.id, old.id);
        assert_eq!(harness.name, old.name);
        assert_eq!(harness.enabled, old.enabled);
        assert_eq!(harness.gateway_id, old.gateway_id);
        assert_eq!(harness.type_id, old.type_id);
        let projected = project_instance(&runtimes, harness).unwrap();
        assert_eq!(
            projected.execution_settings().unwrap(),
            old.execution_settings().unwrap()
        );
        assert_eq!(harness.legacy_execution_raw, None);
        assert!(!harness.settings.contains_key(EXECUTION_SETTING));
        assert!(
            harness
                .settings
                .iter()
                .all(|(key, value)| old.settings.get(key) == Some(value))
        );
    }
}

#[test]
fn preserves_unparseable_and_ignored_settings_without_using_them_for_execution() {
    let invalid = r#"{"transport":"local","home":{"existing":{"path":"relative"}}}"#;
    let unknown = r#"{"transport":"local","home":"inherit","future":{"sensitive":"hidden"}}"#;
    let ignored = r#"{"transport":"local","home":"inherit","remoteResourcesDirectory":"unused"}"#;
    let old = vec![
        instance("unresolved", Some(invalid)),
        instance("future", Some(unknown)),
        instance("ignored", Some(ignored)),
    ];
    let (runtimes, harnesses) = migrate_runtime_instances(old.clone()).unwrap();
    assert!(runtimes.is_empty());
    assert_eq!(
        serde_json::to_value(&harnesses[0].runtime_binding).unwrap(),
        serde_json::json!({"kind": "legacyUnresolved", "rawExecution": invalid}),
    );
    assert!(resolve_binding(&runtimes, &harnesses[0]).is_err());
    let summary = project_instance(&runtimes, &harnesses[0]).unwrap();
    assert!(summary.execution_settings().is_err());
    assert_ne!(summary.settings["execution"], invalid);
    assert!(!format!("{:?}", harnesses[0].runtime_binding).contains(invalid));
    for (harness, raw) in harnesses[1..].iter().zip([unknown, ignored]) {
        assert_eq!(harness.legacy_execution_raw.as_deref(), Some(raw));
        assert_eq!(
            resolve_binding(&runtimes, harness).unwrap(),
            (RuntimeEnvironmentSpec::Local, RuntimeHome::Inherit),
        );
    }
}

#[test]
fn reuses_equivalent_custom_environment_and_rebinds_after_a_shared_edit() {
    let raw = ssh(serde_json::json!("inherit"), None, None);
    let (mut runtimes, harnesses) =
        migrate_runtime_instances(vec![instance("old", Some(&raw))]).unwrap();
    let new_id = runtimes[0].id.clone();
    runtimes[0].id = "chosen".into();
    let reused = bind_legacy(&mut runtimes, instance("new", Some(&raw))).unwrap();
    assert_eq!(
        reused.runtime_binding,
        HarnessRuntimeBinding::Bound {
            runtime_id: "chosen".into(),
            home: HarnessHomePolicy::Inherit,
        },
    );
    assert_eq!(runtimes.len(), 1);
    runtimes[0].id = new_id;
    let RuntimeEnvironmentSpec::Ssh { port, .. } = &mut runtimes[0].spec else {
        panic!("expected SSH");
    };
    *port = Some(22);
    let edited = runtimes[0].clone();
    let mut migration = runtimes.clone();
    assert!(
        convert_instance(
            &mut migration,
            instance("other", Some(&raw)),
            Conversion::Migration
        )
        .is_err()
    );
    assert_eq!(migration, runtimes);
    let rebound = bind_legacy(&mut runtimes, instance("other", Some(&raw))).unwrap();
    assert_eq!(runtimes.len(), 2);
    assert_eq!(runtimes[0], edited);
    assert_eq!(runtimes[1].id, format!("{}-1", edited.id));
    assert_eq!(
        resolve_binding(&runtimes, &harnesses[0]).unwrap().0,
        edited.spec,
    );
    assert_eq!(
        project_instance(&runtimes, &rebound)
            .unwrap()
            .execution()
            .unwrap()
            .transport,
        instance("other", Some(&raw)).execution().unwrap().transport
    );
}

#[test]
fn missing_resources_allow_migration_and_default_binding_resolution() {
    let raw = ssh(serde_json::json!("inherit"), None, None);
    let acp = instance("acp", Some(&raw));
    let mut other = instance("claude", Some(&raw));
    other.type_id = RuntimeKind::ClaudeCode;
    let (runtimes, harnesses) = migrate_runtime_instances(vec![acp, other]).unwrap();
    assert!(resolve_binding(&runtimes, &harnesses[0]).is_ok());
    assert!(resolve_binding(&runtimes, &harnesses[1]).is_ok());
    assert!(legacy_execution(&runtimes, &harnesses[0]).is_ok());
    assert!(legacy_execution(&runtimes, &harnesses[1]).is_err());
}

#[test]
fn cage_projection_keeps_harness_identity_and_fails_closed_for_legacy_readers() {
    let (_, mut harnesses) =
        migrate_runtime_instances(vec![instance("cage-harness", None)]).unwrap();
    let harness = &mut harnesses[0];
    harness.type_id = RuntimeKind::ClaudeCode;
    harness.runtime_binding = HarnessRuntimeBinding::Bound {
        runtime_id: "guest".into(),
        home: HarnessHomePolicy::Inherit,
    };
    let runtimes = vec![AgentRuntime {
        enabled: true,
        id: "guest".into(),
        name: "Guest".into(),
        environment_settings: Default::default(),
        built_in: false,
        spec: RuntimeEnvironmentSpec::ClaudeCage {
            binary: ssh_binary().into(),
            destination: "guest".into(),
            port: None,
            managed_home_root: None,
            remote_resources_directory: None,
            cage_binary: None,
            profile_or_instance: None,
            allow_host_loopback_tunnel: false,
        },
    }];
    validate_runtime_catalog(&runtimes, &harnesses).unwrap();
    let harness = &harnesses[0];
    let legacy = project_instance(&runtimes, harness).unwrap();
    assert_eq!(legacy.id, "cage-harness");
    assert!(!harness.settings.contains_key(EXECUTION_SETTING));
    assert!(legacy.execution_settings().is_err());
    assert_eq!(
        legacy_execution(&runtimes, harness).unwrap_err().class(),
        FailureClass::Unsupported,
    );
}
