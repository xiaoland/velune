use super::*;

#[test]
fn cohub_agent_composer_choices_use_the_public_runtime_identity() {
    let root = TempRoot::new("cohub-agent-composer-choices");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-agent-choices".into());
    let execute = |command| app.execute(view.clone(), command);
    let agent = imported_cohub_agent(&root, &app, &view);
    assert_eq!(agent.type_id, crate::config::RuntimeKind::Cohub);
    let choices = crate::config::RuntimeComposerChoices {
        runtime_id: agent.id.clone(),
        runtime_type: agent.type_id,
        last_chosen: crate::config::TurnChoice {
            permission_mode: Some("default".into()),
            ..Default::default()
        },
    };
    execute(Command::SetRuntimeComposerChoices {
        choices: choices.clone(),
    })
    .unwrap();
    let Err(error) = execute(Command::SetRuntimeComposerChoices {
        choices: crate::config::RuntimeComposerChoices {
            runtime_type: crate::config::RuntimeKind::ClaudeCode,
            last_chosen: Default::default(),
            ..choices.clone()
        },
    }) else {
        panic!("Cohub agent accepted the Claude Code runtime type");
    };
    assert_eq!(error.class(), FailureClass::Stale);
    assert!(error.message.contains("运行时类型已改变"));

    app.close(false).unwrap();
    let Response::ReadComposerChoices(saved) = open_cohub_agent_fixture(&root)
        .execute(view, Command::ReadComposerChoices)
        .unwrap()
    else {
        panic!("composer choices response");
    };
    assert_eq!(saved.runtimes, vec![choices]);
}

#[test]
fn cohub_agent_can_be_selected_until_disabled() {
    let root = TempRoot::new("cohub-agent-selection");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-agent-selection".into());
    let execute = |command| app.execute(view.clone(), command);
    let mut agent = imported_cohub_agent(&root, &app, &view);
    let select = || Command::SelectRuntime {
        id: agent.id.clone(),
    };
    let Response::SelectRuntime(selected) = execute(select()).unwrap() else {
        panic!("runtime selection response");
    };
    assert_eq!(
        selected.selected_runtime_instance_id.as_deref(),
        Some(agent.id.as_str())
    );

    execute(Command::UpsertRuntime {
        runtime: agent.clone(),
    })
    .unwrap();
    let Response::ReadConfiguration(configuration) = execute(Command::ReadConfiguration).unwrap()
    else {
        panic!("configuration response");
    };
    assert_eq!(
        configuration.selected_runtime_instance_id,
        Some(agent.id.clone())
    );

    agent.enabled = false;
    execute(Command::UpsertRuntime {
        runtime: agent.clone(),
    })
    .unwrap();
    let Response::ReadConfiguration(configuration) = execute(Command::ReadConfiguration).unwrap()
    else {
        panic!("configuration response");
    };
    assert_eq!(configuration.selected_runtime_instance_id, None);
    let Err(error) = execute(Command::SelectRuntime { id: agent.id }) else {
        panic!("disabled Cohub agent was selectable");
    };
    assert!(error.message.contains("已停用"));
}

#[test]
fn cohub_agent_handoff_preflight_does_not_require_a_portable_summary() {
    let root = TempRoot::new("cohub-agent-handoff-preflight");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-agent-handoff-preflight".into());
    let agent = imported_cohub_agent(&root, &app, &view);
    for address in [
        "cohub-1",
        &agent.id,
        "unknown-fixture-agent",
        "cohub-1#claude@rt-old",
    ] {
        for (source, target) in [(address, agent.id.as_str()), ("cohub-1", address)] {
            let result = app.execute(
                view.clone(),
                Command::ReadHandoffRequirements {
                    source_runtime_id: source.into(),
                    conversation_id: "cohub-1:space/session".into(),
                    target_runtime_id: target.into(),
                    request_id: None,
                },
            );
            match (address, result) {
                (
                    "unknown-fixture-agent" | "cohub-1#claude@rt-old",
                    Ok(Response::ReadHandoffRequirements(
                        velune_application_api::HandoffRequirements::Failed { code, detail },
                    )),
                ) => {
                    assert_eq!(code, "requirements_unavailable");
                    if address.ends_with("@rt-old") {
                        assert!(
                            detail.contains("所选注册号：rt-old") && detail.ends_with("rt-9）"),
                            "{detail}"
                        );
                    } else {
                        assert!(
                            detail.ends_with("（代理地址：unknown-fixture-agent）"),
                            "{detail}"
                        );
                    }
                }
                (
                    "cohub-1" | "cohub-1#claude@rt-9",
                    Ok(Response::ReadHandoffRequirements(
                        velune_application_api::HandoffRequirements::Ready,
                    )),
                ) => {}
                (_, Err(error)) => panic!("{source} to {target}: {error}"),
                _ => panic!("{source} to {target}: wrong handoff outcome"),
            }
        }
    }
}

