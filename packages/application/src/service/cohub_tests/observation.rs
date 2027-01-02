use super::*;

#[test]
fn conversation_reads_and_organization_check_the_four_source_addresses() {
    let root = TempRoot::new("cohub-source-address-matrix");
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-conversation-sources".into());
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let conversation = "cohub-1:space/session";
    for address in [
        "cohub-1",
        &agent.id,
        "unknown-fixture-agent",
        "cohub-1#claude@rt-old",
    ] {
        let id = || address.to_owned();
        let thread = || conversation.to_owned();
        for command in [
            Command::OpenConversation {
                runtime_id: id(),
                conversation_id: thread(),
            },
            Command::ReadConversation {
                runtime_id: id(),
                conversation_id: thread(),
            },
            Command::ReadSnapshot {
                runtime_id: id(),
                conversation_id: thread(),
            },
            Command::ReadSnapshotUpdate {
                runtime_id: id(),
                conversation_id: thread(),
                since: crate::TranscriptCursor {
                    generation: 0,
                    sequence: 0,
                },
            },
            Command::ReadConversationHistoryPage {
                runtime_id: id(),
                conversation_id: thread(),
                before: None,
                retain: true,
            },
            Command::OrganizeConversations {
                conversations: vec![crate::ConversationReference {
                    runtime_id: id(),
                    conversation_id: thread(),
                    native_read_state: None,
                    displayed_activity_unix_ms: None,
                    displayed_content_version: None,
                }],
                change: crate::ConversationOrganizationChange::Pin,
            },
            Command::ReadBackgroundTasks {
                runtime_id: id(),
                conversation_id: thread(),
                manual: true,
            },
            Command::ExportConversationTrajectory {
                runtime_id: id(),
                conversation_id: thread(),
                options: velune_application_api::TrajectoryExportOptions {
                    include_reasoning: false,
                    max_tool_output_chars: 600,
                    max_total_chars: 32000,
                    redact_paths: true,
                },
            },
        ] {
            let kind = command.kind();
            let result = app.execute(view.clone(), command);
            if address == "unknown-fixture-agent" || address.ends_with("@rt-old") {
                let Err(error) = result else {
                    panic!("{kind:?} accepted {address}");
                };
                if address.ends_with("@rt-old") {
                    assert_eq!(
                        error.code, "cohub_registration_mismatch",
                        "{kind:?}: {error}"
                    );
                } else {
                    assert!(error.message.contains(address), "{kind:?}: {error}");
                }
                continue;
            }
            let snapshot = match result
                .unwrap_or_else(|error| panic!("{kind:?} {address}: {error}"))
            {
                Response::OpenConversation(result)
                | Response::ReadConversation(result)
                | Response::ReadSnapshot(result) => result.snapshot.expect("loaded Cohub session"),
                Response::ReadConversationHistoryPage(Some(page)) => page.snapshot,
                Response::ReadSnapshotUpdate(crate::SnapshotUpdate::Changed { snapshot }) => {
                    snapshot
                }
                Response::OrganizeConversations(configuration) => {
                    assert!(
                        configuration
                            .listing
                            .into_snapshot()
                            .unwrap()
                            .conversations
                            .iter()
                            .any(|item| item.conversation.id == conversation && item.pinned)
                    );
                    continue;
                }
                Response::ReadBackgroundTasks(tasks) => {
                    assert!(!tasks.live && tasks.tasks.is_empty());
                    continue;
                }
                Response::ExportConversationTrajectory(export) => {
                    assert!(export.json.contains("Address matrix input"));
                    assert!(export.record_count > 0);
                    continue;
                }
                _ => panic!("{kind:?} {address}: missing Cohub data"),
            };
            assert_eq!(snapshot.conversation.id, conversation);
            assert_eq!(snapshot.conversation.runtime_id, "cohub-1");
            assert_eq!(snapshot.message_ids, ["cohub-user:address-fixture"]);
        }
        for (command, idle_error) in [
            (
                Command::ReadBackgroundTaskOutput {
                    runtime_id: id(),
                    conversation_id: thread(),
                    task_id: "fixture-task".into(),
                    request_id: None,
                },
                "此历史任务没有可用的输出读取连接",
            ),
            (
                Command::StopBackgroundTask {
                    runtime_id: id(),
                    conversation_id: thread(),
                    task_id: "fixture-task".into(),
                },
                "此历史任务不能独立停止",
            ),
            (
                Command::StopSubAgents {
                    runtime_id: id(),
                    conversation_id: thread(),
                },
                "当前没有可停止的后台工作",
            ),
            (
                Command::CompactConversation {
                    runtime_id: id(),
                    conversation_id: thread(),
                    selection: None,
                },
                "当前会话不能压缩上下文",
            ),
            (
                Command::SetConversationHandoff {
                    runtime_id: id(),
                    conversation_id: thread(),
                    release: true,
                },
                "Cohub 云端会话支持多端同时使用，无需交还控制权",
            ),
            (
                Command::ReadWorkingBranch {
                    runtime_id: id(),
                    conversation_id: thread(),
                },
                "Cohub 当前未提供此操作",
            ),
            (
                Command::ReadWorkingChanges {
                    runtime_id: id(),
                    conversation_id: thread(),
                },
                "Cohub 当前未提供此操作",
            ),
            (
                Command::ReadFileDiff {
                    runtime_id: id(),
                    conversation_id: thread(),
                    path: "folder/example.txt".into(),
                    context: None,
                },
                "Cohub 当前未提供此操作",
            ),
            (
                Command::CancelObservedTurn {
                    runtime_id: id(),
                    conversation_id: thread(),
                    turn_id: "settled-turn".into(),
                },
                "指定的轮次已结束或无法停止",
            ),
            (
                Command::ReadAcpSessionConfig {
                    runtime_id: id(),
                    conversation_id: thread(),
                },
                "当前会话不是通用 ACP",
            ),
            (
                Command::SetAcpSessionConfig {
                    runtime_id: id(),
                    conversation_id: thread(),
                    config_id: "fixture-option".into(),
                    value: crate::AcpConfigValue::Select("fixture-value".into()),
                },
                "当前会话不是通用 ACP",
            ),
        ] {
            let kind = command.kind();
            let Err(error) = app.execute(view.clone(), command) else {
                panic!("{kind:?} accepted an inapplicable operation using {address}");
            };
            match address {
                "unknown-fixture-agent" => {
                    assert!(error.message.contains(address), "{kind:?}: {error}")
                }
                "cohub-1#claude@rt-old" => assert_eq!(
                    error.code, "cohub_registration_mismatch",
                    "{kind:?}: {error}"
                ),
                _ => assert!(
                    error.message.contains(idle_error),
                    "{kind:?} {address}: {error}"
                ),
            }
        }
    }
}

