use super::*;

#[cfg(unix)]
#[test]
fn legacy_ssh_edit_rebinds_only_its_harness_and_preserves_native_identity_after_reopen() {
    let root = TempRoot::new("environment-legacy-rebind");
    mock_ssh(&root);
    let mut environment = ssh_environment(&root, "shared-legacy");
    let RuntimeEnvironmentSpec::Ssh {
        managed_home_root,
        remote_resources_directory,
        ..
    } = &mut environment.spec
    else {
        unreachable!();
    };
    *managed_home_root = Some(
        root.path()
            .join("guest-homes")
            .to_string_lossy()
            .into_owned(),
    );
    *remote_resources_directory = Some(
        root.path()
            .join("guest-resources")
            .to_string_lossy()
            .into_owned(),
    );

    let mut app = open(&root);
    let core = &mut app.runtime;
    core.upsert_agent_runtime(environment.clone()).unwrap();
    for id in ["first", "second"] {
        core.upsert_agent_harness(harness(
            id,
            &environment.id,
            HarnessHomePolicy::Managed,
            "/guest/bin/claude".into(),
        ))
        .unwrap();
    }
    let first = core
        .resolve_runtime_address("first")
        .configured_instance()
        .unwrap()
        .clone();
    let second = core
        .resolve_runtime_address("second")
        .configured_instance()
        .unwrap()
        .clone();
    let old_first = core.execution_context(&first).unwrap();
    let old_second = core.execution_context(&second).unwrap();
    let second_source = core.runtime_source_key(&second).unwrap();
    let session_id = seed_claude_history(&old_first.agent_dir, root.path());
    let id = format!("first:{session_id}");
    let before = core.read_history("first", &id).unwrap().snapshot;
    let pending = core.prepare_history_read("first", &id).unwrap();

    let mut updated = first.execution().unwrap();
    let crate::RuntimeTransport::Ssh { destination, .. } = &mut updated.transport else {
        panic!("SSH was not projected for the old form");
    };
    *destination = "new.example.invalid".into();
    core.upsert_runtime_with_execution(first, updated).unwrap();
    let completed_on_old_source = pending.load_with_context(&id, None).unwrap();
    assert!(core.finish_history_read(completed_on_old_source).is_err());
    assert!(second_source.is_current(core));
    assert_eq!(
        core.read_agent_runtime(&environment.id).unwrap(),
        environment
    );
    assert_eq!(
        core.execution_context(
            core.resolve_runtime_address("second")
                .configured_instance()
                .unwrap()
        )
        .unwrap()
        .target,
        old_second.target
    );
    drop(app);

    let app = open(&root);
    let core = &app.runtime;
    let first = core
        .execution_context(
            core.resolve_runtime_address("first")
                .configured_instance()
                .unwrap(),
        )
        .unwrap();
    let second = core
        .execution_context(
            core.resolve_runtime_address("second")
                .configured_instance()
                .unwrap(),
        )
        .unwrap();
    assert_ne!(first.target, old_first.target);
    assert_eq!(second.target, old_second.target);
    assert_eq!(first.os_home, old_first.os_home);
    assert_eq!(first.projection, old_first.projection);
    let after = core.read_history("first", &id).unwrap().snapshot;
    assert_eq!(after.conversation.id, id);
    assert_eq!(after.conversation.runtime_id, "first");
    assert_eq!(after.conversation.cwd, before.conversation.cwd);
    assert_eq!(after.messages, before.messages);
}

