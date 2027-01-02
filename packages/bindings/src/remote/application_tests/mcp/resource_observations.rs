use super::*;

fn observed_source(
    catalog: &velune_application_api::ResourceCatalogSnapshot,
    kind: velune_application_api::RuntimeResourceKind,
) -> &velune_application_api::ResourceSourceObservation {
    catalog
        .sources
        .iter()
        .find(|source| source.runtime_id == "synthetic" && source.kind == kind)
        .unwrap()
}

#[test]
fn resource_observation_retains_failed_source_remotely() {
    use velune_application_api::{
        ResourceSourceContents, ResourceSyncState, ResourceTemplate, ResourceTemplateContent,
        RuntimeResourceKind::*, TemplateApplyTarget,
    };
    let root = TempRoot::new("resource-observations");
    let local = Host::new(&root, "local");
    let host = Host::new(&root, "host");
    let id = pair(&local, &host);
    let proxy = local.endpoint.connect(id, "library".into()).unwrap();
    root.dir("host/home/.codex");
    let prompts = root.join("host/home/.codex/prompts");
    std::fs::write(&prompts, "not a directory").unwrap();
    let initial = proxy.resource_catalog().unwrap();
    assert!(observed_source(&initial, Commands).last_good.is_none());
    assert!(observed_source(&initial, Commands).failure.is_some());
    std::fs::remove_file(&prompts).unwrap();
    std::fs::create_dir(&prompts).unwrap();
    std::fs::write(prompts.join("old.md"), "old prompt").unwrap();
    let saved = host
        .app
        .save_resource_template(ResourceTemplate {
            id: String::new(),
            name: "managed".into(),
            origin: None,
            content: ResourceTemplateContent::Command {
                description: "Managed".into(),
                argument_hint: None,
                body: "body".into(),
            },
        })
        .unwrap()
        .summary;
    host.app
        .apply_resource_template(
            saved.id.clone(),
            vec![TemplateApplyTarget {
                runtime_id: "synthetic".into(),
                overwrite: false,
            }],
        )
        .unwrap();
    let good = proxy.resource_catalog().unwrap();
    assert!(good.unmanaged.iter().any(|item| item.path == "old.md"));
    let prior_sync = good
        .sync_observations
        .iter()
        .find(|item| item.template_id == saved.id)
        .unwrap();
    assert_eq!(
        prior_sync.last_good.as_ref().unwrap().state,
        ResourceSyncState::Synced
    );
    std::fs::remove_dir_all(&prompts).unwrap();
    std::fs::write(&prompts, "not a directory").unwrap();
    let agents = root.dir("host/home/.codex/agents");
    std::fs::write(
        agents.join("helper.toml"),
        "name = 'helper'\ndescription = 'Helps'\ndeveloper_instructions = 'Help'\n",
    )
    .unwrap();
    let failed = proxy.resource_catalog().unwrap();
    let a = observed_source(&failed, Commands);
    assert_eq!(a.last_good, observed_source(&good, Commands).last_good);
    assert!(a.failure.is_some());
    assert!(
        matches!(&observed_source(&failed, Skills).last_good.as_ref().unwrap().contents, ResourceSourceContents::Supported { items } if items.is_empty())
    );
    assert!(
        matches!(&observed_source(&failed, NativeAgentDefinitions).last_good.as_ref().unwrap().contents, ResourceSourceContents::Supported { items } if items.len() == 1 && items[0].path == "helper.toml")
    );
    assert!(matches!(
        &observed_source(&failed, OutputStyles)
            .last_good
            .as_ref()
            .unwrap()
            .contents,
        ResourceSourceContents::Unsupported { .. }
    ));
    assert!(failed.unmanaged.iter().any(|item| item.path == "old.md"));
    let sync = failed
        .sync_observations
        .iter()
        .find(|item| item.template_id == saved.id)
        .unwrap();
    assert_eq!(sync.last_good, prior_sync.last_good);
    assert!(sync.failure.is_some());
    assert!(proxy.resource_sync_status().is_err());
    std::fs::remove_file(&prompts).unwrap();
    std::fs::create_dir(&prompts).unwrap();
    let recovered = proxy.resource_catalog().unwrap();
    let a = observed_source(&recovered, Commands);
    assert!(a.failure.is_none());
    assert!(
        matches!(&a.last_good.as_ref().unwrap().contents, ResourceSourceContents::Supported { items } if items.is_empty())
    );
    assert!(!recovered.unmanaged.iter().any(|item| item.kind == Commands));
}

#[test]
fn resource_observation_remote_failure_redacts_credentials() {
    use velune_application_api::{
        RuntimeExecution, RuntimeHome, RuntimeResourceKind, RuntimeTransport,
        config::RuntimeInstance, conversation::RuntimeKind,
    };
    let root = TempRoot::new("resource-observation-redaction");
    let local = Host::new(&root, "local");
    let host = Host::new(&root, "host");
    let secret = "sk-fixture-abcdefghijklmnopqrstuvwxyz123456";
    let ssh = root.executable("failing-ssh", format!(
        "#!/bin/sh\ncat >/dev/null\nprintf '%s\\n' '{{\"error\":{{\"code\":\"unavailable\",\"message\":\"fixture read failed Authorization: Bearer {secret}\"}}}}'\n"
    ));
    host.app
        .upsert_runtime_with_execution(
            RuntimeInstance {
                enabled: true,
                id: "credential-source".into(),
                name: "Synthetic remote".into(),
                type_id: RuntimeKind::Codex166,
                gateway_id: "default".into(),
                settings: std::collections::BTreeMap::from([
                    ("binary".into(), "/fixture/codex".into()),
                    ("agentDir".into(), "/fixture/native".into()),
                    ("nodeBinary".into(), "/fixture/node".into()),
                ]),
            },
            RuntimeExecution {
                transport: RuntimeTransport::Ssh {
                    binary: ssh.display().to_string(),
                    destination: "synthetic".into(),
                    port: None,
                },
                home: RuntimeHome::Existing {
                    path: "/fixture/home".into(),
                },
                remote_resources_directory: Some("/fixture/resources".into()),
            },
        )
        .unwrap();
    let id = pair(&local, &host);
    let proxy = local.endpoint.connect(id, "library".into()).unwrap();
    let catalog = proxy.resource_catalog().unwrap();
    let source = catalog
        .sources
        .iter()
        .find(|source| {
            source.runtime_id == "credential-source" && source.kind == RuntimeResourceKind::Commands
        })
        .unwrap();
    let failure = &source.failure.as_ref().unwrap().cause;
    assert!(source.last_good.is_none());
    assert_eq!(failure.code, "unavailable");
    assert!(
        failure.message.contains("fixture read failed"),
        "{}",
        failure.message
    );
    assert!(!serde_json::to_string(&catalog).unwrap().contains(secret));
}