#[test]
fn change_feed_delivers_only_current_sources_without_replacing_watch_addresses() {
    let root = TempRoot::new("cohub-address-watch-matrix");
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-watch-addresses".into());
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let conversation = "cohub-1:space/session";
    for address in [
        "cohub-1",
        &agent.id,
        "unknown-watch-address",
        "cohub-1#claude@rt-old",
    ] {
        let response = app
            .execute(
                view.clone(),
                Command::AwaitChanges {
                    list: None,
                    composer: None,
                    topics: Vec::new(),
                    wait_ms: 500,
                    conversations: vec![velune_application_api::ConversationWatch {
                        observation_cursor: 0,
                        runtime_id: address.into(),
                        conversation_id: conversation.into(),
                        since: crate::TranscriptCursor {
                            generation: 0,
                            sequence: 0,
                        },
                    }],
                },
            )
            .unwrap();
        let Response::AwaitChanges(notice) = response else {
            panic!("expected a change notice");
        };
        if address == "cohub-1" || address == agent.id {
            let [change] = notice.conversations.as_slice() else {
                panic!("missing change for {address}");
            };
            assert_eq!(change.runtime_id, address);
            assert_eq!(change.conversation_id, conversation);
            let crate::SnapshotUpdate::Changed { snapshot } = &change.update else {
                panic!("expected fresh history for {address}");
            };
            assert_eq!(snapshot.conversation.runtime_id, "cohub-1");
            assert_eq!(snapshot.message_ids, ["cohub-user:address-fixture"]);
        } else {
            let [change] = notice.conversations.as_slice() else {
                panic!("invalid watch must report its own failure for {address}");
            };
            assert_eq!(change.runtime_id, address);
            assert_eq!(change.conversation_id, conversation);
            assert!(
                matches!(change.update, crate::SnapshotUpdate::Unchanged),
                "invalid watch delivered a transcript for {address}"
            );
            assert!(
                change
                    .observation
                    .as_ref()
                    .is_some_and(|status| status.failure.is_some()),
                "invalid watch must report a failure without substituting another address"
            );
        }
    }
}

