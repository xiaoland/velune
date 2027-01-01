use super::*;

fn check_environment<T>(
    operation: &str,
    address: &str,
    result: Result<T, BindingError>,
    configured: impl FnOnce(Result<T, BindingError>),
) {
    if address == "local" {
        configured(result);
        return;
    }
    let Err(BindingError::Diagnostic { detail, .. }) = result else {
        panic!("{operation}: missing environment diagnostic for {address}");
    };
    if address == UNKNOWN {
        assert!(
            detail.ends_with(&format!("「{UNKNOWN}」")),
            "{operation}: {detail}"
        );
    } else {
        assert_eq!(
            detail, "此运行环境或代理由 Cohub 提供，不能在 Velune 中修改",
            "{operation}"
        );
    }
}

pub(super) fn configured_environment_issue<T>(result: Result<T, BindingError>, expected: &str) {
    let Err(BindingError::Diagnostic { detail, .. }) = result else {
        panic!("missing configured environment diagnostic: {expected}");
    };
    assert_eq!(detail, expected);
}

pub(super) fn check_environment_bindings(app: &VeluneApplication, root: &TempRoot) {
    let cwd = root.dir("workspace").to_string_lossy().into_owned();
    let provision = || WorkspaceProvisionRequest::HostMount {
        name: Some("Matrix workspace".into()),
        host_paths: vec![cwd.clone()],
        existing_workspace_id: None,
    };
    let workspace = app
        .upsert_workspace(LogicalWorkspaceInput {
            id: None,
            name: "Matrix workspace".into(),
            description: None,
            default_branch: None,
            repository_url: None,
        })
        .unwrap();
    let unsupported = "运行环境不支持此工作区操作";
    for address in ["local", CURRENT, UNKNOWN, OLD] {
        let id = || address.into();
        check_environment(
            "read_agent_runtime",
            address,
            app.read_agent_runtime(id()),
            |value| assert_eq!(value.unwrap().runtime.id, address),
        );
        check_environment(
            "probe_agent_runtime",
            address,
            app.probe_agent_runtime(id()),
            |value| assert_eq!(value.unwrap().runtime_id, address),
        );
        check_environment(
            "list_runtime_workspaces",
            address,
            app.list_runtime_workspaces(id()),
            |value| assert_eq!(value.unwrap().runtime_id, address),
        );
        check_environment(
            "control_agent_runtime",
            address,
            app.control_agent_runtime(id(), RuntimeLifecycleAction::Start),
            |value| configured_environment_issue(value, "此运行环境未声明所需的生命周期能力"),
        );
        check_environment(
            "configure_agent_runtime",
            address,
            app.configure_agent_runtime(
                id(),
                RuntimeEnvironmentSettings {
                    timezone: Some("UTC".into()),
                    ..Default::default()
                },
            ),
            |value| {
                value.unwrap();
                assert_eq!(
                    app.read_agent_runtime(id())
                        .unwrap()
                        .runtime
                        .environment_settings
                        .timezone
                        .as_deref(),
                    Some("UTC")
                );
            },
        );
        check_environment(
            "delete_agent_runtime",
            address,
            app.delete_agent_runtime(id()),
            |value| configured_environment_issue(value, "内置 local 运行环境不能删除"),
        );
        check_environment(
            "set_agent_runtime_credential",
            address,
            app.set_agent_runtime_credential(id(), "synthetic-credential".into()),
            |value| configured_environment_issue(value, "此运行环境不使用 Bearer 凭据"),
        );
        check_environment(
            "clear_agent_runtime_credential",
            address,
            app.clear_agent_runtime_credential(id()),
            |value| configured_environment_issue(value, "此运行环境不使用 Bearer 凭据"),
        );
        check_environment(
            "run_runtime_command",
            address,
            app.run_runtime_command(WorkspaceCommandRequest {
                runtime_id: id(),
                workspace_id: None,
                runtime_path: Some(cwd.clone()),
                argv: vec!["/usr/bin/printf".into(), "workspace matrix".into()],
                environment: Default::default(),
                timeout_ms: Some(2000),
                stdin: None,
            }),
            |value| {
                let result = value.unwrap();
                assert_eq!(result.exit_code, 0);
                assert_eq!(result.runtime_id, address);
                assert_eq!(result.stdout, "workspace matrix");
            },
        );
        check_environment(
            "provision_runtime_workspace",
            address,
            app.provision_runtime_workspace(id(), provision()),
            |value| configured_environment_issue(value, unsupported),
        );
        check_environment(
            "remove_runtime_workspace",
            address,
            app.remove_runtime_workspace(id(), "matrix-bookmark".into()),
            |value| configured_environment_issue(value, unsupported),
        );
        check_environment(
            "refresh_runtime_workspace",
            address,
            app.refresh_runtime_workspace(id(), None),
            |value| configured_environment_issue(value, unsupported),
        );
        check_environment(
            "attach_workspace_projection",
            address,
            app.attach_workspace_projection(WorkspaceAttachment {
                workspace_id: workspace.id.clone(),
                runtime_id: id(),
                source: WorkspaceAttachmentSource::Provision {
                    request: provision(),
                },
                branch: None,
                read_only: false,
            }),
            |value| configured_environment_issue(value, unsupported),
        );
    }
}

