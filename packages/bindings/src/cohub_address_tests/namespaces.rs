use super::*;

#[test]
fn addressed_bindings_preserve_namespaces_and_the_failure_details() {
    let root = TempRoot::new("cohub-address-bindings");
    root.write("synthetic-host-note.txt", b"isolated host file");
    let app = addressed_app(&root);
    let native = "fixture-native-agent";
    app.upsert_runtime(serde_json::from_value(serde_json::json!({
        "id": native, "name": "Native fixture", "enabled": true, "typeId": "pi-1.0",
        "gatewayId": "default", "settings": { "binary": "/synthetic/pi", "nodeBinary": "/synthetic/node",
        "agentDir": root.dir("native") },
    })).unwrap()).unwrap();
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        check_composer(&app, address);
        check_conversation_reads(&app, address);
        check_turn_controls(&app, address);
        check_settled_controls(&app, address);
        check_watch_bindings(&app, address);
        check_handoff_bindings(&app, address);
        check_history_delivery_bindings(&app, address, &root);
        check_authentication(&app, address, native);
    }
    check_environment_bindings(&app, &root);
    check_resource_bindings(&app, &root);
    check_scheduled_bindings(&app);
    check_management_bindings(&app, &root);
    check_draft_environment_bindings(&app);
    app.shutdown().unwrap();
}

