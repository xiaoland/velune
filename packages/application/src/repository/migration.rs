use super::{
    COMPOSER_CHOICES_SCHEMA, CURRENT_SCHEMA_VERSION, ORGANIZATION_SCHEMA_VERSION,
    RuntimeError as Error, decode_composer_choices, decode_config,
    decode_conversation_organization, reject_unknown_envelope_fields, retired_codex,
};
use crate::{
    config::{
        ComposerChoices, NewConversationChoice, NextTurnIntent, RuntimeComposerChoices, TurnChoice,
    },
    persistence_migrations::{Change, only_known_json_keys, read_optional},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, path::Path};
use velune_application_api::{NEW_CONVERSATION_SETTING, RuntimeInstance};

mod permission;

pub(crate) fn prepare_migrations(home: &Path, changes: &mut Vec<Change>) -> Result<(), Error> {
    migrate_config(home, changes)?;
    migrate_choices(home, changes)?;
    migrate_organization(home, changes)?;
    migrate_links(home, changes)?;
    super::turn_requests::prepare_migration(home, changes)
}

fn migrate_links(home: &Path, changes: &mut Vec<Change>) -> Result<(), Error> {
    let path = home.join("conversation-links.json");
    let Some(original) = read_optional(&path)? else {
        return Ok(());
    };
    let mut value: Value = serde_json::from_slice(&original)?;
    super::decode_conversation_links(value.clone())?;
    if value["schemaVersion"].as_u64() == Some(3) {
        return Ok(());
    }
    value["schemaVersion"] = 3.into();
    super::decode_conversation_links(value.clone())?;
    changes.push(Change {
        path,
        original,
        replacement: serde_json::to_vec_pretty(&value)?,
    });
    Ok(())
}

fn migrate_organization(home: &Path, changes: &mut Vec<Change>) -> Result<(), Error> {
    let path = home.join("conversation-organization.json");
    let Some(original) = read_optional(&path)? else {
        return Ok(());
    };
    let mut value: Value = serde_json::from_slice(&original)?;
    match value["schemaVersion"].as_u64() {
        Some(ORGANIZATION_SCHEMA_VERSION) => {
            decode_conversation_organization(value)?;
            return Ok(());
        }
        Some(2..=5) => {}
        _ => {
            return Err(Error::invalid(
                "conversation-organization.json schema 不受支持；原文件保留",
            ));
        }
    }
    if matches!(value["schemaVersion"].as_u64(), Some(2 | 3))
        && value["organization"].get("fileOrigins").is_some()
    {
        return Err(Error::invalid(
            "旧版会话组织含未知的文件位置字段；原文件保留",
        ));
    }
    if value["schemaVersion"].as_u64() == Some(2)
        && value["organization"]["conversations"]
            .as_array()
            .is_some_and(|marks| {
                marks.iter().any(|mark| {
                    mark.as_object().is_some_and(|fields| {
                        fields.keys().any(|key| {
                            ![
                                "conversationID",
                                "pinnedAtUnixMs",
                                "archivedAtUnixMs",
                                "seenActivityUnixMs",
                                "markedUnread",
                                "project",
                            ]
                            .contains(&key.as_str())
                        })
                    })
                })
            })
    {
        return Err(Error::invalid(
            "conversation-organization.json schema 2 会话标记含未知字段；原文件保留",
        ));
    }
    value["schemaVersion"] = Value::from(ORGANIZATION_SCHEMA_VERSION);
    if value["organization"]
        .get("attentionBaselineUnixMs")
        .is_none()
    {
        value["organization"]["attentionBaselineUnixMs"] = Value::from(crate::local::unix_ms_now());
    }
    decode_conversation_organization(value.clone())?;
    changes.push(Change {
        path,
        original,
        replacement: serde_json::to_vec_pretty(&value)?,
    });
    Ok(())
}