pub(super) fn check_resource_bindings(app: &VeluneApplication, root: &TempRoot) {
    let runtime: RuntimeInstance = serde_json::from_value(serde_json::json!({
        "id": "resource-fixture", "name": "Resource fixture", "enabled": true, "typeId": "codex-0.166",
        "gatewayId": "default", "settings": { "binary": "/synthetic/codex", "nodeBinary": "/usr/bin/false", "agentDir": root.dir("codex") },
    })).unwrap();
    let path = root.join("codex/AGENTS.md");
    let original = "Synthetic instructions\n";
    std::fs::write(&path, original).unwrap();
    let resource_id = runtime.id.clone();
    app.upsert_runtime_with_execution(
        runtime,
        RuntimeExecution {
            home: RuntimeHome::Existing {
                path: root.join("codex").to_string_lossy().into_owned(),
            },
            ..Default::default()
        },
    )
    .unwrap();
    let kind = RuntimeResourceKind::UserInstructions;
    let instructions = "AGENTS.md";
    let imported = app
        .import_runtime_resource(resource_id.clone(), kind, instructions.into())
        .unwrap();
    assert!(
        matches!(imported.template.content, ResourceTemplateContent::Instructions { body } if body.trim() == original.trim())
    );
    let managed = app
        .adopt_runtime_resource(resource_id.clone(), kind, instructions.into())
        .unwrap();
    let template = || managed.summary.id.clone();
    let external = "Synthetic external revision\n";
    std::fs::write(&path, external).unwrap();
    assert_eq!(
        app.resource_drift(resource_id.clone(), template()).unwrap()[0].path,
        instructions
    );
    let native = app
        .resource_native_import(resource_id.clone(), template())
        .unwrap();
    assert!(
        matches!(native.template.content, ResourceTemplateContent::Instructions { body } if body.trim() == external.trim())
    );
    let apply = |id: &str| {
        app.apply_resource_template(
            template(),
            vec![TemplateApplyTarget {
                runtime_id: id.into(),
                overwrite: true,
            }],
        )
    };
    let reports = apply(&resource_id).unwrap();
    assert_eq!(reports[0].outcome, TemplateApplyOutcome::Update);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap().trim(),
        original.trim()
    );
    app.resolve_resource_binding(resource_id, template(), ResourceBindingResolution::Unmanage)
        .unwrap();
    for address in [CURRENT, UNKNOWN, OLD] {
        let id = || address.into();
        check(
            "import_runtime_resource",
            address,
            app.import_runtime_resource(id(), kind, instructions.into()),
            |_| unreachable!(),
            true,
        );
        check(
            "adopt_runtime_resource",
            address,
            app.adopt_runtime_resource(id(), kind, instructions.into()),
            |_| unreachable!(),
            true,
        );
        check(
            "resource_drift",
            address,
            app.resource_drift(id(), template()),
            |_| unreachable!(),
            true,
        );
        check(
            "resource_native_import",
            address,
            app.resource_native_import(id(), template()),
            |_| unreachable!(),
            true,
        );
        check(
            "resolve_resource_binding",
            address,
            app.resolve_resource_binding(id(), template(), ResourceBindingResolution::Unmanage),
            |_| unreachable!(),
            true,
        );
        let reports = apply(address).unwrap();
        let [report] = reports.as_slice() else {
            panic!("expected one resource report for {address}");
        };
        assert_eq!(report.runtime_id, address);
        let TemplateApplyOutcome::Failed { reason } = &report.outcome else {
            panic!("resource unexpectedly applied to {address}");
        };
        match address {
            CURRENT => assert!(
                reason.contains("Claude Code（Cohub Test Space）")
                    && reason.contains("需要 Velune 配置的运行时"),
                "{reason}"
            ),
            OLD => assert!(
                reason.contains("所选注册号：rt-old") && reason.ends_with("rt-9）"),
                "{reason}"
            ),
            UNKNOWN => assert!(
                reason.ends_with("（代理地址：unknown-binding-agent）"),
                "{reason}"
            ),
            _ => unreachable!(),
        }
    }
}