#[test]
fn a_change_wait_keeps_cohub_observation_alive() {
    let root = TempRoot::new("cohub-change-wait");
    root.write("active-history", "");
    root.write(
        "cohub_history.mjs",
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    );
    root.write(
        "cohub_rpc.mjs",
        include_str!("../../../../test-support/fixtures/cohub/address_rpc.py"),
    );
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("mobile-watch".into());
    import_cohub_fixture_agent(&root, &app, &view);
    let runtime_id = "cohub-1".to_owned();
    let conversation_id = "cohub-1:space/session".to_owned();
    let Response::OpenConversation(crate::SnapshotResult {
        snapshot: Some(snapshot),
        ..
    }) = app
        .execute(
            view.clone(),
            Command::OpenConversation {
                runtime_id: runtime_id.clone(),
                conversation_id: conversation_id.clone(),
            },
        )
        .unwrap()
    else {
        panic!("expected Cohub history");
    };
    app.execute(
        view.clone(),
        Command::AwaitChanges {
            list: None,
            composer: None,
            topics: vec![],
            wait_ms: 200,
            conversations: vec![velune_application_api::ConversationWatch {
                observation_cursor: 0,
                runtime_id,
                conversation_id,
                since: snapshot.cursor,
            }],
        },
    )
    .unwrap();

    let log = root.join("address-observations.log");
    assert!(
        velune_test_support::wait_until(Duration::from_secs(5), || {
            fs::read_to_string(&log).is_ok_and(|pids| pids.lines().next().is_some())
        }),
        "the mobile view's wait must subscribe to live Cohub updates"
    );
    app.execute(view, Command::ReleaseView).unwrap();
    let pid = fs::read_to_string(log).unwrap();
    wait_for_child_exit(pid.lines().next().unwrap());
}