fn migrate_config(home: &Path, changes: &mut Vec<Change>) -> Result<(), Error> {
    let path = home.join("generic-config.json");
    let Some(original) = read_optional(&path)? else {
        return Ok(());
    };
    let mut value = super::strict_json::from_slice(&original)?;
    let version = value
        .get("schemaVersion")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error::invalid("generic-config.json 缺少有效 schemaVersion；原文件保留"))?;
    // These fields changed without a schema bump. Normalize only the exact
    // shapes emitted by previous releases, before the strict round-trip check.
    let mut changed = false;
    if let Some(prefs) = value
        .get_mut("conversationBrowserPreferences")
        .and_then(Value::as_object_mut)
        && matches!(
            prefs.get("sort").and_then(Value::as_str),
            Some("created" | "updated")
        )
        && prefs.get("oldestFirst").is_some_and(Value::is_boolean)
    {
        prefs.remove("sort");
        prefs.remove("oldestFirst");
        changed = true;
    }
    for limit in value
        .get_mut("gateways")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(|gateway| gateway.get_mut("providers")?.as_array_mut())
        .flatten()
        .filter_map(|provider| provider.get_mut("quotaLimits")?.as_array_mut())
        .flatten()
        .filter_map(Value::as_object_mut)
    {
        if limit.len() == 2
            && limit.contains_key("windowId")
            && limit.contains_key("maxUsedPercent")
        {
            limit.insert("keepPace".into(), Value::Bool(false));
            changed = true;
        }
    }
    let mut normalized = match version {
        10 => {
            migrate_config_v10(&mut value)?;
            migrate_config_v11(value)?
        }
        11 => migrate_config_v11(value)?,
        12..=13 => {
            value["schemaVersion"] = Value::from(CURRENT_SCHEMA_VERSION);
            decode_config(value.clone())?;
            value
        }
        _ => {
            return Err(Error::invalid_message(format!(
                "generic-config.json schema {version} 不受支持；原文件保留"
            )));
        }
    };
    changed |= permission::split_permissions(&mut normalized)?;
    if version == u64::from(CURRENT_SCHEMA_VERSION) && !changed {
        return Ok(());
    }
    changes.push(Change {
        path,
        original,
        replacement: serde_json::to_vec_pretty(&normalized)?,
    });
    Ok(())
}

fn migrate_config_v11(mut value: Value) -> Result<Value, Error> {
    if value["runtimeInstances"]
        .as_array()
        .is_some_and(|runtimes| {
            runtimes
                .iter()
                .any(|runtime| runtime["typeId"].as_str() == Some("codex-0.159"))
        })
    {
        return Err(retired_codex());
    }
    let root = value
        .as_object_mut()
        .ok_or_else(|| Error::invalid("schema 11 普通配置结构无效；原文件保留"))?;
    if root.contains_key("agentRuntimes") || root.contains_key("agentHarnesses") {
        return Err(Error::invalid("schema 11 普通配置含未知字段；原文件保留"));
    }
    let instances: Vec<RuntimeInstance> = serde_json::from_value(
        root.remove("runtimeInstances")
            .ok_or_else(|| Error::invalid("schema 11 缺少 runtimeInstances；原文件保留"))?,
    )?;
    let (runtimes, harnesses) = crate::runtime_catalog::migrate_runtime_instances(instances)?;
    root.insert("schemaVersion".into(), Value::from(CURRENT_SCHEMA_VERSION));
    root.insert("agentRuntimes".into(), serde_json::to_value(runtimes)?);
    root.insert("agentHarnesses".into(), serde_json::to_value(harnesses)?);

    let typed: super::PersistedConfig = serde_json::from_value(value.clone())
        .map_err(|e| Error::context("schema 11 普通配置无法安全转换；原文件保留", e))?;
    let normalized = serde_json::to_value(typed)?;
    if !only_known_json_keys(&value, &normalized) {
        return Err(Error::invalid("schema 11 普通配置含未知字段；原文件保留"));
    }
    decode_config(normalized.clone())?;
    Ok(normalized)
}