pub(super) fn check_scheduled_bindings(app: &VeluneApplication) {
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        check(
            "scheduled_tasks",
            address,
            app.scheduled_tasks(ScheduledTasksOperation::Save {
                task: ScheduledTask {
                    id: String::new(),
                    revision: 0,
                    name: format!("Matrix schedule {address}"),
                    prompt: "Synthetic prompt".into(),
                    rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0".into(),
                    time_zone: "UTC".into(),
                    status: ScheduledTaskStatus::Paused,
                    target: ScheduledTarget::NewConversation {
                        runtime_id: address.into(),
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
                },
            }),
            |state| {
                assert!(
                    state
                        .tasks
                        .iter()
                        .any(|task| task.target.runtime_id() == address
                            && task.status == ScheduledTaskStatus::Paused)
                );
                assert!(state.runs.is_empty());
            },
            false,
        );
    }
}

pub(super) fn check_management_bindings(app: &VeluneApplication, root: &TempRoot) {
    let mut expected = serde_json::json!({});
    let state = root.join("cohub-history-actions.json");
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        let title = format!("Matrix title for {address}");
        check(
            "rename_conversation",
            address,
            app.rename_conversation(address.into(), CONVERSATION.into(), title.clone()),
            |_| {
                expected["title"] = serde_json::json!(title);
            },
            false,
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&state).unwrap()).unwrap(),
            expected
        );
        check_source_issue(
            "delete_conversation",
            address,
            app.delete_conversation(address.into(), CONVERSATION.into()),
            "此运行时适配器尚未接入原生会话重命名与删除接口",
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(&state).unwrap()).unwrap(),
            expected
        );
    }
    let mut saved = None;
    for address in [ACCOUNT, UNKNOWN, CURRENT, OLD] {
        let result = app.set_conversation_browser_preferences(ConversationBrowserPreferences {
            runtime_id: Some(address.into()),
            ..Default::default()
        });
        if address == UNKNOWN {
            saved = Some(address);
            assert_eq!(
                result
                    .unwrap()
                    .conversation_browser_preferences
                    .runtime_id
                    .as_deref(),
                saved
            );
        } else {
            check(
                "set_conversation_browser_preferences",
                address,
                result,
                |configuration| {
                    saved = Some(address);
                    assert_eq!(
                        configuration
                            .conversation_browser_preferences
                            .runtime_id
                            .as_deref(),
                        saved
                    );
                },
                true,
            );
        }
        assert_eq!(
            app.list()
                .unwrap()
                .conversation_browser_preferences
                .runtime_id
                .as_deref(),
            saved
        );
    }
}

pub(super) fn check_draft_environment_bindings(app: &VeluneApplication) {
    use velune_test_support::cloudflare::{SANDBOX, TOKEN, Worker};
    let ssh = |id: &str| AgentRuntime {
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
    app.upsert_agent_runtime(ssh("ssh-fixture")).unwrap();
    for address in ["ssh-fixture", CURRENT, UNKNOWN, OLD] {
        let deploy = app.deploy_cloudflare_sandbox(CloudflareDeployRequest {
            worker_name: "invalid worker name".into(),
            sandbox_id: "fixture".into(),
            instance_type: "standard".into(),
            runtime_name: None,
            runtime_id: Some(address.into()),
        });
        let expected = match address {
            "ssh-fixture" => "运行环境 ID 已被占用",
            UNKNOWN => "Cloudflare Worker 名称无效",
            _ => "此运行环境或代理由 Cohub 提供，不能在 Velune 中修改",
        };
        configured_environment_issue(deploy, expected);
        let draft = app.probe_agent_runtime_draft(ssh(address));
        let draft_with_credential =
            app.probe_agent_runtime_draft_with_credential(ssh(address), None);
        let upsert = app.upsert_agent_runtime(ssh(address));
        if matches!(address, CURRENT | OLD) {
            configured_environment_issue(draft, expected);
            configured_environment_issue(draft_with_credential, expected);
            configured_environment_issue(upsert, expected);
        } else {
            let draft = draft.unwrap();
            assert_eq!(draft.runtime_id, address);
            assert_eq!(
                draft.health.capabilities,
                draft_with_credential.unwrap().capabilities
            );
            upsert.unwrap();
            assert_eq!(
                app.read_agent_runtime(address.into()).unwrap().runtime,
                ssh(address)
            );
        }
    }
    let worker = Worker::sandbox_list([true, false, false, false]);
    let cloudflare = "cloudflare-fixture";
    app.upsert_agent_runtime(AgentRuntime {
        id: cloudflare.into(),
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
    })
    .unwrap();
    app.set_agent_runtime_credential(cloudflare.into(), TOKEN.into())
        .unwrap();
    for address in [cloudflare, CURRENT, "unknown-cloudflare-environment", OLD] {
        let list = app
            .list_cloudflare_sandboxes(worker.endpoint.clone(), None, Some(address.into()))
            .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, SANDBOX);
    }
    worker.finish();
}
