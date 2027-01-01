use super::*;

#[test]
fn environment_commands_keep_agent_addresses_out_of_the_environment_namespace() {
    use velune_application_api::{
        LogicalWorkspaceInput, WorkspaceCommandRequest, WorkspaceProvisionRequest,
    };
    let root = TempRoot::new("cohub-address-environment-matrix");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-environment-addresses".into());
    let agent = imported_cohub_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let cwd = root.dir("workspace").to_string_lossy().into_owned();
    let Response::Workspace(workspace) = execute(Command::UpsertWorkspace {
        workspace: LogicalWorkspaceInput {
            id: None,
            name: "Matrix workspace".into(),
            description: None,
            default_branch: None,
            repository_url: None,
        },
    })
    .unwrap() else {
        panic!("expected a logical workspace");
    };
    let provision = || WorkspaceProvisionRequest::HostMount {
        name: Some("Matrix workspace".into()),
        host_paths: vec![cwd.clone()],
        existing_workspace_id: None,
    };
    let unavailable = Some("运行环境不支持此工作区操作");
    for address in [
        "local",
        &agent.id,
        "unknown-environment",
        "cohub-1#claude@rt-old",
    ] {
        let id = || address.to_owned();
        for (command, configured_error) in [
            (Command::ReadAgentRuntime { runtime_id: id() }, None),
            (Command::ProbeAgentRuntime { runtime_id: id() }, None),
            (Command::ListRuntimeWorkspaces { runtime_id: id() }, None),
            (
                Command::ControlAgentRuntime {
                    runtime_id: id(),
                    action: velune_application_api::RuntimeLifecycleAction::Start,
                },
                Some("此运行环境未声明所需的生命周期能力"),
            ),
            (
                Command::RunRuntimeCommand {
                    request: WorkspaceCommandRequest {
                        runtime_id: id(),
                        workspace_id: None,
                        runtime_path: Some(cwd.clone()),
                        argv: vec!["/usr/bin/printf".into(), "workspace matrix".into()],
                        environment: Default::default(),
                        timeout_ms: Some(2_000),
                        stdin: None,
                    },
                },
                None,
            ),
            (
                Command::ProvisionRuntimeWorkspace {
                    runtime_id: id(),
                    request: provision(),
                },
                unavailable,
            ),
            (
                Command::RemoveRuntimeWorkspace {
                    runtime_id: id(),
                    workspace_id: "matrix-bookmark".into(),
                },
                unavailable,
            ),
            (
                Command::AttachWorkspaceProjection {
                    workspace_id: workspace.id.clone(),
                    runtime_id: id(),
                    runtime_workspace_id: None,
                    provision: Some(provision()),
                    branch: None,
                    read_only: false,
                },
                unavailable,
            ),
            (
                Command::RefreshRuntimeWorkspace {
                    runtime_id: id(),
                    workspace_id: None,
                },
                unavailable,
            ),
            (
                Command::ConfigureAgentRuntime {
                    runtime_id: id(),
                    settings: velune_application_api::RuntimeEnvironmentSettings {
                        timezone: Some("UTC".into()),
                        ..Default::default()
                    },
                },
                None,
            ),
            (
                Command::DeleteAgentRuntime { runtime_id: id() },
                Some("内置 local 运行环境不能删除"),
            ),
            (
                Command::SetAgentRuntimeCredential {
                    runtime_id: id(),
                    token: velune_application_api::AgentRuntimeCredential::new(
                        "synthetic-credential".into(),
                    ),
                },
                Some("此运行环境不使用 Bearer 凭据"),
            ),
            (
                Command::ClearAgentRuntimeCredential { runtime_id: id() },
                Some("此运行环境不使用 Bearer 凭据"),
            ),
        ] {
            let kind = command.kind();
            match (address, execute(command)) {
                ("local", Ok(Response::ReadAgentRuntime(view))) => {
                    assert_eq!(view.runtime.id, address)
                }
                ("local", Ok(Response::ProbeAgentRuntime(report))) => {
                    assert_eq!(report.runtime_id, address)
                }
                ("local", Ok(Response::RuntimeWorkspaceCatalog(catalog))) => {
                    assert_eq!(catalog.runtime_id, address)
                }
                ("local", Ok(Response::RuntimeCommand(report))) => {
                    assert_eq!(report.exit_code, 0);
                    assert_eq!(report.runtime_id, address);
                    assert_eq!(report.stdout, "workspace matrix");
                }
                ("local", Ok(Response::ConfigureAgentRuntime(_))) => {
                    let Response::ReadAgentRuntime(view) =
                        execute(Command::ReadAgentRuntime { runtime_id: id() }).unwrap()
                    else {
                        panic!("expected configured environment");
                    };
                    assert_eq!(
                        view.runtime.environment_settings.timezone.as_deref(),
                        Some("UTC")
                    );
                }
                ("local", Err(error)) => assert!(
                    configured_error.is_some_and(|expected| error.message == expected),
                    "{kind:?}: {error}"
                ),
                ("unknown-environment", Err(error)) => assert_eq!(
                    error.message, "找不到运行环境「unknown-environment」",
                    "{kind:?}"
                ),
                (_, Err(error)) => assert_eq!(
                    error.message, "此运行环境或代理由 Cohub 提供，不能在 Velune 中修改",
                    "{kind:?}: {address}"
                ),
                (_, Ok(_)) => panic!("{kind:?} {address}: unexpected response"),
            }
        }
    }
}