fn migrate_config_v10(value: &mut Value) -> Result<(), Error> {
    let root = value
        .as_object_mut()
        .ok_or_else(|| Error::invalid("schema 10 普通配置结构无效；原文件保留"))?;
    let gateways = root
        .get_mut("gateways")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| Error::invalid("schema 10 gateways 格式无效；原文件保留"))?;
    for gateway in gateways {
        let providers = gateway
            .get_mut("providers")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| Error::invalid("schema 10 providers 格式无效；原文件保留"))?;
        for provider in providers {
            let Some(query) = provider.get_mut("quotaAuthentication") else {
                continue;
            };
            let object = query.as_object_mut().ok_or_else(|| {
                Error::invalid("schema 10 quotaAuthentication 格式无效；原文件保留")
            })?;
            if object.keys().any(|k| {
                !["accessKey", "generation", "confirmedModelGeneration"].contains(&k.as_str())
            }) {
                return Err(Error::invalid(
                    "schema 10 quotaAuthentication 含未知字段；原文件保留",
                ));
            }
            let key = object.remove("accessKey").unwrap_or(Value::Null);
            let credential = if key.is_null() {
                Value::Null
            } else {
                let fields = key
                    .as_object()
                    .ok_or_else(|| Error::invalid("schema 10 accessKey 格式无效；原文件保留"))?;
                if fields.len() != 2 || !fields.contains_key("id") || !fields.contains_key("secret")
                {
                    return Err(Error::invalid("schema 10 accessKey 字段无效；原文件保留"));
                }
                serde_json::json!({"kind":"accessKeyPair", "key":key})
            };
            object.insert("credential".into(), credential);
        }
    }
    root.insert("schemaVersion".into(), Value::from(11));
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ChoicesV1 {
    conversations: Vec<NextTurnIntent>,
    runtimes: Vec<RuntimeChoiceV1>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeChoiceV1 {
    #[serde(rename = "runtimeID")]
    runtime_id: String,
    last_chosen: TurnChoice,
    new_conversation: Option<NewConversationChoice>,
}

fn migrate_choices(home: &Path, changes: &mut Vec<Change>) -> Result<(), Error> {
    let path = home.join("composer-choices.json");
    let Some(original) = read_optional(&path)? else {
        return Ok(());
    };
    let choices = super::strict_json::from_slice(&original)?;
    match choices["schemaVersion"].as_u64() {
        Some(COMPOSER_CHOICES_SCHEMA) => {
            decode_composer_choices(choices)?;
            return Ok(());
        }
        Some(1) => {}
        _ => {
            return Err(Error::invalid(
                "composer-choices.json schema 不受支持；原文件保留",
            ));
        }
    }
    reject_unknown_envelope_fields("composer-choices.json", &choices, &["choices"])?;
    let legacy: ChoicesV1 = serde_json::from_value(choices["choices"].clone()).map_err(|error| {
        Error::context(
            "旧选择无法安全转换；原文件保留。已知 pre-beta 格式可参照数据迁移说明运行 scripts/run-migrations.py",
            error,
        )
    })?;
    if !only_known_json_keys(&choices["choices"], &serde_json::to_value(&legacy)?) {
        return Err(Error::invalid("旧选择含无法保留的未知字段；原文件保留"));
    }
    let runtimes = migrate_runtime_choices(home, legacy.runtimes, changes)?;
    let choices = ComposerChoices {
        conversations: legacy.conversations,
        runtimes,
    };
    let candidate = serde_json::json!({
        "schemaVersion": COMPOSER_CHOICES_SCHEMA,
        "choices": choices,
    });
    decode_composer_choices(candidate.clone())?;
    changes.push(Change {
        path,
        original,
        replacement: serde_json::to_vec_pretty(&candidate)?,
    });
    Ok(())
}

fn migrate_runtime_choices(
    home: &Path,
    legacy: Vec<RuntimeChoiceV1>,
    changes: &mut Vec<Change>,
) -> Result<Vec<RuntimeComposerChoices>, Error> {
    if legacy.is_empty() {
        return Ok(Vec::new());
    }

    let config_path = home.join("generic-config.json");
    let config_change = changes.iter_mut().find(|change| change.path == config_path);
    let config_bytes = match config_change.as_ref() {
        Some(change) => change.replacement.clone(),
        None => read_optional(&config_path)?.ok_or_else(|| {
            Error::invalid("schema 1 composer choices 缺少关联普通配置；原文件保留")
        })?,
    };
    let mut config = decode_config(serde_json::from_slice(&config_bytes)?)?;
    let mut config_changed = false;
    let mut seen = BTreeSet::new();
    let mut runtimes = Vec::with_capacity(legacy.len());
    for choice in legacy {
        if !seen.insert(choice.runtime_id.clone()) {
            return Err(Error::invalid(
                "旧 composer runtime choices 含重复实例身份；原文件保留",
            ));
        }
        let runtime = config
            .agent_harnesses
            .iter_mut()
            .find(|instance| instance.id == choice.runtime_id)
            .ok_or_else(|| Error::invalid("旧 runtime choice 指向不存在的实例；原文件保留"))?;
        if let Some(policy) = choice.new_conversation {
            let mut imported = runtime.clone();
            imported.settings.insert(
                NEW_CONVERSATION_SETTING.into(),
                serde_json::to_string(&policy)?,
            );
            permission::split_permission(&mut imported)?;
            if runtime.settings.contains_key(NEW_CONVERSATION_SETTING) {
                if runtime.new_conversation_choice()? != imported.new_conversation_choice()?
                    || runtime.default_permission()? != imported.default_permission()?
                {
                    return Err(Error::invalid("旧新会话策略与实例设置冲突；原文件保留"));
                }
            } else {
                *runtime = imported;
                config_changed = true;
            }
        }
        runtimes.push(RuntimeComposerChoices {
            runtime_id: choice.runtime_id,
            runtime_type: runtime.type_id,
            last_chosen: choice.last_chosen,
        });
    }

    if config_changed {
        let candidate = serde_json::to_value(&config)?;
        decode_config(candidate.clone())?;
        let replacement = serde_json::to_vec_pretty(&candidate)?;
        if let Some(change) = config_change {
            change.replacement = replacement;
        } else {
            changes.push(Change {
                path: config_path,
                original: config_bytes,
                replacement,
            });
        }
    }
    Ok(runtimes)
}

#[cfg(test)]
struct MigrationHome {
    root: velune_test_support::TempRoot,
    source: std::path::PathBuf,
}

#[cfg(test)]
impl MigrationHome {
    fn new(file: &str) -> Self {
        let root = velune_test_support::TempRoot::new("repository-migration");
        let source = root.join(file);
        Self { root, source }
    }

    fn backups(&self) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(&self.root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("before-beta-migration-")
            })
            .collect()
    }
}