#[test]
fn portable_handoff_commands_distinguish_invalid_addresses_from_expired_work() {
    let root = TempRoot::new("cohub-address-portable-handoff");
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-handoff-addresses".into());
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    let thread = || "cohub-1:space/session".to_owned();
    execute(Command::OpenConversation {
        runtime_id: "cohub-1".into(),
        conversation_id: thread(),
    })
    .unwrap();
    let turn = || crate::ComposedTurn {
        ignore_daily_limit: false,
        text: "Synthetic handoff".into(),
        effort: None,
        permission_mode: None,
        attachments: Vec::new(),
    };
    for address in [
        "cohub-1",
        &agent.id,
        "unknown-handoff-agent",
        "cohub-1#claude@rt-old",
    ] {
        for (source, target) in [(address, agent.id.as_str()), ("cohub-1", address)] {
            let src = || source.to_owned();
            let dst = || target.to_owned();
            for (command, expected) in [
                (
                    Command::BeginHandoffSummary {
                        source_runtime_id: src(),
                        conversation_id: thread(),
                        target_runtime_id: dst(),
                        summary_model: None,
                        effort: None,
                    },
                    "接续预检已过期或来源已改变",
                ),
                (
                    Command::QueueHandoffSummary {
                        submission_id: None,
                        source_runtime_id: src(),
                        conversation_id: thread(),
                        target_runtime_id: dst(),
                        selection: None,
                        turn: turn(),
                        summary_model: None,
                        effort: None,
                    },
                    "接续预检已过期或来源已改变",
                ),
                (
                    Command::SendPreparedHandoff {
                        source_runtime_id: src(),
                        conversation_id: thread(),
                        target_runtime_id: dst(),
                        selection: None,
                        turn: turn(),
                        prepared_token: "expired-token".into(),
                    },
                    "摘要凭据已过期或与当前来源、目标不匹配",
                ),
                (
                    Command::RetryQueuedHandoffSummary {
                        source_runtime_id: src(),
                        conversation_id: thread(),
                        queued_message_id: "expired-queue-item".into(),
                        summary_model: None,
                        effort: None,
                    },
                    "此消息不再需要摘要",
                ),
            ] {
                let kind = command.kind();
                let supplied =
                    if kind == velune_application_api::CommandKind::RetryQueuedHandoffSummary {
                        source
                    } else {
                        address
                    };
                let Err(error) = execute(command) else {
                    panic!("{kind:?} unexpectedly used {source} -> {target}");
                };
                match supplied {
                    "unknown-handoff-agent" => assert!(
                        error
                            .message
                            .ends_with("（代理地址：unknown-handoff-agent）"),
                        "{kind:?}: {error}"
                    ),
                    "cohub-1#claude@rt-old" => assert_eq!(
                        error.code, "cohub_registration_mismatch",
                        "{kind:?}: {error}"
                    ),
                    _ => assert!(
                        error.message.contains(expected),
                        "{kind:?} {source} -> {target}: {error}"
                    ),
                }
            }
        }
    }
}