#[cfg(unix)]
#[test]
fn cage_harness_lists_and_reads_its_guest_history_after_reopen_and_blocks_legacy_execution_edits() {
    use crate::{ClientViewId, Command, FailureClass, Response};

    let root = TempRoot::new("environment-cage-history");
    let guest_calls = root.path().join("guest-calls");
    let mut environment = ssh_environment(&root, "cage");
    environment.spec = RuntimeEnvironmentSpec::ClaudeCage {
        binary: mock_program(
            &root,
            "ssh",
            r#"for arg do
    [ "$arg" = synthetic-cage ] && touch "${0%/*}/guest-calls"
    remote=$arg
done
exec /bin/sh -c "$remote""#,
        ),
        destination: "synthetic-cage".into(),
        port: None,
        managed_home_root: Some(
            root.path()
                .join("guest-homes")
                .to_string_lossy()
                .into_owned(),
        ),
        remote_resources_directory: Some(
            root.path()
                .join("guest-resources")
                .to_string_lossy()
                .into_owned(),
        ),
        cage_binary: None,
        profile_or_instance: Some("synthetic-instance".into()),
        allow_host_loopback_tunnel: false,
    };
    let saved = harness(
        "guest",
        &environment.id,
        HarnessHomePolicy::Managed,
        root.path()
            .join("guest-bin/claude")
            .to_string_lossy()
            .into_owned(),
    );
    let mut app = open(&root);
    let core = &mut app.runtime;
    core.upsert_agent_runtime(environment.clone()).unwrap();
    core.upsert_agent_harness(saved.clone()).unwrap();
    let context = core
        .execution_context(
            core.resolve_runtime_address(&saved.id)
                .configured_instance()
                .unwrap(),
        )
        .unwrap();
    assert!(matches!(context.target, ExecutionTarget::ClaudeCage(_)));
    let native_id = seed_claude_history(&context.agent_dir, root.path());
    let id = format!("{}:{native_id}", saved.id);
    drop(app);

    let mut app = open(&root);
    assert_eq!(app.runtime.list_agent_harnesses(), vec![saved.clone()]);
    assert_eq!(
        app.runtime.read_agent_runtime(&environment.id).unwrap(),
        environment
    );
    let before = config_bytes(&app.runtime);
    let view = ClientViewId("cage-history".into());
    let Response::ReadConfiguration(list) = app
        .execute_command(Command::ReadConfiguration, false, &view)
        .unwrap()
    else {
        panic!("configuration response expected");
    };
    assert!(list.history_failures.is_empty());
    assert!(
        list.conversations
            .iter()
            .any(|item| item.conversation.id == id && item.native_id == native_id)
    );

    let Response::ReadConversation(history) = app
        .execute_command(
            Command::ReadConversation {
                runtime_id: saved.id.clone(),
                conversation_id: id.clone(),
            },
            false,
            &view,
        )
        .unwrap()
    else {
        panic!("history response expected");
    };
    let snapshot = history.snapshot.unwrap();
    assert_eq!(snapshot.conversation.id, id);
    assert_eq!(snapshot.conversation.cwd.as_deref(), root.path().to_str());
    assert_eq!(snapshot.message_ids.len(), 2);
    assert!(guest_calls.is_file());

    let mut old_form = list
        .runtime_instances
        .into_iter()
        .find(|runtime| runtime.id == saved.id)
        .unwrap();
    old_form.settings.remove("execution");
    old_form.name = "Stale legacy editor".into();
    let mut legacy_acp = old_form.clone();
    legacy_acp.type_id = RuntimeKind::Acp;
    for command in [
        Command::ReadRuntimeExecution {
            runtime_id: saved.id.clone(),
        },
        Command::UpsertRuntime {
            runtime: old_form.clone(),
        },
        Command::UpsertRuntimeWithExecution {
            runtime: old_form,
            execution: Default::default(),
        },
        Command::UpsertAcpRuntime {
            runtime: legacy_acp,
            execution: Default::default(),
            launch: Default::default(),
        },
    ] {
        let result = app.execute_command(command, false, &view);
        assert_eq!(
            result
                .err()
                .expect("legacy execution command was accepted")
                .class(),
            FailureClass::Unsupported
        );
        assert_eq!(config_bytes(&app.runtime), before);
    }
    assert_eq!(app.runtime.list_agent_harnesses(), vec![saved.clone()]);
    assert_eq!(config_bytes(&app.runtime), before);

    let core = &mut app.runtime;
    let model_selection::RuntimeCatalog::Load(pending) = core
        .prepare_runtime_catalog(&saved.id, None, None, None)
        .unwrap()
    else {
        panic!("Cage models must be read from the guest");
    };
    let legacy = core
        .resolve_runtime_address(&saved.id)
        .configured_instance()
        .unwrap()
        .clone();
    let mut updated = environment;
    let RuntimeEnvironmentSpec::ClaudeCage { destination, .. } = &mut updated.spec else {
        unreachable!();
    };
    *destination = "synthetic-cage-replaced".into();
    core.upsert_agent_runtime(updated).unwrap();
    assert_eq!(
        core.resolve_runtime_address(&saved.id)
            .configured_instance()
            .unwrap(),
        &legacy
    );

    let result = core.finish_runtime_catalog(pending.load());
    assert_eq!(
        crate::Failure::from(result.expect_err("stale catalog was accepted")).class(),
        FailureClass::Stale
    );
}