#[cfg(test)]
mod organization_tests {
    use super::*;
    use std::fs;

    fn legacy() -> Value {
        serde_json::json!({
            "schemaVersion": 2,
            "organization": {
                "generatedTitles": {"synthetic:conversation": "保留标题"},
                "readBaselineUnixMs": 123,
                "conversations": [{
                    "conversationID": "synthetic:conversation",
                    "pinnedAtUnixMs": 124, "archivedAtUnixMs": 125,
                    "seenActivityUnixMs": 126, "markedUnread": true,
                    "project": "/synthetic/project"
                }],
                "projects": [{"primaryFolder": "/synthetic/project", "name": "保留项目", "folders": ["/synthetic/extra"]}]
            }
        })
    }

    #[test]
    fn upgrade_keeps_schema_four_file_locations_and_retires_browser_sort() {
        let home = MigrationHome::new("conversation-organization.json");
        let mut org = legacy();
        org["schemaVersion"] = 4.into();
        let origins = serde_json::json!({"file": {"kind":"native","location":{
            "target":"local","home":null,"remoteResourcesDirectory":null
        }}});
        org["organization"]["fileOrigins"] = origins.clone();
        fs::write(&home.source, serde_json::to_vec(&org).unwrap()).unwrap();
        let config = home.root.join("generic-config.json");
        let mut config_data = super::super::PersistedConfig::default();
        config_data.gateways.push(
            serde_json::from_value(serde_json::json!({
                "id":"default","name":"Default","providers":[{
                    "id":"test","name":"Test","protocol":"chatCompletionsV1",
                    "endpoint":"https://example.invalid/","executionBackend":"http",
                    "requestProfile":"native","quotaSource":"none","models":[],
                    "authentication":{"material":{"kind":"none"},"generation":1},
                    "quotaLimits":[{"windowId":"weekly","maxUsedPercent":85}]
                }]
            }))
            .unwrap(),
        );
        let current = serde_json::to_value(config_data).unwrap();
        let mut old = current.clone();
        old["gateways"][0]["providers"][0]["quotaLimits"][0]
            .as_object_mut()
            .unwrap()
            .remove("keepPace");
        old["conversationBrowserPreferences"]["sort"] = "updated".into();
        old["conversationBrowserPreferences"]["oldestFirst"] = false.into();
        let original = serde_json::to_vec(&old).unwrap();
        fs::write(&config, &original).unwrap();
        for _ in 0..2 {
            let (repo, _) = super::super::Repository::open(&home.root).unwrap();
            let organization = repo.load_conversation_organization().unwrap();
            assert_eq!(
                serde_json::to_value(organization).unwrap()["fileOrigins"],
                origins
            );
            assert_eq!(
                serde_json::from_slice::<Value>(&fs::read(&config).unwrap()).unwrap(),
                current
            );
        }
        assert_eq!(home.backups().len(), 1);
        assert_eq!(
            fs::read(home.backups()[0].join("generic-config.json")).unwrap(),
            original
        );
    }