#[test]
fn cohub_agent_reports_unsupported_operations_at_the_client_boundary() {
    let root = TempRoot::new("cohub-agent-unsupported");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-agent-unsupported".into());
    let execute = |command| app.execute(view.clone(), command);
    let agent = imported_cohub_agent(&root, &app, &view);
    let runtime_id = || agent.id.clone();
    let Response::SaveResourceTemplate(saved) = execute(Command::SaveResourceTemplate {
        template: crate::ResourceTemplate {
            origin: None,
            id: String::new(),
            name: "Test Instructions".into(),
            content: crate::ResourceTemplateContent::Instructions {
                body: "Test".into(),
            },
        },
    })
    .unwrap() else {
        panic!("resource template response");
    };
    for command in [
        Command::ReadRuntimeExecution {
            runtime_id: runtime_id(),
        },
        Command::ReadRuntimeHomeDirectory {
            runtime_id: runtime_id(),
        },
        Command::ReadAcpLaunch {
            runtime_id: runtime_id(),
        },
        Command::ReadReasoningEfforts {
            runtime_id: runtime_id(),
            model_record_key: "managed-model".into(),
        },
        Command::CompleteAgentFiles {
            runtime_id: runtime_id(),
            conversation_id: None,
            directory: Some("/synthetic".into()),
        },
        Command::InspectRuntimeAuthentication {
            runtime_id: runtime_id(),
        },
        Command::StartRuntimeAuthentication {
            runtime_id: runtime_id(),
        },
        Command::PollRuntimeAuthentication {
            runtime_id: runtime_id(),
        },
        Command::CancelRuntimeAuthentication {
            runtime_id: runtime_id(),
        },
        Command::LogoutRuntimeAuthentication {
            runtime_id: runtime_id(),
        },
        Command::PreviewProviderImport {
            gateway_id: "default".into(),
            runtime_id: runtime_id(),
        },
        Command::ApplyProviderImport {
            gateway_id: "default".into(),
            runtime_id: runtime_id(),
            preview_token: "unused".into(),
            selections: Vec::new(),
            replace_existing: false,
        },
        Command::ResolveAgentUri {
            uri: "agents://claude".into(),
            runtime_id: Some(runtime_id()),
        },
        Command::UpsertRuntimeWithExecution {
            runtime: agent.clone(),
            execution: Default::default(),
        },
        Command::SetConversationBrowserPreferences {
            preferences: crate::config::ConversationBrowserPreferences {
                runtime_id: Some(runtime_id()),
                ..Default::default()
            },
        },
        Command::ReadResourceNativeImport {
            runtime_id: runtime_id(),
            template_id: saved.summary.id.clone(),
        },
        Command::ResolveResourceBinding {
            runtime_id: runtime_id(),
            template_id: saved.summary.id,
            resolution: crate::ResourceBindingResolution::Unmanage,
        },
    ] {
        let kind = command.kind();
        let Err(error) = execute(command) else {
            panic!("{kind:?} unexpectedly accepted the Cohub agent");
        };
        assert_eq!(
            error.class(),
            FailureClass::Unsupported,
            "{kind:?}: {error}"
        );
        assert_eq!(
            error.message,
            format!(
                "代理「{}」由 Cohub 管理，此操作需要 Velune 配置的运行时（实例 ID：cohub-1，注册号：rt-9）",
                agent.name
            )
        );
    }
}

