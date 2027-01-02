use super::*;
use crate::{
    ResourceSyncState, ResourceTemplate, ResourceTemplateContent, RuntimeResourceKind,
    TemplateApplyTarget,
};
use velune_application_api::{
    ResourceCatalogSnapshot, ResourceSourceContents, ResourceSourceObservation,
};

fn source(
    catalog: &ResourceCatalogSnapshot,
    kind: RuntimeResourceKind,
) -> &ResourceSourceObservation {
    catalog
        .sources
        .iter()
        .find(|source| source.runtime_id == "observed" && source.kind == kind)
        .unwrap()
}

#[test]
fn resource_observation_retains_failed_source() {
    use RuntimeResourceKind::*;
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let execute = |command| {
        app.execute(ClientViewId("observation".into()), command)
            .unwrap()
    };
    let runtime = codex_control_runtime(&fixture, "observed");
    let execution = crate::RuntimeExecution {
        home: crate::RuntimeHome::Existing {
            path: fixture.0.display().to_string(),
        },
        ..Default::default()
    };
    execute(Command::UpsertRuntimeWithExecution {
        runtime: runtime.clone(),
        execution: execution.clone(),
    });
    let read = || {
        let Response::ReadResourceCatalog(catalog) = execute(Command::ReadResourceCatalog) else {
            panic!("catalog")
        };
        catalog
    };
    fixture.0.dir("native");
    let prompts = fixture.0.join("native/prompts");
    fs::write(&prompts, "not a directory").unwrap();
    let config = fixture.0.join("native/config.toml");
    fs::write(&config, "mcp_servers = [").unwrap();
    let initial = read();
    assert!(source(&initial, Commands).last_good.is_none());
    assert!(source(&initial, Commands).failure.is_some());
    assert!(source(&initial, McpServers).last_good.is_none());
    assert!(source(&initial, McpServers).failure.is_some());
    fs::remove_file(&config).unwrap();
    fs::remove_file(&prompts).unwrap();
    fs::create_dir(&prompts).unwrap();
    fs::write(prompts.join("old.md"), "old prompt").unwrap();
    let Response::SaveResourceTemplate(saved) = execute(Command::SaveResourceTemplate {
        template: ResourceTemplate {
            id: String::new(),
            name: "managed".into(),
            origin: None,
            content: ResourceTemplateContent::Command {
                description: "Managed".into(),
                argument_hint: None,
                body: "body".into(),
            },
        },
    }) else {
        panic!("save")
    };
    execute(Command::ApplyResourceTemplate {
        template_id: saved.summary.id.clone(),
        targets: vec![TemplateApplyTarget {
            runtime_id: "observed".into(),
            overwrite: false,
        }],
    });
    let good = read();
    let prior = source(&good, Commands);
    assert!(good.unmanaged.iter().any(|item| item.path == "old.md"));
    let prior_sync = good
        .sync_observations
        .iter()
        .find(|item| item.template_id == saved.summary.id)
        .unwrap();
    assert_eq!(
        prior_sync.last_good.as_ref().unwrap().state,
        ResourceSyncState::Synced
    );
    fs::remove_dir_all(&prompts).unwrap();
    fs::write(&prompts, "not a directory").unwrap();
    let agents = fixture.0.dir("native/agents");
    fs::write(
        agents.join("helper.toml"),
        "name = 'helper'\ndescription = 'Helps'\ndeveloper_instructions = 'Help'\n",
    )
    .unwrap();
    let failed = read();
    let a = source(&failed, Commands);
    assert_eq!(a.last_good, prior.last_good);
    assert_eq!(a.generation, prior.generation);
    assert!(a.version > prior.version);
    assert!(a.failure.is_some());
    assert!(
        matches!(&source(&failed, Skills).last_good.as_ref().unwrap().contents, ResourceSourceContents::Supported { items } if items.is_empty())
    );
    assert!(
        matches!(&source(&failed, NativeAgentDefinitions).last_good.as_ref().unwrap().contents, ResourceSourceContents::Supported { items } if items.len() == 1 && items[0].path == "helper.toml")
    );
    assert!(matches!(
        &source(&failed, OutputStyles)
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
        .find(|item| item.template_id == saved.summary.id)
        .unwrap();
    assert_eq!(sync.last_good, prior_sync.last_good);
    assert!(sync.failure.is_some());
    assert!(
        app.execute(
            ClientViewId("observation".into()),
            Command::ReadResourceSyncStatus
        )
        .is_err()
    );
    fs::remove_file(&prompts).unwrap();
    fs::create_dir(&prompts).unwrap();
    let recovered = read();
    let a = source(&recovered, Commands);
    assert!(a.failure.is_none());
    assert!(
        matches!(&a.last_good.as_ref().unwrap().contents, ResourceSourceContents::Supported { items } if items.is_empty())
    );
    assert!(!recovered.unmanaged.iter().any(|item| item.kind == Commands));

    // Reconfiguration without a successful read cannot retain the old directory.
    fs::write(prompts.join("old.md"), "old prompt").unwrap();
    let before = read();
    let mut replacement = runtime;
    let new_dir = fixture.0.dir("replacement");
    fs::write(new_dir.join("prompts"), "not a directory").unwrap();
    replacement
        .settings
        .insert("agentDir".into(), new_dir.display().to_string());
    execute(Command::UpsertRuntimeWithExecution {
        runtime: replacement,
        execution,
    });
    let changed = read();
    let a = source(&changed, Commands);
    assert_ne!(a.generation, source(&before, Commands).generation);
    assert!(a.last_good.is_none());
    assert!(a.failure.is_some());
    assert!(!changed.unmanaged.iter().any(|item| item.path == "old.md"));
}
