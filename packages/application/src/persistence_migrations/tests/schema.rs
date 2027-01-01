use super::*;

#[test]
fn migrates_schema_ten_with_private_exact_backup() {
    let home = home();
    let source = serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion": 10,
        "gateways": [{"id": "default", "name": "Default", "providers": [{
            "id": "synthetic", "name": "Synthetic",
            "protocol": "chatCompletionsV1", "endpoint": "https://example.invalid/",
            "executionBackend": "http", "requestProfile": "native", "quotaSource": "none",
            "authentication": {"material": {"kind": "none"}, "generation": 3},
            "quotaAuthentication": {
                "accessKey": {"id": "test-id", "secret": "test-secret"},
                "generation": 7, "confirmedModelGeneration": 3
            },
            "models": [], "quotaLimits": []
        }]}],
        "runtimeInstances": [],
        "modelTemplates": [],
    }))
    .unwrap();
    fs::write(home.join("generic-config.json"), &source).unwrap();
    prepare(&home).unwrap();
    let migrated: Value =
        serde_json::from_slice(&fs::read(home.join("generic-config.json")).unwrap()).unwrap();
    assert_eq!(
        migrated["schemaVersion"],
        crate::repository::CURRENT_SCHEMA_VERSION
    );
    assert_eq!(
        migrated
            .pointer("/gateways/0/providers/0/quotaAuthentication")
            .unwrap(),
        &serde_json::json!({
            "credential": {"kind": "accessKeyPair", "key": {"id": "test-id", "secret": "test-secret"}},
            "generation": 7, "confirmedModelGeneration": 3
        })
    );
    let backups = migration_backups(&home);
    assert_eq!(backups.len(), 1);
    let backup_dir = &backups[0];
    assert_eq!(
        fs::read(backup_dir.join("generic-config.json")).unwrap(),
        source
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(backup_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let metadata = fs::metadata(backup_dir.join("generic-config.json")).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn migrates_schema_eleven_and_reopens_with_same_harnesses_and_associations() {
    use sha2::{Digest, Sha256};
    use velune_application_api::{
        AcpConfigValue, AutoCompactionSetting, ModelAutoCompaction, ModelSelection, NextTurnIntent,
    };

    let home = home();
    let path = home.join("generic-config.json");
    let ssh_binary = if cfg!(windows) {
        r"C:\Windows\System32\OpenSSH\ssh.exe"
    } else {
        "/usr/bin/ssh"
    };
    let ssh = |port: Option<u16>| {
        serde_json::json!({
            "transport": {"ssh": {"binary": ssh_binary, "destination": "dev@build", "port": port}},
            "home": {"managed": {"remote_root": "/srv/home"}},
            "remoteResourcesDirectory": "/srv/resources"
        })
    };
    let mut ignored_fields = ssh(None);
    ignored_fields["transport"]["ssh"]["future"] = "keep".into();
    let ignored_fields = serde_json::to_string(&ignored_fields).unwrap();
    let compactions = vec![ModelAutoCompaction {
        model: ModelSelection::Native {
            provider_id: None,
            model_id: "synthetic-model".into(),
        },
        setting: AutoCompactionSetting::Acp {
            option_id: "auto_compaction".into(),
            value: AcpConfigValue::Boolean(true),
        },
    }];
    let mut settings = serde_json::json!({
        "binary": "/absolute/agent",
        "acpLaunch": "{\"args\":[\"example\"],\"environment\":{}}",
        "newConversation": "{\"kind\":\"lastChosen\"}",
    });
    settings[velune_application_api::MODEL_AUTO_COMPACTION_SETTING] =
        serde_json::to_string(&compactions).unwrap().into();
    let local_managed = serde_json::json!({
        "transport": "local", "home": {"managed":{"remote_root":null}},
        "remoteResourcesDirectory": null,
    });
    let instance = |id: &str, execution: Option<String>| {
        let mut instance = serde_json::json!({
            "id": id, "name": id, "enabled": false, "typeId": "acp-v1", "gatewayId": "default",
            "settings": settings.clone()
        });
        if let Some(execution) = execution {
            instance["settings"]["execution"] = execution.into();
        }
        instance
    };
    let source = serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion": 11, "gateways": [{"id":"default","name":"Default","providers":[]}],
        "runtimeInstances": [
            instance("native", None),
            instance("managed", Some(ssh(None).to_string())),
            instance("same-environment", Some(ignored_fields.clone())),
            instance("explicit-port", Some(ssh(Some(22)).to_string())),
            instance("repair-me", Some("malformed execution raw".to_string())),
            instance("local-managed", Some(local_managed.to_string())),
        ],
        "modelTemplates": [],
    }))
    .unwrap();
    let choices = br#"{"schemaVersion":2,"choices":{"conversations":[],"runtimes":[{"runtimeID":"same-environment","runtimeType":"acp-v1","lastChosen":{"model":null,"effort":"high","permissionMode":null}}]}}"#;
    fs::write(&path, &source).unwrap();
    fs::write(home.join("composer-choices.json"), choices).unwrap();

    let links_path = home.join("conversation-links.json");
    let conversation_id = "synthetic-link-alias";
    let native_id = "same-environment:synthetic-native-session";
    let links = serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion":3, "links":[{
            "id":conversation_id, "segments":[{
                "runtimeInstanceId":"same-environment", "runtimeTypeId":"acp-v1",
                "nativeConversationId":native_id, "cwd":"/srv/work",
                "cutoff":null, "handoff":null, "deleted":false
            }]
        }]
    }))
    .unwrap();
    fs::write(&links_path, &links).unwrap();

    let mut composer = crate::composer::ComposerInputs::open(&home).unwrap();
    composer
        .legacy_edit(
            conversation_id.into(),
            Some("未发送的迁移草稿".into()),
            Some(NextTurnIntent {
                conversation_id: conversation_id.into(),
                runtime_id: Some("same-environment".into()),
                choices: Vec::new(),
            }),
        )
        .unwrap();
    drop(composer);
    let composer_path = home.join("composer-inputs.json");
    let draft_catalog = fs::read(&composer_path).unwrap();

    let task: crate::ScheduledTask = serde_json::from_value(serde_json::json!({
            "id":"synthetic-task", "revision":3, "name":"Synthetic", "prompt":"Preserve",
            "rrule":"FREQ=DAILY", "timeZone":"UTC", "status":"paused",
            "target":{"kind":"existingConversation","runtimeId":"same-environment","conversationId":conversation_id}
        })).unwrap();
    crate::scheduled_tasks::Store::open(&home)
        .unwrap()
        .put_task(&task)
        .unwrap();

    let application = || {
        crate::Application::open(crate::Options {
            home_directory: home.clone(),
            resources_directory: home.clone(),
        })
        .unwrap()
    };
    let mut migrated_app = application();
    let draft = migrated_app
        .composer
        .legacy_drafts()
        .into_iter()
        .find(|draft| draft.conversation_id == conversation_id)
        .unwrap();
    assert_eq!(draft.text, "未发送的迁移草稿");
    let intent = migrated_app
        .composer
        .legacy_intents()
        .into_iter()
        .find(|intent| intent.conversation_id == conversation_id)
        .unwrap();
    assert_eq!(intent.runtime_id.as_deref(), Some("same-environment"));
    assert_eq!(
        migrated_app
            .runtime
            .scheduled_tasks(crate::ScheduledTasksOperation::List)
            .unwrap()
            .tasks,
        [task]
    );
    let digest = |id: &str| format!("{:x}", Sha256::digest(id.as_bytes()));
    assert_eq!(
        migrated_app
            .runtime
            .runtime_home_directory("same-environment".into())
            .unwrap(),
        Some(format!("/srv/home/{}", digest("same-environment")))
    );
    assert_eq!(
        migrated_app
            .runtime
            .runtime_home_directory("local-managed".into())
            .unwrap(),
        Some(
            home.join("runtime-homes")
                .join(digest("local-managed"))
                .to_string_lossy()
                .into_owned()
        )
    );
    drop(migrated_app);

    let (repository, persisted) = crate::repository::Repository::open(&home).unwrap();
    assert_eq!(
        persisted.schema_version,
        crate::repository::CURRENT_SCHEMA_VERSION
    );
    assert_eq!(persisted.agent_runtimes.len(), 2);
    let managed = &persisted.agent_runtimes[0];
    #[cfg(not(windows))]
    assert_eq!(
        managed.id,
        "ssh-ebfcf33e225a72260f49d25695ee32c65ff7a95595895bf22d9427380711ea0b"
    );
    let migrated: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let harnesses = migrated["agentHarnesses"].as_array().unwrap();
    for (harness, id) in harnesses.iter().zip([
        "native",
        "managed",
        "same-environment",
        "explicit-port",
        "repair-me",
        "local-managed",
    ]) {
        assert_eq!(harness["id"], id);
        assert_eq!(harness["typeId"], "acp-v1");
        assert_eq!(harness["enabled"], false);
        assert_eq!(harness["settings"], settings);
    }
    assert_eq!(harnesses[0]["runtimeBinding"]["runtimeId"], "local");
    assert_eq!(harnesses[0]["runtimeBinding"]["home"]["kind"], "inherit");
    assert_eq!(
        harnesses[1]["runtimeBinding"]["runtimeId"],
        managed.id.as_str()
    );
    assert_eq!(harnesses[1]["runtimeBinding"]["home"]["kind"], "managed");
    assert_eq!(
        harnesses[2]["runtimeBinding"],
        harnesses[1]["runtimeBinding"]
    );
    assert_eq!(harnesses[2]["legacyExecutionRaw"], ignored_fields);
    assert_ne!(
        harnesses[3]["runtimeBinding"],
        harnesses[1]["runtimeBinding"]
    );
    assert_eq!(
        harnesses[4]["runtimeBinding"],
        serde_json::json!({"kind":"legacyUnresolved", "rawExecution":"malformed execution raw"})
    );
    assert_eq!(
        repository.load_composer_choices().unwrap().runtimes[0].runtime_id,
        "same-environment"
    );
    assert_eq!(
        fs::read(home.join("composer-choices.json")).unwrap(),
        choices
    );
    let saved_links = repository.load_conversation_links().unwrap();
    assert_eq!(saved_links[0].segments[0].native_conversation_id, native_id);
    assert_eq!(
        saved_links[0].segments[0].runtime_instance_id,
        "same-environment"
    );
    assert_eq!(fs::read(&links_path).unwrap(), links);
    assert_eq!(fs::read(&composer_path).unwrap(), draft_catalog);
    assert_eq!(
        persisted.agent_harnesses[2]
            .legacy_settings_view()
            .model_auto_compactions()
            .unwrap(),
        compactions
    );
    drop(repository);

    let migrated_bytes = fs::read(&path).unwrap();
    let backups = || {
        fs::read_dir(&home)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("before-beta-migration-")
            })
            .collect::<Vec<_>>()
    };
    let original_backups = backups();
    assert_eq!(original_backups.len(), 1);
    assert_eq!(
        fs::read(original_backups[0].join("generic-config.json")).unwrap(),
        source
    );
    drop(application());
    assert_eq!(backups(), original_backups);
    assert_eq!(fs::read(path).unwrap(), migrated_bytes);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn future_config_is_rejected_without_writes_or_backup() {
    let home = home();
    let source = br#"{"schemaVersion":99,"synthetic":"retain"}"#;
    fs::write(home.join("generic-config.json"), source).unwrap();
    assert!(prepare(&home).is_err());
    assert_eq!(fs::read(home.join("generic-config.json")).unwrap(), source);
    assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn rejects_ambiguous_or_unknown_config_without_writes_or_backup() {
    let instance = serde_json::json!({
        "id": "duplicate", "name": "Synthetic", "typeId": "acp-v1", "gatewayId": "default",
        "settings": {}
    });
    let legacy = serde_json::json!({
        "schemaVersion": 11, "gateways": [{"id":"default","name":"Default","providers":[]}],
        "modelTemplates": [], "runtimeInstances": [instance]
    });
    let mut duplicate_ids = legacy.clone();
    duplicate_ids["runtimeInstances"] = serde_json::json!([instance, instance]);
    let mut unknown_field = legacy.clone();
    unknown_field["agentRuntimes"] = serde_json::json!([]);
    let mut invalid_settings = legacy.clone();
    invalid_settings["runtimeInstances"][0]["settings"]["execution"] = serde_json::json!({});
    let mut reserved_local =
        serde_json::to_value(crate::repository::PersistedConfig::default()).unwrap();
    reserved_local["agentRuntimes"] = serde_json::json!([{
        "id":"local", "name":"unexpected", "spec":{"kind":"local"}
    }]);
    let mut orphaned_binding =
        serde_json::to_value(crate::repository::PersistedConfig::default()).unwrap();
    orphaned_binding["gateways"] = legacy["gateways"].clone();
    orphaned_binding["agentHarnesses"] = serde_json::json!([{
        "id":"synthetic", "name":"Synthetic", "enabled":false, "typeId":"acp-v1",
        "gatewayId":"default", "settings":{}, "runtimeBinding":{
            "kind":"bound", "runtimeId":"nonexistent", "home":{"kind":"inherit"}
        }
    }]);
    for original in [
        duplicate_ids.to_string(),
        unknown_field.to_string(),
        invalid_settings.to_string(),
        reserved_local.to_string(),
        orphaned_binding.to_string(),
        legacy.to_string().replace(
            "\"schemaVersion\":11",
            "\"schemaVersion\":12,\"schemaVersion\":11",
        ),
    ] {
        let home = home();
        let path = home.join("generic-config.json");
        fs::write(&path, &original).unwrap();
        assert!(prepare(&home).is_err(), "accepted {original}");
        assert_eq!(fs::read_to_string(path).unwrap(), original);
        assert_eq!(fs::read_dir(&home).unwrap().count(), 1);
        fs::remove_dir_all(home).unwrap();
    }
}