fn check_composer(app: &VeluneApplication, address: &str) {
    let runtime_type = RuntimeKind::Cohub;
    let id = || address.to_owned();
    check(
        "runtime_execution",
        address,
        app.runtime_execution(id()),
        |_| {},
        true,
    );
    check(
        "runtime_home_directory",
        address,
        app.runtime_home_directory(id()),
        |_| {},
        true,
    );
    check(
        "select_runtime",
        address,
        app.select_runtime(id()),
        |snapshot| {
            assert_eq!(
                snapshot.selected_runtime_instance_id.as_deref(),
                Some(address)
            )
        },
        false,
    );
    check(
        "set_runtime_composer_choices",
        address,
        app.set_runtime_composer_choices(RuntimeComposerChoices {
            runtime_id: id(),
            runtime_type,
            last_chosen: TurnChoice {
                permission_mode: Some("default".into()),
                ..Default::default()
            },
        }),
        |_| {
            assert!(
                app.composer_choices()
                    .unwrap()
                    .runtimes
                    .iter()
                    .any(|choice| choice.runtime_id == address)
            )
        },
        false,
    );
    let request = || ComposerTargetRequest {
        runtime_id: id(),
        conversation_id: Some("draft:binding-matrix".into()),
    };
    check(
        "read_composer_target_basis",
        address,
        app.read_composer_target_basis(request(), Default::default()),
        |basis| assert_eq!(basis.input.runtime_id, address),
        false,
    );
    check(
        "prepare_composer_target",
        address,
        app.prepare_composer_target(request(), None),
        |prepared| assert_eq!(prepared.basis.runtime_id, address),
        false,
    );
    let owner_id = app.composer_owner_id().unwrap();
    let draft = format!("draft:binding-explicit-{address}");
    let context = ComposerContextKey::Conversation {
        owner_id: owner_id.clone(),
        conversation_id: draft.clone(),
    };
    let choices = ComposerTargetChoices {
        runtime_id: Some(id()),
        runtime_owner_id: Some(owner_id),
        choice_edited: true,
        ..Default::default()
    };
    let update = app
        .manage_composer_inputs(ComposerInputOperation::EnsureTarget {
            context: context.clone(),
            seed: choices,
        })
        .unwrap();
    let target = update
        .state
        .unwrap()
        .targets
        .into_iter()
        .find(|target| target.context == context)
        .unwrap();
    assert_eq!(target.choices.runtime_id.as_deref(), Some(address));
    check(
        "prepare_observed_composer_target",
        address,
        app.prepare_observed_composer_target(
            ComposerTargetRequest {
                runtime_id: id(),
                conversation_id: Some(draft.clone()),
            },
            target,
            None,
        ),
        |prepared| assert_eq!(prepared.basis.runtime_id, address),
        false,
    );
    app.set_next_turn_intent(NextTurnIntent {
        conversation_id: draft.clone(),
        runtime_id: Some(id()),
        choices: Vec::new(),
    })
    .unwrap();
    assert!(
        app.composer_choices()
            .unwrap()
            .conversations
            .iter()
            .any(|intent| {
                intent.conversation_id == draft && intent.runtime_id.as_deref() == Some(address)
            })
    );
}
fn check_conversation_reads(app: &VeluneApplication, address: &str) {
    let id = || address.to_owned();
    let thread = || CONVERSATION.to_owned();
    let conversation = |snapshot: DeliveredSnapshot| {
        assert_eq!(snapshot.conversation.id, CONVERSATION);
        assert_eq!(snapshot.conversation.runtime_id, ACCOUNT);
    };
    check(
        "complete_agent_files",
        address,
        app.complete_agent_files(id(), None, None),
        |files| assert!(files.is_empty()),
        true,
    );
    check(
        "set_runtime_model_auto_compaction",
        address,
        app.set_runtime_model_auto_compaction(
            id(),
            ModelSelection::Native {
                provider_id: None,
                model_id: "matrix-model".into(),
            },
            None,
        ),
        |update| {
            assert!(
                update
                    .runtime_instances
                    .iter()
                    .any(|item| item.id == ACCOUNT)
            )
        },
        true,
    );
    check(
        "runtime_models",
        address,
        app.runtime_model_observation(id(), None, None, None, Default::default()),
        |models| assert_eq!(models.retained_models().unwrap()[0].name, "Matrix model"),
        false,
    );
    check(
        "runtime_models_for",
        address,
        app.runtime_model_observation(id(), Some(thread()), None, None, Default::default()),
        |models| assert_eq!(models.retained_models().unwrap()[0].name, "Matrix model"),
        false,
    );
    check(
        "open_conversation",
        address,
        app.open_conversation(id(), thread()),
        |result| conversation(result.snapshot.unwrap()),
        false,
    );
    check(
        "read_conversation",
        address,
        app.read_conversation(id(), thread()),
        |result| conversation(result.snapshot.unwrap()),
        false,
    );
    check(
        "snapshot",
        address,
        app.snapshot(id(), thread()),
        |result| conversation(result.snapshot.unwrap()),
        false,
    );
    check(
        "snapshot_update",
        address,
        app.snapshot_update(
            id(),
            thread(),
            TranscriptCursor {
                generation: 0,
                sequence: 0,
            },
        ),
        |update| {
            let SnapshotUpdate::Changed { snapshot } = update else {
                panic!("expected a fresh transcript");
            };
            conversation(snapshot);
        },
        false,
    );
    check(
        "read_conversation_history_page",
        address,
        app.read_conversation_history_page(id(), thread(), None),
        |page| conversation(page.unwrap().snapshot),
        false,
    );
    check(
        "read_conversation_transcript_window",
        address,
        app.read_conversation_transcript_window(id(), thread(), None),
        |page| conversation(page.unwrap().snapshot),
        false,
    );
    check(
        "message_payloads",
        address,
        app.message_payloads(id(), thread(), vec!["cohub-user:address-fixture".into()]),
        |messages| assert_eq!(messages[0].id, "cohub-user:address-fixture"),
        false,
    );
    check(
        "read_conversation_history_payloads",
        address,
        app.read_conversation_history_payloads(id(), thread(), Vec::new()),
        |messages| assert!(messages.is_empty()),
        false,
    );
    check(
        "organize_conversations",
        address,
        app.organize_conversations(
            vec![ConversationReference {
                runtime_id: id(),
                conversation_id: thread(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            ConversationOrganizationChange::Pin,
        ),
        |receipt| {
            assert!(matches!(
                receipt.items[0].status,
                velune_application_api::OrganizationItemStatus::Applied { .. }
            ));
            assert!(
                receipt
                    .listing
                    .into_snapshot()
                    .unwrap()
                    .conversations
                    .iter()
                    .any(|item| { item.conversation.id == CONVERSATION && item.pinned })
            )
        },
        false,
    );
    check(
        "background_tasks",
        address,
        app.background_tasks(id(), thread(), true),
        |tasks| assert!(!tasks.live && tasks.tasks.is_empty()),
        false,
    );
    check(
        "export_conversation_trajectory",
        address,
        app.export_conversation_trajectory(
            id(),
            thread(),
            TrajectoryExportOptions {
                include_reasoning: false,
                max_tool_output_chars: 600,
                max_total_chars: 32_000,
                redact_paths: true,
            },
        ),
        |export| {
            assert!(export.json.contains("Address matrix input"));
            assert!(export.record_count > 0);
        },
        false,
    );
    check(
        "composer_quota",
        address,
        app.composer_quota(
            ComposerQuotaContext {
                runtime_id: id(),
                selection: None,
                conversation_id: None,
            },
            false,
        ),
        |entries| assert!(entries.is_empty()),
        false,
    );
}
fn check_turn_controls(app: &VeluneApplication, address: &str) {
    let id = || address.to_owned();
    let thread = || CONVERSATION.to_owned();
    let requirements = app
        .read_handoff_requirements(id(), thread(), CURRENT.into(), None)
        .unwrap();
    match (address, requirements) {
        (ACCOUNT | CURRENT, HandoffRequirements::Ready) => {}
        (UNKNOWN | OLD, HandoffRequirements::Failed { code, detail }) => {
            assert_eq!(code, "requirements_unavailable");
            if address == OLD {
                assert!(
                    detail.contains("所选注册号：rt-old") && detail.ends_with("rt-9）"),
                    "{detail}"
                );
            } else {
                assert!(
                    detail.ends_with("（代理地址：unknown-binding-agent）"),
                    "{detail}"
                );
            }
        }
        _ => panic!("read_handoff_requirements: wrong outcome for {address}"),
    }
    check_source_issue(
        "background_task_output",
        address,
        app.background_task_output(id(), thread(), "fixture-task".into(), None),
        "此历史任务没有可用的输出读取连接",
    );
    check_source_issue(
        "stop_background_task",
        address,
        app.stop_background_task(id(), thread(), "fixture-task".into()),
        "此历史任务不能独立停止",
    );
    check_source_issue(
        "stop_sub_agents",
        address,
        app.stop_sub_agents(id(), thread()),
        "当前没有可停止的后台工作",
    );
    check_source_issue(
        "compact_conversation",
        address,
        app.compact_conversation(id(), thread(), None),
        "当前会话不能压缩上下文",
    );
    check_source_issue(
        "set_conversation_handoff",
        address,
        app.set_conversation_handoff(id(), thread(), true),
        "Cohub 云端会话支持多端同时使用，无需交还控制权",
    );
    check_source_issue(
        "working_branch",
        address,
        app.working_branch(id(), thread()),
        "Cohub 当前未提供此操作",
    );
    check_source_issue(
        "working_changes",
        address,
        app.working_changes(id(), thread()),
        "Cohub 当前未提供此操作",
    );
    check_source_issue(
        "file_diff",
        address,
        app.file_diff(id(), thread(), "folder/example.txt".into()),
        "Cohub 当前未提供此操作",
    );
    check_source_issue(
        "file_diff_context",
        address,
        app.file_diff_context(
            id(),
            thread(),
            "folder/example.txt".into(),
            DiffContextRange {
                base_revision: "fixture-base".into(),
                old_start: 1,
                count: 3,
            },
        ),
        "Cohub 当前未提供此操作",
    );
    check_source_issue(
        "acp_session_config",
        address,
        app.acp_session_config(id(), thread()),
        "当前会话不是通用 ACP",
    );
    check_source_issue(
        "set_acp_session_config",
        address,
        app.set_acp_session_config(
            id(),
            thread(),
            "fixture-option".into(),
            AcpConfigValue::Select("fixture-value".into()),
        ),
        "当前会话不是通用 ACP",
    );
}
fn check_authentication(app: &VeluneApplication, address: &str, native: &str) {
    let id = || address.to_owned();
    let thread = || CONVERSATION.to_owned();
    let auth = || {
        if address == ACCOUNT {
            native.into()
        } else {
            id()
        }
    };
    let login_unavailable = "此运行时不支持应用内账号登录";
    check_capability_issue(
        "acp_launch",
        address,
        app.acp_launch(id()),
        "此实例不是通用 ACP 运行时",
    );
    check_capability_issue(
        "acp_runtime_info",
        address,
        app.acp_runtime_info(id()),
        "此实例不是通用 ACP 运行时",
    );
    check_capability_issue(
        "open_side_chat",
        address,
        app.open_side_chat(id(), thread(), None, None, None),
        "此运行时不提供侧聊",
    );
    check_capability_issue(
        "reasoning_efforts",
        address,
        app.reasoning_efforts(id(), "missing-fixture-model".into()),
        "所选会话模型已不存在",
    );
    check_capability_issue(
        "resolve_agent_uri",
        address,
        app.resolve_agent_uri("agents://claude".into(), Some(id())),
        "当前设备没有匹配且已启用的代理",
    );
    check_capability_issue(
        "preview_provider_import",
        address,
        app.preview_provider_import("default".into(), id()),
        "所选代理不支持提供商导入",
    );
    check_capability_issue(
        "apply_provider_import",
        address,
        app.apply_provider_import("default".into(), id(), "unused".into(), Vec::new(), false),
        "所选代理不支持提供商导入",
    );
    check_capability_issue(
        "inspect_runtime_authentication",
        address,
        app.inspect_runtime_authentication(auth()),
        login_unavailable,
    );
    check_capability_issue(
        "start_runtime_authentication",
        address,
        app.start_runtime_authentication(auth()),
        login_unavailable,
    );
    check_capability_issue(
        "poll_runtime_authentication",
        address,
        app.poll_runtime_authentication(auth()),
        login_unavailable,
    );
    check_capability_issue(
        "cancel_runtime_authentication",
        address,
        app.cancel_runtime_authentication(auth()),
        login_unavailable,
    );
    check_capability_issue(
        "logout_runtime_authentication",
        address,
        app.logout_runtime_authentication(auth()),
        login_unavailable,
    );
}