    #[test]
    fn schema_five_gets_one_attention_activation_time() {
        for existing in [None, Some(456)] {
            let home = MigrationHome::new("conversation-organization.json");
            let mut value = legacy();
            value["schemaVersion"] = 5.into();
            if let Some(existing) = existing {
                value["organization"]["attentionBaselineUnixMs"] = existing.into();
            }
            fs::write(&home.source, serde_json::to_vec(&value).unwrap()).unwrap();
            crate::persistence_migrations::prepare(&home.root).unwrap();
            let migrated: Value = serde_json::from_slice(&fs::read(&home.source).unwrap()).unwrap();
            assert_eq!(migrated["schemaVersion"], ORGANIZATION_SCHEMA_VERSION);
            if let Some(existing) = existing {
                assert_eq!(
                    migrated["organization"]["attentionBaselineUnixMs"],
                    existing
                );
            } else {
                assert!(migrated["organization"]["attentionBaselineUnixMs"].is_number());
            }
            let bytes = fs::read(&home.source).unwrap();
            crate::persistence_migrations::prepare(&home.root).unwrap();
            assert_eq!(fs::read(&home.source).unwrap(), bytes);
        }
    }

    #[test]
    fn upgrades_with_exact_private_backup_and_preserves_current_acknowledgements() {
        let home = MigrationHome::new("conversation-organization.json");
        let original = serde_json::to_vec(&legacy()).unwrap();
        fs::write(&home.source, &original).unwrap();
        let (repository, _) = super::super::Repository::open(&home.root).unwrap();
        let migrated: Value = serde_json::from_slice(&fs::read(&home.source).unwrap()).unwrap();
        assert_eq!(migrated["schemaVersion"], ORGANIZATION_SCHEMA_VERSION);
        assert!(migrated["organization"]["attentionBaselineUnixMs"].is_number());
        assert_eq!(
            migrated["organization"]["conversations"],
            legacy()["organization"]["conversations"]
        );
        assert_eq!(
            migrated["organization"]["projects"],
            legacy()["organization"]["projects"]
        );
        let backups = home.backups();
        assert_eq!(backups.len(), 1);
        let backup = backups[0].join("conversation-organization.json");
        assert_eq!(fs::read(&backup).unwrap(), original);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&backups[0]).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let mut organization = repository.load_conversation_organization().unwrap();
        assert!(
            organization.conversations[0]
                .resolved_async_questions
                .is_empty()
        );
        organization.conversations[0]
            .resolved_async_questions
            .push("codex-async:answered".into());
        repository
            .store_conversation_organization(&organization)
            .unwrap();
        let current = fs::read(&home.source).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&current).unwrap()["schemaVersion"],
            ORGANIZATION_SCHEMA_VERSION
        );
        drop(repository);

        let (reopened, _) = super::super::Repository::open(&home.root).unwrap();
        assert_eq!(
            reopened.load_conversation_organization().unwrap(),
            organization
        );
        assert_eq!(fs::read(&home.source).unwrap(), current);
        assert_eq!(home.backups().len(), 1);
    }

    #[test]
    fn rejects_unknown_and_corrupt_organization_before_any_file_changes() {
        let mut invalid = vec![b"{broken".to_vec()];
        for version in [1, ORGANIZATION_SCHEMA_VERSION + 1] {
            let mut value = legacy();
            value["schemaVersion"] = version.into();
            invalid.push(serde_json::to_vec(&value).unwrap());
        }
        for pointer in [
            "/future",
            "/organization/conversations/0/future",
            "/organization/projects/0/future",
            "/organization/conversations/0/resolvedAsyncQuestions",
        ] {
            let mut value = legacy();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            value.pointer_mut(parent).unwrap()[key] = serde_json::json!(["retain"]);
            invalid.push(serde_json::to_vec(&value).unwrap());
        }
        let mut empty_mark = legacy();
        empty_mark["organization"]["conversations"] =
            serde_json::json!([{"conversationID":"empty"}]);
        invalid.push(serde_json::to_vec(&empty_mark).unwrap());
        for original in invalid {
            let home = MigrationHome::new("conversation-organization.json");
            fs::write(&home.source, &original).unwrap();
            let config =
                br#"{"schemaVersion":10,"gateways":[],"runtimeInstances":[],"modelTemplates":[]}"#;
            fs::write(home.root.join("generic-config.json"), config).unwrap();
            assert!(crate::persistence_migrations::prepare(&home.root).is_err());
            assert_eq!(fs::read(&home.source).unwrap(), original);
            assert_eq!(
                fs::read(home.root.join("generic-config.json")).unwrap(),
                config
            );
            assert!(home.backups().is_empty());
        }
    }

    #[test]
    fn failed_replacement_keeps_source_and_recoverable_backup_then_retries() {
        let home = MigrationHome::new("conversation-organization.json");
        let original = serde_json::to_vec(&legacy()).unwrap();
        fs::write(&home.source, &original).unwrap();
        let blocked = home
            .root
            .join(".conversation-organization.json.beta-migrate.tmp");
        fs::create_dir(&blocked).unwrap();
        assert!(crate::persistence_migrations::prepare(&home.root).is_err());
        assert_eq!(fs::read(&home.source).unwrap(), original);
        let backups = home.backups();
        assert_eq!(backups.len(), 1);
        let backup = backups[0].join("conversation-organization.json");
        assert_eq!(fs::read(&backup).unwrap(), original);
        fs::remove_dir(blocked).unwrap();
        crate::persistence_migrations::prepare(&home.root).unwrap();
        let migrated = fs::read(&home.source).unwrap();
        fs::copy(backup, &home.source).unwrap();
        crate::persistence_migrations::prepare(&home.root).unwrap();
        let retried = fs::read(&home.source).unwrap();
        let without_activation_time = |bytes: &[u8]| {
            let mut value: Value = serde_json::from_slice(bytes).unwrap();
            assert!(value["organization"]["attentionBaselineUnixMs"].is_number());
            value["organization"]
                .as_object_mut()
                .unwrap()
                .remove("attentionBaselineUnixMs");
            value
        };
        assert_eq!(
            without_activation_time(&retried),
            without_activation_time(&migrated),
            "only the activation timestamp may differ when an old backup is migrated again"
        );
    }
}

