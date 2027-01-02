use super::*;

#[test]
fn ws_effect_resource_keeps_native_write_when_binding_save_fails() {
    use crate::{ResourceTemplate, ResourceTemplateContent, TemplateApplyTarget};
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let view = ClientViewId("resource-effects".into());
    let runtime_id = "resource-codex";
    app.execute(
        view.clone(),
        Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(&fixture, runtime_id),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let Response::SaveResourceTemplate(saved) = app
        .execute(
            view.clone(),
            Command::SaveResourceTemplate {
                template: ResourceTemplate {
                    origin: None,
                    id: String::new(),
                    name: "Instructions".into(),
                    content: ResourceTemplateContent::Instructions {
                        body: "synthetic instructions".into(),
                    },
                },
            },
        )
        .unwrap()
    else {
        panic!("resource template must be saved");
    };
    let blocked = fixture.0.join("app/resource-bindings.json");
    fs::create_dir(&blocked).unwrap();
    let result = app.execute(
        view.clone(),
        Command::ApplyResourceTemplate {
            template_id: saved.summary.id.clone(),
            targets: [runtime_id, "unattempted"]
                .map(|id| TemplateApplyTarget {
                    runtime_id: id.into(),
                    overwrite: false,
                })
                .to_vec(),
        },
    );
    assert_eq!(
        fs::read_to_string(fixture.0.join("native/AGENTS.md"))
            .unwrap()
            .trim_end(),
        "synthetic instructions"
    );
    fs::remove_dir(blocked).unwrap();
    use velune_application_api::{ResourceBindingCommit, ResourceFileEffect, TemplateApplyOutcome};
    let Ok(Response::ApplyResourceTemplate(reports)) = result else {
        panic!("the applied file needs a receipt despite the binding failure");
    };
    assert!(matches!(
        reports[0].outcome,
        TemplateApplyOutcome::Partial { .. }
    ));
    assert!(matches!(
        reports[0].binding,
        ResourceBindingCommit::Failed { .. }
    ));
    assert!(matches!(
        reports[0].files[0].effect,
        ResourceFileEffect::Written
    ));
    assert!(matches!(
        reports[1].outcome,
        TemplateApplyOutcome::NotAttempted
    ));
    let Response::ApplyResourceTemplate(retry) = app
        .execute(
            view,
            Command::ApplyResourceTemplate {
                template_id: saved.summary.id,
                targets: vec![TemplateApplyTarget {
                    runtime_id: runtime_id.into(),
                    overwrite: false,
                }],
            },
        )
        .unwrap()
    else {
        panic!("expected resource retry");
    };
    assert!(matches!(
        retry[0].files[0].effect,
        ResourceFileEffect::AlreadySatisfied
    ));
    assert!(matches!(retry[0].binding, ResourceBindingCommit::Committed));
}

#[test]
fn resource_sync_keeps_external_edits_and_deletions_for_user_resolution() {
    use crate::{
        ResourceBindingResolution, ResourceSyncState, ResourceTemplate, ResourceTemplateContent,
        TemplateApplyOutcome, TemplateApplyTarget,
    };

    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let execute = |command| {
        app.execute(ClientViewId("resources".into()), command)
            .unwrap()
    };
    let runtime_id = "resource-codex";
    execute(Command::UpsertRuntimeWithExecution {
        runtime: codex_control_runtime(&fixture, runtime_id),
        execution: crate::RuntimeExecution {
            home: crate::RuntimeHome::Existing {
                path: fixture.0.to_string_lossy().into_owned(),
            },
            ..Default::default()
        },
    });
    let save = |id: &str, body: &str| {
        let Response::SaveResourceTemplate(result) = execute(Command::SaveResourceTemplate {
            template: ResourceTemplate {
                origin: None,
                id: id.into(),
                name: "Managed instructions".into(),
                content: ResourceTemplateContent::Instructions { body: body.into() },
            },
        }) else {
            panic!("expected saved resource");
        };
        result
    };
    let template_id = save("", "Managed instructions").summary.id;
    let apply = || {
        let Response::ApplyResourceTemplate(mut reports) =
            execute(Command::ApplyResourceTemplate {
                template_id: template_id.clone(),
                targets: vec![TemplateApplyTarget {
                    runtime_id: runtime_id.into(),
                    overwrite: false,
                }],
            })
        else {
            panic!("expected apply report");
        };
        reports.remove(0).outcome
    };
    let status = || {
        let Response::ReadResourceSyncStatus(statuses) = execute(Command::ReadResourceSyncStatus)
        else {
            panic!("expected sync status");
        };
        statuses
            .into_iter()
            .find(|status| status.template_id == template_id && status.runtime_id == runtime_id)
            .unwrap()
            .state
    };

    fixture.0.dir("native");
    let file = fixture.0.join("native/AGENTS.md");
    assert_eq!(apply(), TemplateApplyOutcome::Create);
    assert_eq!(status(), ResourceSyncState::Synced);
    fs::write(&file, "External edit").unwrap();
    assert!(save(&template_id, "New instructions").reports.is_empty());
    assert_eq!(fs::read_to_string(&file).unwrap(), "External edit");
    assert_eq!(
        status(),
        ResourceSyncState::Drifted {
            paths: vec!["AGENTS.md".into()]
        }
    );

    fs::remove_file(&file).unwrap();
    assert_eq!(
        apply(),
        TemplateApplyOutcome::Conflict {
            unmanaged: vec![],
            drifted: vec!["AGENTS.md".into()]
        }
    );
    assert!(!file.exists());
    assert_eq!(
        status(),
        ResourceSyncState::Missing {
            paths: vec!["AGENTS.md".into()]
        }
    );
    execute(Command::ResolveResourceBinding {
        runtime_id: runtime_id.into(),
        template_id,
        resolution: ResourceBindingResolution::Overwrite,
    });
    assert_eq!(
        fs::read_to_string(&file).unwrap().trim_end(),
        "New instructions"
    );
}

#[test]
fn resource_catalog_is_one_read_with_commands_and_unmanaged_native_files() {
    use crate::{
        ResourceTemplate, ResourceTemplateContent, RuntimeResourceKind, TemplateApplyTarget,
    };

    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let execute = |command| {
        app.execute(ClientViewId("catalog".into()), command)
            .unwrap()
    };
    let runtime_id = "resource-codex";
    execute(Command::UpsertRuntimeWithExecution {
        runtime: codex_control_runtime(&fixture, runtime_id),
        execution: crate::RuntimeExecution {
            home: crate::RuntimeHome::Existing {
                path: fixture.0.to_string_lossy().into_owned(),
            },
            ..Default::default()
        },
    });
    fixture.0.dir("native/agents");
    let role = "name = 'helper'\ndescription = 'Helps'\ndeveloper_instructions = 'Help'\n";
    for file in [
        "helper.toml",
        "._helper.toml",
        ".DS_Store",
        "helper.toml.bak",
    ] {
        fs::write(fixture.0.join("native/agents").join(file), role).unwrap();
    }
    fixture.0.dir("native/prompts");
    fs::write(fixture.0.join("native/prompts/outside.md"), "Not managed").unwrap();
    let Response::SaveResourceTemplate(saved) = execute(Command::SaveResourceTemplate {
        template: ResourceTemplate {
            origin: None,
            id: String::new(),
            name: "review".into(),
            content: ResourceTemplateContent::Command {
                description: "Review the change".into(),
                argument_hint: Some("[path]".into()),
                body: "Review $ARGUMENTS".into(),
            },
        },
    }) else {
        panic!("expected saved command");
    };
    assert_eq!(saved.summary.kind, RuntimeResourceKind::Commands);
    execute(Command::ApplyResourceTemplate {
        template_id: saved.summary.id.clone(),
        targets: vec![TemplateApplyTarget {
            runtime_id: runtime_id.into(),
            overwrite: false,
        }],
    });
    let written = fs::read_to_string(fixture.0.join("native/prompts/review.md")).unwrap();
    assert!(written.starts_with("---\n"), "{written}");
    assert!(
        written.contains("argument-hint: '[path]'")
            || written.contains("argument-hint: \"[path]\"")
    );
    assert!(written.trim_end().ends_with("Review $ARGUMENTS"));

    let Response::ReadResourceCatalog(catalog) = execute(Command::ReadResourceCatalog) else {
        panic!("expected one catalog read");
    };
    assert_eq!(catalog.templates, vec![saved.summary]);
    assert_eq!(
        catalog
            .runtimes
            .iter()
            .map(|runtime| runtime.runtime_id.as_str())
            .collect::<Vec<_>>(),
        [runtime_id]
    );
    assert!(matches!(
        catalog.statuses.as_slice(),
        [status] if status.state == crate::ResourceSyncState::Synced
    ));
    // Only the file Velune did not write is offered for import; the managed one is not.
    assert_eq!(
        catalog
            .unmanaged
            .iter()
            .map(|item| (item.kind, item.path.as_str()))
            .collect::<Vec<_>>(),
        [
            (RuntimeResourceKind::NativeAgentDefinitions, "helper.toml"),
            (RuntimeResourceKind::Commands, "outside.md"),
        ]
    );
}

#[test]
fn deleting_the_last_agent_releases_the_copy_unless_an_assembly_rule_still_needs_it() {
    use crate::{
        AssemblyCondition, AssemblyEffect, AssemblyRule, ResourceTemplate, ResourceTemplateContent,
        TemplateApplyTarget,
    };

    for keep_rule in [false, true] {
        let fixture = Fixture::codex();
        let app = open_control_service(&fixture);
        let execute = |command| {
            app.execute(ClientViewId("copy-life".into()), command)
                .unwrap()
        };
        let id = "copy-agent";
        execute(Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(&fixture, id),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        });
        let Response::DistributeResourceTemplate(receipt) =
            execute(Command::DistributeResourceTemplate {
                source_device_id: "publisher".into(),
                template: ResourceTemplate {
                    origin: None,
                    id: "source-instructions".into(),
                    name: "shared".into(),
                    content: ResourceTemplateContent::Instructions {
                        body: "retained".into(),
                    },
                },
                expected_version: None,
                initial_rule: None,
                targets: vec![TemplateApplyTarget {
                    runtime_id: id.into(),
                    overwrite: false,
                }],
            })
        else {
            panic!("missing distribution receipt")
        };
        let copy = receipt.summary.id;
        let exists = || {
            let Response::ListResourceTemplates(rows) = execute(Command::ListResourceTemplates)
            else {
                panic!("missing resource list")
            };
            rows.iter().any(|entry| entry.id == copy)
        };
        assert!(exists());
        if keep_rule {
            execute(Command::SaveAssemblyRule {
                rule: AssemblyRule {
                    id: "use".into(),
                    name: "Use elsewhere".into(),
                    condition: AssemblyCondition::default(),
                    effect: AssemblyEffect::Enable,
                    template_ids: vec![copy.clone()],
                },
            });
        }
        execute(Command::DeleteAgentHarness {
            harness_id: id.into(),
        });
        assert_eq!(exists(), keep_rule);
        if keep_rule {
            execute(Command::DeleteAssemblyRule {
                rule_id: "use".into(),
            });
            assert!(!exists());
        }
        assert_eq!(
            fs::read_to_string(fixture.0.join("native/AGENTS.md")).unwrap(),
            "retained"
        );
    }
}