#[test]
fn migrated_unresolved_execution_can_be_repaired_by_saving_the_harness_binding() {
    let root = TempRoot::new("environment-binding-repair");
    let home = root.path().join("app");
    fs::create_dir(&home).unwrap();
    let raw_execution = "{malformed legacy execution";
    let mut fixture = harness(
        "repair",
        LOCAL_RUNTIME_ID,
        HarnessHomePolicy::Managed,
        root.path().join("claude").to_string_lossy().into_owned(),
    )
    .legacy_settings_view();
    fixture
        .settings
        .insert("execution".into(), raw_execution.into());
    fs::write(
        home.join("generic-config.json"),
        serde_json::to_vec(&json!({
            "schemaVersion": 11,
            "gateways": [{"id":"default","name":"Default","providers":[]}],
            "modelTemplates": [],
            "runtimeInstances": [fixture],
        }))
        .unwrap(),
    )
    .unwrap();

    let mut app = open(&root);
    let core = &mut app.runtime;
    let mut harness = core.list_agent_harnesses().pop().unwrap();
    assert_eq!(
        harness.runtime_binding,
        HarnessRuntimeBinding::LegacyUnresolved {
            raw_execution: raw_execution.into()
        }
    );
    assert!(core.runtime_home_directory(harness.id.clone()).is_err());
    let read_error = core.runtime_execution(harness.id.clone()).unwrap_err();
    assert_eq!(
        crate::Failure::from(read_error).class(),
        crate::FailureClass::Unsupported
    );
    let before = config_bytes(core);
    let legacy = harness.legacy_settings_view();
    let edit_error = core.upsert_runtime(legacy).unwrap_err();
    assert_eq!(
        crate::Failure::from(edit_error).class(),
        crate::FailureClass::Unsupported
    );
    assert_eq!(config_bytes(core), before);
    harness.runtime_binding = HarnessRuntimeBinding::Bound {
        runtime_id: LOCAL_RUNTIME_ID.into(),
        home: HarnessHomePolicy::Managed,
    };
    core.upsert_agent_harness(harness.clone()).unwrap();
    drop(app);

    let app = open(&root);
    assert_eq!(app.runtime.list_agent_harnesses(), vec![harness.clone()]);
    let managed_home = app
        .runtime
        .runtime_home_directory(harness.id)
        .unwrap()
        .unwrap();
    assert!(Path::new(&managed_home).starts_with(home.join("runtime-homes")));
}

#[test]
fn cloudflare_harness_remains_listed_and_legacy_execution_edits_write_nothing() {
    let root = TempRoot::new("environment-cloudflare-legacy");
    let mut environment = ssh_environment(&root, "sandbox");
    environment.spec = RuntimeEnvironmentSpec::CloudflareSandbox {
        endpoint_url: "https://worker.example.invalid".into(),
        sandbox_id: "box".into(),
        remote_resources_directory: Some("/helpers".into()),
        managed_home_root: Some("/homes".into()),
    };
    let mut app = open(&root);
    app.upsert_agent_runtime(environment.clone()).unwrap();
    let mut saved = harness(
        "bound",
        &environment.id,
        HarnessHomePolicy::Managed,
        "/bin/claude".into(),
    );
    saved.enabled = false;
    app.upsert_agent_harness(saved.clone()).unwrap();
    let before = config_bytes(&app.runtime);
    let mut legacy = app
        .runtime
        .resolve_runtime_address("bound")
        .configured_instance()
        .unwrap()
        .clone();
    assert_eq!(legacy.name, saved.name);
    assert!(legacy.execution_settings().is_err());
    legacy.settings.remove("execution");
    let mut legacy_acp = legacy.clone();
    legacy_acp.type_id = RuntimeKind::Acp;
    for command in [
        crate::Command::ReadRuntimeExecution {
            runtime_id: saved.id.clone(),
        },
        crate::Command::UpsertRuntime {
            runtime: legacy.clone(),
        },
        crate::Command::UpsertRuntimeWithExecution {
            runtime: legacy,
            execution: Default::default(),
        },
        crate::Command::UpsertAcpRuntime {
            runtime: legacy_acp,
            execution: Default::default(),
            launch: Default::default(),
        },
    ] {
        let error = app
            .execute_command(command, false, &crate::ClientViewId("legacy".into()))
            .err()
            .expect("legacy operation must fail");
        assert_eq!(error.class(), crate::FailureClass::Unsupported);
        assert_eq!(config_bytes(&app.runtime), before);
    }
    assert_eq!(config_bytes(&app.runtime), before);
    assert_eq!(app.list_agent_harnesses(), vec![saved]);
}