#[cfg(test)]
mod links_tests {
    use super::*;
    use std::fs;

    fn legacy(version: u64) -> Value {
        serde_json::json!({"schemaVersion":version,"links":[{"id":"source:thread","segments":[
            {"runtimeInstanceId":"source","runtimeTypeId":crate::conversation::RuntimeKind::Codex166,"nativeConversationId":"source:thread","cwd":"/synthetic","cutoff":{"messageCount":1,"prefixDigest":"a".repeat(64)},"handoff":null,"deleted":false},
            {"runtimeInstanceId":"pi","runtimeTypeId":crate::conversation::RuntimeKind::Pi,"nativeConversationId":"pi:/synthetic/session.jsonl","cwd":"/synthetic","cutoff":null,"handoff":null,"imported":{"prefix":{"messageCount":1,"prefixDigest":"b".repeat(64)}},"deleted":false}
        ]}]})
    }
    #[test]
    fn known_links_upgrade_with_exact_backup_and_reopen_summary_provenance() {
        for version in [1, 2] {
            let home = MigrationHome::new("conversation-links.json");
            let original = serde_json::to_vec(&legacy(version)).unwrap();
            fs::write(&home.source, &original).unwrap();
            let (repository, _) = super::super::Repository::open(&home.root).unwrap();
            let disk: Value = serde_json::from_slice(&fs::read(&home.source).unwrap()).unwrap();
            assert_eq!(disk["schemaVersion"], 3);
            assert_eq!(disk["links"], legacy(version)["links"]);
            let backups = home.backups();
            assert_eq!(backups.len(), 1);
            assert_eq!(
                fs::read(backups[0].join("conversation-links.json")).unwrap(),
                original
            );
            let mut links = repository.load_conversation_links().unwrap();
            links[0].segments[1]
                .imported
                .as_mut()
                .unwrap()
                .summary_work_id = Some("work-1".into());
            links.push(serde_json::from_value(serde_json::json!({
                "id":"alias \"空间\"\n", "segments":[{
                    "runtimeInstanceId":"pi", "runtimeTypeId":crate::conversation::RuntimeKind::Pi,
                    "nativeConversationId":"pi:/synthetic/目录\t\\native.jsonl",
                    "cwd":"/synthetic/路径 \"x\"", "cutoff":null,"handoff":null,"deleted":false,
                    "messageOrigins":{"original \"id\"":["native-一", "native-二"]}
                }]
            })).unwrap());
            repository.store_conversation_links(&links).unwrap();
            assert!(
                super::super::Repository::open(&home.root).is_err(),
                "the fixture must still own the directory lock"
            );
            repository.unlock().unwrap();
            drop(repository);
            let (reopened, _) = super::super::Repository::open(&home.root).unwrap();
            assert_eq!(reopened.load_conversation_links().unwrap(), links);
            assert_eq!(home.backups().len(), 1);
        }
    }
    #[test]
    fn unknown_or_corrupt_links_never_overwrite_or_create_partial_migration() {
        let mut invalid = vec![b"{broken".to_vec()];
        let mut future = legacy(4);
        invalid.push(serde_json::to_vec(&future).unwrap());
        future = legacy(2);
        future["links"][0]["segments"][1]["imported"]["summaryWorkId"] = Value::Null;
        invalid.push(serde_json::to_vec(&future).unwrap());
        future = legacy(2);
        future["links"][0]["future"] = true.into();
        invalid.push(serde_json::to_vec(&future).unwrap());
        for original in invalid {
            let home = MigrationHome::new("conversation-links.json");
            fs::write(&home.source, &original).unwrap();
            assert!(crate::persistence_migrations::prepare(&home.root).is_err());
            assert_eq!(fs::read(&home.source).unwrap(), original);
            assert!(home.backups().is_empty());
        }
    }
    #[test]
    fn interrupted_links_upgrade_keeps_recoverable_source_and_retries() {
        let home = MigrationHome::new("conversation-links.json");
        let original = serde_json::to_vec(&legacy(2)).unwrap();
        fs::write(&home.source, &original).unwrap();
        let blocked = home.root.join(".conversation-links.json.beta-migrate.tmp");
        fs::create_dir(&blocked).unwrap();
        assert!(crate::persistence_migrations::prepare(&home.root).is_err());
        assert_eq!(fs::read(&home.source).unwrap(), original);
        assert_eq!(
            fs::read(home.backups()[0].join("conversation-links.json")).unwrap(),
            original
        );
        fs::remove_dir(blocked).unwrap();
        crate::persistence_migrations::prepare(&home.root).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&home.source).unwrap()).unwrap()["schemaVersion"],
            3
        );
    }
}