#[test]
fn assembly_rules_are_stored_with_the_library_and_follow_template_deletion() {
    use crate::{
        AssemblyCondition, AssemblyContext, AssemblyEffect, AssemblyRule, AssemblySource,
        ResourceTemplate, ResourceTemplateContent,
    };

    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let try_execute = |command| app.execute(ClientViewId("assembly".into()), command);
    let template = |name: &str| {
        let Ok(Response::SaveResourceTemplate(saved)) =
            try_execute(Command::SaveResourceTemplate {
                template: ResourceTemplate {
                    origin: None,
                    id: String::new(),
                    name: name.into(),
                    content: ResourceTemplateContent::Instructions { body: name.into() },
                },
            })
        else {
            panic!("expected saved template");
        };
        saved.summary.id
    };
    let (keep, drop) = (template("keep"), template("drop"));
    let rule = |id: &str, project: Option<&str>, effect, ids: &[&String]| AssemblyRule {
        id: id.into(),
        name: id.into(),
        condition: AssemblyCondition {
            project: project.map(str::to_owned),
            ..Default::default()
        },
        effect,
        template_ids: ids.iter().map(|id| (*id).clone()).collect(),
    };

    assert!(
        try_execute(Command::SaveAssemblyRule {
            rule: rule(
                "ghost",
                None,
                AssemblyEffect::Enable,
                &[&"missing".to_owned()]
            ),
        })
        .is_err(),
        "a rule that names no existing resource must be refused, not silently never apply"
    );
    for saved in [
        rule("everywhere", None, AssemblyEffect::Disable, &[&keep, &drop]),
        rule("in-p1", Some("p1"), AssemblyEffect::Enable, &[&keep]),
    ] {
        try_execute(Command::SaveAssemblyRule { rule: saved }).unwrap();
    }
    let preview = |project: &str| {
        let Ok(Response::PreviewAssembly(decisions)) = try_execute(Command::PreviewAssembly {
            context: AssemblyContext {
                project: Some(project.into()),
                ..Default::default()
            },
            overrides: Vec::new(),
        }) else {
            panic!("expected a preview");
        };
        decisions
            .into_iter()
            .map(|decision| (decision.template_id, decision.enabled, decision.source))
            .collect::<Vec<_>>()
    };
    let mut expected = vec![
        (
            keep.clone(),
            true,
            AssemblySource::Rule {
                rule_id: "in-p1".into(),
            },
        ),
        (
            drop.clone(),
            false,
            AssemblySource::Rule {
                rule_id: "everywhere".into(),
            },
        ),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(preview("p1"), expected);
    assert!(!preview("p2")[0].1);

    try_execute(Command::DeleteResourceTemplate {
        template_id: drop.clone(),
    })
    .unwrap();
    let Ok(Response::ReadAssemblyRules(rules)) = try_execute(Command::ReadAssemblyRules) else {
        panic!("expected rules");
    };
    assert!(
        rules.iter().all(|rule| !rule.template_ids.contains(&drop)),
        "a deleted resource must not stay referenced by a rule"
    );
    assert_eq!(
        rules.len(),
        2,
        "rules that still name other resources remain"
    );
}

#[test]
fn library_writes_publish_a_change_and_reads_do_not() {
    use crate::{ResourceTemplate, ResourceTemplateContent};
    use velune_application_api::{DataCursor, DataTopic};

    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let execute = |command| app.execute(ClientViewId("feed".into()), command).unwrap();
    let cursor = |from: u64| {
        let Response::AwaitChanges(notice) = execute(Command::AwaitChanges {
            list: None,
            composer: None,
            conversations: Vec::new(),
            topics: vec![DataCursor {
                topic: DataTopic::ResourceLibrary,
                cursor: from,
            }],
            wait_ms: 1,
        }) else {
            panic!("expected a notice");
        };
        notice.topics.first().map(|topic| topic.cursor)
    };
    let baseline = cursor(0).expect("a first look reports where the host is");
    execute(Command::ReadResourceCatalog);
    assert_eq!(
        cursor(baseline),
        None,
        "reading the library is not a change"
    );
    execute(Command::SaveResourceTemplate {
        template: ResourceTemplate {
            origin: None,
            id: String::new(),
            name: "published".into(),
            content: ResourceTemplateContent::Instructions { body: "x".into() },
        },
    });
    let after = cursor(baseline).expect("saving a resource must reach other devices");
    assert_ne!(after, baseline);
    execute(Command::UpsertRuntimeWithExecution {
        runtime: codex_control_runtime(&fixture, "new-agent"),
        execution: crate::RuntimeExecution {
            home: crate::RuntimeHome::Existing {
                path: fixture.0.to_string_lossy().into_owned(),
            },
            ..Default::default()
        },
    });
    cursor(after).expect("adding an agent must update the open resource target list");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn local_mcp_library_enables_an_external_agent_and_preserves_unrelated_servers() {
    for kind in [
        crate::conversation::RuntimeKind::Codex166,
        crate::conversation::RuntimeKind::Devin,
    ] {
        external_agent_library(kind);
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn external_agent_library(kind: crate::conversation::RuntimeKind) {
    use velune_application_api::{
        ResourceBindingResolution, ResourceSyncState, TemplateApplyOutcome, TemplateApplyTarget,
        VELUNE_MCP_RESOURCE_ID,
    };
    let fixture = Fixture::codex();
    let view = ClientViewId("external-mcp".into());
    let runtime_id = "local-external";
    let socket = fixture.0.join("ipc/test.sock");
    let helper = fixture.0.join("Velune Dev.app/Contents/Helpers/velune");
    let mut runtime = codex_control_runtime(&fixture, runtime_id);
    let devin = kind == crate::conversation::RuntimeKind::Devin;
    let (config, existing) = if devin {
        runtime.type_id = kind;
        runtime.name = "External".into();
        runtime.settings.retain(|key, _| key == "binary");
        (
            fixture.0.join(".config/devin/mcp_config.json"),
            r#"{"mcpServers":{"other":{"command":"untouched","transport":"stdio"}}}"#,
        )
    } else {
        (
            fixture.0.join("native/config.toml"),
            "[mcp_servers.other]\ncommand = 'untouched'\n",
        )
    };
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, existing).unwrap();
    let open = || {
        let app = open_control_service(&fixture);
        app.start_local_mcp_with_helper(Some(socket.clone()), Some(helper.display().to_string()))
            .unwrap();
        app
    };
    let app = open();
    app.execute(
        view.clone(),
        Command::UpsertRuntimeWithExecution {
            runtime,
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let state = |app: &ApplicationService| {
        let Response::ReadResourceCatalog(catalog) = app
            .execute(view.clone(), Command::ReadResourceCatalog)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            catalog
                .templates
                .iter()
                .filter(|t| t.id == VELUNE_MCP_RESOURCE_ID)
                .count(),
            1
        );
        catalog
            .statuses
            .into_iter()
            .find(|s| s.runtime_id == runtime_id && s.template_id == VELUNE_MCP_RESOURCE_ID)
            .unwrap()
            .state
    };
    assert_eq!(state(&app), ResourceSyncState::NotEnabled);
    assert!(
        !fs::read_to_string(&config)
            .unwrap()
            .contains("velune_local")
    );
    let enable = Command::ApplyResourceTemplate {
        template_id: VELUNE_MCP_RESOURCE_ID.into(),
        targets: vec![TemplateApplyTarget {
            runtime_id: runtime_id.into(),
            overwrite: false,
        }],
    };
    let Response::ApplyResourceTemplate(reports) = app.execute(view.clone(), enable).unwrap()
    else {
        panic!()
    };
    assert!(
        matches!(reports[0].outcome, TemplateApplyOutcome::Create),
        "{reports:?}"
    );
    assert_eq!(state(&app), ResourceSyncState::Synced);
    let native = fs::read_to_string(&config).unwrap();
    for part in [
        "velune_local",
        "untouched",
        &helper.display().to_string(),
        "--socket",
        &socket.display().to_string(),
    ] {
        assert!(native.contains(part), "{native}");
    }
    assert!(!native.contains("TOKEN"));
    if devin {
        let config: serde_json::Value = serde_json::from_str(&native).unwrap();
        assert_eq!(
            config["mcpServers"]["velune_local"],
            serde_json::json!({
                "transport":"stdio", "command":helper, "args":["mcp", "--socket", socket],
            })
        );
    }
    assert!(
        app.execute(
            view.clone(),
            Command::DeleteResourceTemplate {
                template_id: VELUNE_MCP_RESOURCE_ID.into()
            }
        )
        .is_err()
    );
    app.close(true).unwrap();
    drop(app);
    let app = open();
    assert_eq!(state(&app), ResourceSyncState::Synced);
    app.execute(
        view.clone(),
        Command::ResolveResourceBinding {
            runtime_id: runtime_id.into(),
            template_id: VELUNE_MCP_RESOURCE_ID.into(),
            resolution: ResourceBindingResolution::Remove,
        },
    )
    .unwrap();
    assert_eq!(state(&app), ResourceSyncState::NotEnabled);
    let native = fs::read_to_string(&config).unwrap();
    assert!(
        native.contains("untouched") && !native.contains("velune_local"),
        "{native}"
    );
    app.close(true).unwrap();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn local_mcp_keeps_existing_user_template_editable_and_never_claims_its_native_server() {
    use crate::{
        ResourceTemplate, ResourceTemplateContent, TemplateApplyOutcome, TemplateApplyTarget,
        TemplateMcpTransport,
    };
    use velune_application_api::VELUNE_MCP_RESOURCE_ID;
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let view = ClientViewId("mcp-user-template".into());
    let execute = |command| app.execute(view.clone(), command).unwrap();
    let runtime = "existing";
    execute(Command::UpsertRuntimeWithExecution {
        runtime: codex_control_runtime(&fixture, runtime),
        execution: crate::RuntimeExecution {
            home: crate::RuntimeHome::Existing {
                path: fixture.0.to_string_lossy().into_owned(),
            },
            ..Default::default()
        },
    });
    let save = |id: &str, command: &str| {
        let Response::SaveResourceTemplate(saved) = execute(Command::SaveResourceTemplate {
            template: ResourceTemplate {
                origin: None,
                id: id.into(),
                name: "velune_local".into(),
                content: ResourceTemplateContent::Mcp {
                    transport: TemplateMcpTransport::Stdio {
                        command: command.into(),
                        args: vec![],
                        env: Default::default(),
                        cwd: None,
                    },
                    timeout_seconds: None,
                },
            },
        }) else {
            panic!()
        };
        saved.summary.id
    };
    let apply = |id: &str| {
        let Response::ApplyResourceTemplate(mut reports) =
            execute(Command::ApplyResourceTemplate {
                template_id: id.into(),
                targets: vec![TemplateApplyTarget {
                    runtime_id: runtime.into(),
                    overwrite: false,
                }],
            })
        else {
            panic!()
        };
        reports.remove(0).outcome
    };
    fixture.0.dir("native");
    let id = save("", "old-custom-server");
    assert_eq!(apply(&id), TemplateApplyOutcome::Create);
    app.start_local_mcp_with_helper(
        Some(fixture.0.join("ipc/test.sock")),
        Some("/Example.app/Contents/Helpers/velune".into()),
    )
    .unwrap();
    assert_eq!(save(&id, "new-custom-server"), id);
    assert!(matches!(
        apply(VELUNE_MCP_RESOURCE_ID),
        TemplateApplyOutcome::Conflict { .. }
    ));
    let config = fs::read_to_string(fixture.0.join("native/config.toml")).unwrap();
    assert!(
        config.contains("new-custom-server") && !config.contains("Example.app"),
        "{config}"
    );
    app.close(true).unwrap();
}

mod observations;