#[test]
fn environment_drafts_and_deployment_do_not_allocate_cohub_addresses() {
    use velune_application_api::{AgentRuntime, CloudflareDeployRequest, RuntimeEnvironmentSpec};
    let root = TempRoot::new("cohub-environment-drafts-matrix");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-environment-drafts".into());
    let agent = imported_cohub_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let make_draft = |id: &str| AgentRuntime {
        id: id.into(),
        name: "Synthetic SSH environment".into(),
        built_in: false,
        spec: RuntimeEnvironmentSpec::Ssh {
            binary: "/usr/bin/false".into(),
            destination: "fixture.invalid".into(),
            port: None,
            managed_home_root: None,
            remote_resources_directory: None,
        },
        environment_settings: Default::default(),
        enabled: true,
    };
    execute(Command::UpsertAgentRuntime {
        runtime: make_draft("ssh-fixture"),
    })
    .unwrap();
    for address in [
        "ssh-fixture",
        &agent.id,
        "new-environment",
        "cohub-1#claude@rt-old",
    ] {
        let deploy = execute(Command::DeployCloudflareSandbox {
            request: CloudflareDeployRequest {
                worker_name: "invalid worker name".into(),
                sandbox_id: "fixture".into(),
                instance_type: "standard".into(),
                runtime_name: None,
                runtime_id: Some(address.into()),
            },
        });
        let Err(error) = deploy else {
            panic!("deployment accepted {address}");
        };
        match address {
            "ssh-fixture" => assert_eq!(error.code, "cloudflare_runtime_id_taken"),
            "new-environment" => assert_eq!(error.message, "Cloudflare Worker 名称无效"),
            _ => assert_eq!(
                error.message,
                "此运行环境或代理由 Cohub 提供，不能在 Velune 中修改"
            ),
        }
        for command in [
            Command::ProbeAgentRuntimeDraft {
                runtime: make_draft(address),
            },
            Command::ProbeAgentRuntimeDraftWithCredential {
                runtime: make_draft(address),
                auth_token: None,
            },
            Command::UpsertAgentRuntime {
                runtime: make_draft(address),
            },
        ] {
            let kind = command.kind();
            match (address, execute(command)) {
                (
                    "ssh-fixture" | "new-environment",
                    Ok(Response::ProbeAgentRuntimeDraft(report)),
                ) => assert_eq!(report.runtime_id, address),
                ("ssh-fixture" | "new-environment", Ok(Response::UpsertAgentRuntime(_))) => {
                    let Response::ReadAgentRuntime(saved) = execute(Command::ReadAgentRuntime {
                        runtime_id: address.into(),
                    })
                    .unwrap() else {
                        panic!("expected a persisted environment");
                    };
                    assert_eq!(saved.runtime, make_draft(address));
                }
                ("cohub-1#claude@rt-9" | "cohub-1#claude@rt-old", Err(error)) => assert_eq!(
                    error.message, "此运行环境或代理由 Cohub 提供，不能在 Velune 中修改",
                    "{kind:?}: {address}"
                ),
                (_, Err(error)) => panic!("{kind:?} {address}: {error}"),
                (_, Ok(_)) => panic!("{kind:?} produced unexpected result for {address}"),
            }
        }
    }
}