#[test]
fn native_capability_commands_distinguish_the_four_address_classes() {
    let root = TempRoot::new("cohub-native-address-matrix");
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-configuration-addresses".into());
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let execute = |command| app.execute(view.clone(), command);
    const ACCOUNT: &str = "cohub-1";
    const CURRENT: &str = "cohub-1#claude@rt-9";
    const UNKNOWN: &str = "unknown-fixture-agent";
    const OLD: &str = "cohub-1#claude@rt-old";
    assert_eq!(agent.id, CURRENT);
    let native = "fixture-native-agent";
    execute(Command::UpsertRuntime {
        runtime: crate::config::RuntimeInstance {
            id: native.into(),
            name: "Native fixture".into(),
            enabled: true,
            type_id: velune_conversation::RuntimeKind::Pi,
            gateway_id: "default".into(),
            settings: std::collections::BTreeMap::from([
                ("binary".into(), "/synthetic/pi".into()),
                ("nodeBinary".into(), "/synthetic/node".into()),
                (
                    "agentDir".into(),
                    root.dir("native").to_string_lossy().into_owned(),
                ),
            ]),
        },
    })
    .unwrap();
    let login_unavailable = "此运行时不支持应用内账号登录";
    for (address, configured) in [
        (ACCOUNT, true),
        (CURRENT, false),
        (UNKNOWN, false),
        (OLD, false),
    ] {
        let id = || address.to_owned();
        let auth = || if configured { native.to_owned() } else { id() };
        for (command, configured_error) in [
            (
                Command::ReadAcpLaunch { runtime_id: id() },
                Some("此实例不是通用 ACP 运行时"),
            ),
            (
                Command::ReadAcpRuntimeInfo { runtime_id: id() },
                Some("此实例不是通用 ACP 运行时"),
            ),
            (
                Command::OpenSideChat {
                    runtime_id: id(),
                    conversation_id: "cohub-1:space/session".into(),
                    selection: None,
                    effort: None,
                    permission_mode: None,
                },
                Some("此运行时不提供侧聊"),
            ),
            (
                Command::ReadReasoningEfforts {
                    runtime_id: id(),
                    model_record_key: "missing-fixture-model".into(),
                },
                Some("所选会话模型已不存在"),
            ),
            (
                Command::CompleteAgentFiles {
                    runtime_id: id(),
                    conversation_id: None,
                    directory: None,
                },
                None,
            ),
            (
                Command::SetRuntimeModelAutoCompaction {
                    runtime_id: id(),
                    model: crate::ModelSelection::Native {
                        provider_id: None,
                        model_id: "fixture-model".into(),
                    },
                    setting: None,
                },
                None,
            ),
            (
                Command::ResolveAgentUri {
                    runtime_id: Some(id()),
                    uri: "agents://claude".into(),
                },
                Some("当前设备没有匹配且已启用的代理"),
            ),
            (
                Command::PreviewProviderImport {
                    runtime_id: id(),
                    gateway_id: "default".into(),
                },
                Some("所选代理不支持提供商导入"),
            ),
            (
                Command::ApplyProviderImport {
                    runtime_id: id(),
                    gateway_id: "default".into(),
                    preview_token: "unused".into(),
                    selections: Vec::new(),
                    replace_existing: false,
                },
                Some("所选代理不支持提供商导入"),
            ),
            (
                Command::InspectRuntimeAuthentication { runtime_id: auth() },
                Some(login_unavailable),
            ),
            (
                Command::StartRuntimeAuthentication { runtime_id: auth() },
                Some(login_unavailable),
            ),
            (
                Command::PollRuntimeAuthentication { runtime_id: auth() },
                Some(login_unavailable),
            ),
            (
                Command::CancelRuntimeAuthentication { runtime_id: auth() },
                Some(login_unavailable),
            ),
            (
                Command::LogoutRuntimeAuthentication { runtime_id: auth() },
                Some(login_unavailable),
            ),
        ] {
            let kind = command.kind();
            let result = execute(command);
            match (address, result) {
                (ACCOUNT, Ok(Response::CompleteAgentFiles(files))) => assert!(files.is_empty()),
                (ACCOUNT, Ok(Response::SetRuntimeModelAutoCompaction(update))) => {
                    assert!(
                        update
                            .runtime_instances
                            .iter()
                            .any(|runtime| runtime.id == ACCOUNT)
                    );
                }
                (ACCOUNT, Err(error)) => assert!(
                    configured_error.is_some_and(|message| error.message.contains(message)),
                    "{kind:?} with a configured instance: {error}",
                ),
                (CURRENT, Err(error)) => {
                    assert_eq!(
                        error.class(),
                        crate::FailureClass::Unsupported,
                        "{kind:?}: {error}"
                    );
                    let (body, details) = error.message.split_once("（实例 ID：").unwrap();
                    assert!(
                        body.contains(&agent.name) && !body.contains(ACCOUNT),
                        "{kind:?}: {error}"
                    );
                    assert_eq!(details, "cohub-1，注册号：rt-9）");
                }
                (UNKNOWN, Err(error)) => assert!(
                    error
                        .message
                        .ends_with("（代理地址：unknown-fixture-agent）"),
                    "{kind:?}: {error}"
                ),
                (OLD, Err(error)) => {
                    assert_eq!(
                        error.code, "cohub_registration_mismatch",
                        "{kind:?}: {error}"
                    );
                    assert!(
                        error.message.contains("所选注册号：rt-old")
                            && error.message.ends_with("rt-9）"),
                        "{kind:?}: {error}"
                    );
                }
                (_, Err(error)) => panic!("{kind:?} {address}: {error}"),
                (_, Ok(_)) => panic!("{kind:?} {address}: unexpected response"),
            }
        }
    }
}