#[test]
fn cohub_observation_subscribes_only_to_matching_current_sources() {
    let root = TempRoot::new("cohub-address-observation-matrix");
    root.write("active-history", b"");
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    fs::write(
        root.join("cohub_rpc.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_rpc.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-observer-addresses".into());
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let thread = || "cohub-1:space/session".to_owned();
    let execute = |command| app.execute(view.clone(), command);
    execute(Command::OpenConversation {
        runtime_id: "cohub-1".into(),
        conversation_id: thread(),
    })
    .unwrap();
    let log = root.join("address-observations.log");
    let mut expected = 0;
    for address in [
        "cohub-1",
        "unknown-observer",
        &agent.id,
        "cohub-1#claude@rt-old",
    ] {
        let command = Command::SetObservedConversations {
            conversations: vec![ObservedConversation {
                runtime_id: address.into(),
                conversation_id: thread(),
            }],
        };
        assert!(matches!(
            execute(command),
            Ok(Response::SetObservedConversations)
        ));
        if address == "cohub-1" || address == agent.id {
            expected += 1;
            assert!(
                velune_test_support::wait_until(Duration::from_secs(8), || {
                    fs::read_to_string(&log).is_ok_and(|pids| pids.lines().count() == expected)
                }),
                "observer did not start for {address}"
            );
        } else {
            let pids = fs::read_to_string(&log).unwrap();
            wait_for_child_exit(pids.lines().last().unwrap());
            assert_eq!(
                fs::read_to_string(&log).unwrap(),
                pids,
                "invalid address started a new observer: {address}"
            );
        }
    }
}

#[test]
fn settled_cohub_controls_distinguish_source_errors_from_operation_errors() {
    use velune_conversation::{EditPlacement, RuntimeInteractionReply};
    let root = TempRoot::new("cohub-address-settled-controls");
    fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-four-control-sources".into());
    let agent = import_cohub_fixture_agent(&root, &app, &view);
    let thread = || "cohub-1:space/session".to_owned();
    let execute = |command| app.execute(view.clone(), command);
    execute(Command::OpenConversation {
        runtime_id: "cohub-1".into(),
        conversation_id: thread(),
    })
    .unwrap();
    let message = || "cohub-user:address-fixture".to_owned();
    let turn = || crate::ComposedTurn {
        ignore_daily_limit: false,
        text: "Synthetic follow-up".into(),
        effort: None,
        permission_mode: None,
        attachments: Vec::new(),
    };
    let mut differences = Vec::new();
    for address in [
        "cohub-1",
        &agent.id,
        "unknown-controls-agent",
        "cohub-1#claude@rt-old",
    ] {
        let id = || address.to_owned();
        for (command, expected) in [
            (
                Command::Cancel {
                    runtime_id: id(),
                    conversation_id: thread(),
                },
                "会话执行尚未准备",
            ),
            (
                Command::ResumeTurn {
                    runtime_id: id(),
                    conversation_id: thread(),
                    selection: None,
                    effort: None,
                    permission_mode: None,
                },
                "当前会话不能继续",
            ),
            (
                Command::SteerTurn {
                    submission_id: None,
                    runtime_id: id(),
                    conversation_id: thread(),
                    turn: turn(),
                    target_runtime_id: None,
                },
                "当前没有运行中的轮次，请直接发送",
            ),
            (
                Command::ReplyRuntimeInteraction {
                    runtime_id: id(),
                    conversation_id: thread(),
                    interaction_id: "expired-interaction".into(),
                    reply: RuntimeInteractionReply::Cancel,
                },
                "此审批已被处理或已失效",
            ),
            (
                Command::EditSendQueue {
                    submission_id: None,
                    runtime_id: id(),
                    conversation_id: thread(),
                    operation: crate::SendQueueOperation::Move {
                        id: "cohub-queued:done".into(),
                        index: 0,
                        expected_revision: None,
                    },
                },
                "Cohub 排队消息由服务端排序",
            ),
            (
                Command::EditMessage {
                    submission_id: None,
                    runtime_id: id(),
                    conversation_id: thread(),
                    message_id: message(),
                    placement: EditPlacement::InPlace,
                    target_runtime_id: None,
                    expected_revision: None,
                    selection: None,
                    turn: turn(),
                },
                "此会话包含 Cohub 历史，不能编辑消息",
            ),
            (
                Command::DeleteUserMessage {
                    runtime_id: id(),
                    conversation_id: thread(),
                    message_id: message(),
                    truncate: false,
                    expected_revision: ":".into(),
                },
                "此会话包含 Cohub 历史，不能编辑消息",
            ),
            (
                Command::ForkConversation {
                    runtime_id: id(),
                    conversation_id: thread(),
                    message_id: "not-a-branch-point".into(),
                },
                "会话当前不能分叉",
            ),
        ] {
            let kind = command.kind();
            let result = execute(command);
            let valid = result.as_ref().is_err_and(|error| match address {
                "unknown-controls-agent" => error
                    .message
                    .ends_with("（代理地址：unknown-controls-agent）"),
                "cohub-1#claude@rt-old" => error.code == "cohub_registration_mismatch",
                _ => error.message.contains(expected),
            });
            if !valid {
                differences.push(format!(
                    "{kind:?} {address}: {:?}, expected {expected}",
                    result.err()
                ));
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn historical_cohub_management_applies_only_to_matching_source_addresses() {
    for address in [
        "cohub-1",
        "cohub-1#claude@rt-9",
        "unknown-management-agent",
        "cohub-1#claude@rt-old",
    ] {
        let root = TempRoot::new("cohub-address-manage-history");
        fs::write(
            root.join("cohub_history.mjs"),
            include_str!("../../../../test-support/fixtures/cohub/address_history.py"),
        )
        .unwrap();
        let app = open_cohub_agent_fixture(&root);
        let view = ClientViewId("cohub-four-history-sources".into());
        import_cohub_fixture_agent(&root, &app, &view);
        let mut expected = serde_json::json!({});
        let state = root.join("cohub-history-actions.json");
        for command in [
            Command::RenameConversation {
                runtime_id: address.into(),
                conversation_id: "cohub-1:space/session".into(),
                title: "Chosen matrix title".into(),
            },
            Command::DeleteConversation {
                runtime_id: address.into(),
                conversation_id: "cohub-1:space/session".into(),
            },
        ] {
            let kind = command.kind();
            match (address, app.execute(view.clone(), command)) {
                ("unknown-management-agent", Err(error)) => {
                    assert!(
                        error
                            .message
                            .ends_with("（代理地址：unknown-management-agent）"),
                        "{kind:?}: {error}"
                    );
                    assert!(!state.exists());
                }
                ("cohub-1#claude@rt-old", Err(error)) => {
                    assert_eq!(
                        error.code, "cohub_registration_mismatch",
                        "{kind:?}: {error}"
                    );
                    assert!(!state.exists());
                }
                ("cohub-1" | "cohub-1#claude@rt-9", Ok(Response::RenameConversation(_))) => {
                    expected["title"] = serde_json::json!("Chosen matrix title");
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&fs::read(&state).unwrap())
                            .unwrap(),
                        expected
                    );
                }
                ("cohub-1" | "cohub-1#claude@rt-9", Err(error))
                    if kind == velune_application_api::CommandKind::DeleteConversation =>
                {
                    assert_eq!(
                        error.message,
                        "此运行时适配器尚未接入原生会话重命名与删除接口"
                    );
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&fs::read(&state).unwrap())
                            .unwrap(),
                        expected
                    );
                }
                (_, Err(error)) => panic!("{kind:?} {address}: {error}"),
                (_, Ok(_)) => panic!("{kind:?} incorrectly used {address}"),
            }
        }
    }
}
