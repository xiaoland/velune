use super::*;
use crate::config::{NewConversationChoice, RuntimeComposerChoices, TurnChoice};

#[test]
fn runtime_policy_is_one_configuration_commit_and_keeps_old_type_choices() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-runtime-policy-{:x}",
        u64::from_le_bytes(nonce)
    ));
    fs::create_dir(&root).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut application.runtime;
    let mut runtime = RuntimeInstance {
        enabled: false,
        id: "synthetic".into(),
        name: "Synthetic".into(),
        type_id: RuntimeKind::Acp,
        gateway_id: "default".into(),
        settings: BTreeMap::new(),
    };
    core.upsert_acp_runtime(
        runtime.clone(),
        RuntimeExecution::default(),
        crate::AcpLaunch::default(),
    )
    .unwrap();
    core.set_runtime_composer_choices(RuntimeComposerChoices {
        runtime_id: runtime.id.clone(),
        runtime_type: RuntimeKind::Acp,
        last_chosen: TurnChoice {
            model: Some(crate::ModelSelection::Native {
                provider_id: None,
                model_id: "synthetic-model".into(),
            }),
            ..TurnChoice::default()
        },
    })
    .unwrap();
    let composer = fs::read(root.join("composer-choices.json")).unwrap();
    fs::create_dir(crate::repository::commit_failure_path(
        &root.join("composer-choices.json"),
    ))
    .unwrap();
    runtime.type_id = RuntimeKind::ClaudeCode;
    let policy = NewConversationChoice::LastChosen;
    let permission = velune_application_api::AgentPermissionDefault::Fixed {
        mode: "manual".into(),
    };
    runtime.set_default_permission(permission.clone()).unwrap();
    runtime.set_new_conversation_choice(policy.clone()).unwrap();
    core.upsert_runtime_with_execution(runtime.clone(), RuntimeExecution::default())
        .unwrap();
    assert_eq!(
        fs::read(root.join("composer-choices.json")).unwrap(),
        composer
    );
    let stored_runtime = core
        .resolve_runtime_address(&runtime.id)
        .configured_instance()
        .unwrap();
    assert_eq!(stored_runtime.new_conversation_choice().unwrap(), policy);
    let committed = fs::read(root.join("generic-config.json")).unwrap();
    fs::create_dir(crate::repository::commit_failure_path(
        &root.join("generic-config.json"),
    ))
    .unwrap();
    runtime.type_id = RuntimeKind::Codex166;
    runtime
        .set_default_permission(velune_application_api::AgentPermissionDefault::AgentDefault)
        .unwrap();
    runtime
        .set_new_conversation_choice(NewConversationChoice::LastChosen)
        .unwrap();
    assert!(
        core.upsert_runtime_with_execution(runtime.clone(), RuntimeExecution::default())
            .is_err()
    );
    assert_eq!(
        core.resolve_runtime_address(&runtime.id)
            .configured_instance()
            .unwrap()
            .type_id,
        RuntimeKind::ClaudeCode
    );
    assert_eq!(
        core.resolve_runtime_address(&runtime.id)
            .configured_instance()
            .unwrap()
            .new_conversation_choice()
            .unwrap(),
        policy
    );
    assert_eq!(
        fs::read(root.join("generic-config.json")).unwrap(),
        committed
    );
    fs::remove_dir(crate::repository::commit_failure_path(
        &root.join("generic-config.json"),
    ))
    .unwrap();
    let mut invalid = core
        .resolve_runtime_address(&runtime.id)
        .configured_instance()
        .unwrap()
        .clone();
    invalid
        .set_default_permission(velune_application_api::AgentPermissionDefault::Fixed {
            mode: "wrong-type".into(),
        })
        .unwrap();
    assert!(core.upsert_runtime(invalid).is_err());
    assert_eq!(
        fs::read(root.join("generic-config.json")).unwrap(),
        committed
    );
    drop(application);
    let reopened = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let saved = reopened
        .runtime
        .resolve_runtime_address(&runtime.id)
        .configured_instance()
        .unwrap();
    assert_eq!(saved.type_id, RuntimeKind::ClaudeCode);
    assert_eq!(saved.new_conversation_choice().unwrap(), policy);
    assert_eq!(saved.default_permission().unwrap(), permission);
    assert_eq!(
        reopened.runtime.composer_choices.runtimes[0].runtime_type,
        RuntimeKind::Acp
    );
    drop(reopened);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn model_auto_compaction_saves_survive_parallel_model_edits_and_stale_runtime_forms() {
    use velune_application_api::{ClientViewId, Command, Response};
    use velune_conversation::{AutoCompactionSetting, ModelSelection, acp_config::AcpConfigValue};

    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let home = std::env::temp_dir().join(format!(
        "velune-model-auto-compaction-{:x}",
        u64::from_le_bytes(nonce)
    ));
    fs::create_dir(&home).unwrap();
    let app = crate::ApplicationService::open(crate::Options {
        home_directory: home.clone(),
        resources_directory: home.clone(),
    })
    .unwrap();
    let runtime = RuntimeInstance {
        enabled: false,
        id: "synthetic-acp".into(),
        name: "Synthetic ACP".into(),
        type_id: RuntimeKind::Acp,
        gateway_id: "default".into(),
        settings: BTreeMap::new(),
    };
    let launch = crate::AcpLaunch {
        args: vec!["synthetic-private-launch-argument".into()],
        environment: BTreeMap::new(),
    };
    let execute = |view: &str, command| app.execute(ClientViewId(view.into()), command).unwrap();
    execute(
        "setup",
        Command::UpsertAcpRuntime {
            runtime: runtime.clone(),
            execution: RuntimeExecution::default(),
            launch: launch.clone(),
        },
    );
    let model = |id: &str| ModelSelection::Native {
        provider_id: None,
        model_id: id.into(),
    };
    let command = |id, setting| Command::SetRuntimeModelAutoCompaction {
        runtime_id: runtime.id.clone(),
        model: model(id),
        setting,
    };
    let custom = |value| AutoCompactionSetting::Acp {
        option_id: "vendor.retention".into(),
        value: AcpConfigValue::Boolean(value),
    };
    let simultaneous = std::sync::Barrier::new(2);
    std::thread::scope(|threads| {
        for (name, value) in [("model-a", true), ("model-b", false)] {
            let pending = command(name, Some(custom(value)));
            let execute = &execute;
            let simultaneous = &simultaneous;
            threads.spawn(move || {
                simultaneous.wait();
                assert!(matches!(
                    execute(name, pending),
                    Response::SetRuntimeModelAutoCompaction(_)
                ));
            });
        }
    });
    let mut stale = runtime.clone();
    stale.name = "Renamed runtime".into();
    stale.set_model_auto_compactions(vec![]).unwrap();
    execute("runtime-editor", Command::UpsertRuntime { runtime: stale });
    let temporary_target =
        crate::repository::commit_failure_path(&home.join("generic-config.json"));
    fs::create_dir(&temporary_target).unwrap();
    let Response::SetRuntimeModelAutoCompaction(no_op) = execute("setup", command("absent", None))
    else {
        panic!("missing configuration response");
    };
    fs::remove_dir(&temporary_target).unwrap();
    let saved = no_op
        .runtime_instances
        .iter()
        .find(|saved| saved.id == runtime.id)
        .unwrap();
    assert!(!no_op.execution_invalidated);
    assert_eq!(saved.name, "Renamed runtime");
    assert_eq!(
        saved.model_auto_compaction(&model("model-a")).unwrap(),
        Some(custom(true))
    );
    assert_eq!(
        saved.model_auto_compaction(&model("model-b")).unwrap(),
        Some(custom(false))
    );
    assert!(
        !saved
            .settings
            .contains_key(super::super::ACP_LAUNCH_SETTING)
    );
    let Response::ReadAcpLaunch(saved_launch) = execute(
        "setup",
        Command::ReadAcpLaunch {
            runtime_id: runtime.id,
        },
    ) else {
        panic!("missing ACP launch response");
    };
    assert_eq!(saved_launch, launch);
    app.close(false).unwrap();
    fs::remove_dir_all(home).unwrap();
}