#[test]
fn cloudflare_list_uses_only_the_exact_configured_environment_credential() {
    use velune_application_api::{AgentRuntime, AgentRuntimeCredential, RuntimeEnvironmentSpec};
    use velune_test_support::cloudflare::{SANDBOX, TOKEN, Worker};
    let root = TempRoot::new("cohub-cloudflare-list-matrix");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-sandbox-list-addresses".into());
    let agent = imported_cohub_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let worker = Worker::sandbox_list([true, false, false, false]);
    execute(Command::UpsertAgentRuntime {
        runtime: AgentRuntime {
            id: "cloudflare-fixture".into(),
            name: "Synthetic Cloudflare environment".into(),
            built_in: false,
            spec: RuntimeEnvironmentSpec::CloudflareSandbox {
                endpoint_url: worker.endpoint.clone(),
                sandbox_id: SANDBOX.into(),
                managed_home_root: None,
                remote_resources_directory: None,
            },
            environment_settings: Default::default(),
            enabled: true,
        },
    })
    .unwrap();
    execute(Command::SetAgentRuntimeCredential {
        runtime_id: "cloudflare-fixture".into(),
        token: AgentRuntimeCredential::new(TOKEN.into()),
    })
    .unwrap();
    for address in [
        "cloudflare-fixture",
        &agent.id,
        "unknown-cloudflare-environment",
        "cohub-1#claude@rt-old",
    ] {
        let Response::CloudflareSandboxes(list) = execute(Command::ListCloudflareSandboxes {
            endpoint_url: worker.endpoint.clone(),
            auth_token: None,
            runtime_id: Some(address.into()),
        })
        .unwrap() else {
            panic!("expected the synthetic sandbox catalog");
        };
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, SANDBOX);
    }
    worker.finish();
}

#[test]
fn native_resource_commands_verify_addresses_before_using_a_resource_binding() {
    let root = TempRoot::new("cohub-address-resource-matrix");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-resource-addresses".into());
    let agent = imported_cohub_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let native = "resource-fixture";
    let directory = root.dir("codex");
    let file = directory.join("AGENTS.md");
    fs::write(&file, "Synthetic native instructions\n").unwrap();
    execute(Command::UpsertRuntimeWithExecution {
        runtime: serde_json::from_value(serde_json::json!({
            "id": native, "name": "Resource fixture", "enabled": true, "typeId": "codex-0.166",
            "gatewayId": "default", "settings": { "binary": "/synthetic/codex", "nodeBinary": "/usr/bin/false", "agentDir": directory },
        })).unwrap(),
        execution: crate::RuntimeExecution {
            home: crate::RuntimeHome::Existing {
                path: directory.to_string_lossy().into_owned(),
            },
            ..Default::default()
        },
    }).unwrap();
    let addresses = [
        &*agent.id,
        "unknown-resource-agent",
        "cohub-1#claude@rt-old",
    ];
    let template = |address: &str, adopt: bool| {
        let runtime_id = address.to_owned();
        let path = "AGENTS.md".into();
        let kind = crate::RuntimeResourceKind::UserInstructions;
        if adopt {
            Command::AdoptRuntimeResource {
                runtime_id,
                kind,
                path,
            }
        } else {
            Command::ImportRuntimeResource {
                runtime_id,
                kind,
                path,
            }
        }
    };
    let assert_detail = |address: &str, message: &str| match address {
        "unknown-resource-agent" => assert!(
            message.ends_with("代理地址：unknown-resource-agent）"),
            "{message}"
        ),
        "cohub-1#claude@rt-old" => assert!(
            message.contains("所选注册号：rt-old") && message.ends_with("rt-9）"),
            "{message}"
        ),
        _ => assert!(
            message.contains(&agent.name) && message.contains("需要 Velune 配置的运行时"),
            "{message}"
        ),
    };
    let Response::ImportRuntimeResource(imported) = execute(template(native, false)).unwrap()
    else {
        panic!("expected resource import");
    };
    assert!(
        matches!(imported.template.content, crate::ResourceTemplateContent::Instructions { body } if body.trim() == "Synthetic native instructions")
    );
    let Response::AdoptRuntimeResource(adopted) = execute(template(native, true)).unwrap() else {
        panic!("expected native resource adoption");
    };
    let template_id = adopted.summary.id;
    fs::write(&file, "Synthetic external edit\n").unwrap();
    for address in [native].into_iter().chain(addresses) {
        let id = || address.to_owned();
        let template_key = || template_id.clone();
        for command in [
            Command::ReadResourceDrift {
                runtime_id: id(),
                template_id: template_key(),
            },
            Command::ReadResourceNativeImport {
                runtime_id: id(),
                template_id: template_key(),
            },
            Command::ApplyResourceTemplate {
                template_id: template_key(),
                targets: vec![crate::TemplateApplyTarget {
                    runtime_id: id(),
                    overwrite: true,
                }],
            },
            Command::ResolveResourceBinding {
                runtime_id: id(),
                template_id: template_key(),
                resolution: crate::ResourceBindingResolution::Unmanage,
            },
        ] {
            let kind = command.kind();
            match (address == native, execute(command)) {
                (true, Ok(Response::ReadResourceDrift(files))) => {
                    assert_eq!(files.len(), 1);
                    assert_eq!(files[0].path, "AGENTS.md");
                }
                (true, Ok(Response::ReadResourceNativeImport(imported))) => assert!(matches!(
                    imported.template.content, crate::ResourceTemplateContent::Instructions { body } if body.trim() == "Synthetic external edit"
                )),
                (true, Ok(Response::ApplyResourceTemplate(reports))) => {
                    assert_eq!(reports[0].outcome, crate::TemplateApplyOutcome::Update);
                    assert_eq!(
                        fs::read_to_string(&file).unwrap().trim(),
                        "Synthetic native instructions"
                    );
                }
                (true, Ok(Response::ResolveResourceBinding(_))) => {}
                (false, Ok(Response::ApplyResourceTemplate(reports))) => {
                    let [report] = reports.as_slice() else {
                        panic!("expected one report");
                    };
                    assert_eq!(report.runtime_id, address);
                    let crate::TemplateApplyOutcome::Failed { reason } = &report.outcome else {
                        panic!("unexpected resource outcome for {address}");
                    };
                    assert_detail(address, reason);
                }
                (false, Err(error)) => assert_detail(address, &error.message),
                (_, Err(error)) => panic!("{kind:?} {address}: {error}"),
                (_, Ok(_)) => panic!("{kind:?} {address}: unexpected resource response"),
            }
        }
    }
    for address in addresses {
        for command in [template(address, false), template(address, true)] {
            let Err(error) = execute(command) else {
                panic!("resource command accepted {address}");
            };
            assert_detail(address, &error.message);
        }
    }
    assert_eq!(
        fs::read_to_string(&file).unwrap().trim(),
        "Synthetic native instructions"
    );
}

#[test]
fn scheduled_tasks_save_only_configured_or_current_cohub_targets() {
    use velune_application_api::{
        ScheduledTarget, ScheduledTask, ScheduledTaskStatus, ScheduledTasksOperation,
    };
    let root = TempRoot::new("cohub-address-schedule-matrix");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-scheduled-addresses".into());
    let agent = imported_cohub_agent(&root, &app, &view);
    let execute =
        |operation| app.execute(view.clone(), Command::ManageScheduledTasks { operation });
    for runtime_id in [
        "cohub-1",
        &agent.id,
        "unknown-scheduled-agent",
        "cohub-1#claude@rt-old",
    ] {
        let task = ScheduledTask {
            id: String::new(),
            revision: 0,
            name: format!("Paused matrix task for {runtime_id}"),
            prompt: "Synthetic reminder".into(),
            rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0".into(),
            time_zone: "UTC".into(),
            status: ScheduledTaskStatus::Paused,
            target: ScheduledTarget::NewConversation {
                runtime_id: runtime_id.to_owned(),
                working_directories: Vec::new(),
                worktree: false,
            },
            model: None,
            effort: None,
            permission_mode: None,
            notify_only_failures: false,
            next_run_at_unix_ms: None,
            source: None,
            issue: None,
        };
        let result = execute(ScheduledTasksOperation::Save { task });
        match (runtime_id, result) {
            ("unknown-scheduled-agent", Err(error)) => assert!(error.message.contains(runtime_id)),
            ("cohub-1#claude@rt-old", Err(error)) => {
                assert_eq!(error.code, "cohub_registration_mismatch")
            }
            ("cohub-1" | "cohub-1#claude@rt-9", Ok(Response::ManageScheduledTasks(state))) => {
                assert!(
                    state
                        .tasks
                        .iter()
                        .any(|task| task.target.runtime_id() == runtime_id
                            && task.status == ScheduledTaskStatus::Paused)
                );
            }
            (_, Err(error)) => panic!("{runtime_id}: {error}"),
            (_, Ok(_)) => panic!("unexpected scheduled task result for {runtime_id}"),
        }
    }
    let Response::ManageScheduledTasks(state) = execute(ScheduledTasksOperation::List).unwrap()
    else {
        panic!("expected the saved tasks");
    };
    assert_eq!(state.tasks.len(), 2);
    assert!(state.runs.is_empty());
}
