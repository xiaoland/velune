use super::*;

#[test]
fn cohub_catalog_write_bindings_do_not_allocate_or_remove_an_unlisted_registration() {
    let root = TempRoot::new("cohub-binding-catalog-writes");
    let app = addressed_app(&root);
    let mut derived = None;
    for address in ["local", "cohub-1@rt-9", UNKNOWN, "cohub-1@rt-old"] {
        let result = app.discover_agent_harnesses(address.into());
        match (address, result) {
            ("local", Ok(candidates)) => {
                assert!(candidates.iter().all(
                    |item| item.harness.runtime_id == address && !item.harness.id.contains('#')
                ))
            }
            ("cohub-1@rt-9", Ok(mut candidates)) => {
                assert_eq!(candidates.len(), 1);
                let candidate = candidates.remove(0);
                assert!(candidate.already_configured);
                assert_eq!(candidate.harness.id, CURRENT);
                derived = Some(candidate.harness);
            }
            (UNKNOWN | "cohub-1@rt-old", Err(error)) => {
                assert!(error.to_string().contains(address), "{error}")
            }
            (_, Err(error)) => panic!("discovery {address}: {error}"),
            _ => panic!("unexpected discovery result for {address}"),
        }
    }
    let native = "installed-harness";
    let harness = |id: &str| AgentHarnessInput {
        id: id.into(),
        name: "Native fixture".into(),
        type_id: RuntimeKind::Acp,
        enabled: false,
        gateway_id: "default".into(),
        runtime_id: "local".into(),
        home: HarnessHomePolicy::Inherit,
        settings: std::collections::BTreeMap::from([
            ("binary".into(), "/usr/bin/false".into()),
            (
                "agentDir".into(),
                root.dir("native").to_string_lossy().into_owned(),
            ),
        ]),
        launch: None,
    };
    app.upsert_agent_harness(harness(native)).unwrap();
    let derived = derived.unwrap();
    let runtime = |id: &str| RuntimeInstance {
        id: id.into(),
        enabled: false,
        type_id: RuntimeKind::Acp,
        name: "Native fixture".into(),
        gateway_id: "default".into(),
        settings: harness(id).settings,
    };
    let unlisted = "Cohub 当前未列出此运行时上的这个 Harness，无法导入";
    let launch = AcpLaunch {
        args: vec!["fixture-arg".into()],
        environment: Default::default(),
    };
    for address in [native, CURRENT, UNKNOWN, OLD] {
        let entry = if matches!(address, CURRENT | OLD) {
            AgentHarnessInput {
                id: address.into(),
                ..derived.clone()
            }
        } else {
            harness(address)
        };
        let update = app.upsert_agent_harness(entry);
        let simple = app.upsert_runtime(RuntimeInstance {
            enabled: address == CURRENT,
            ..runtime(address)
        });
        if address == OLD {
            configured_environment_issue(update, unlisted);
            configured_environment_issue(simple, unlisted);
        } else {
            for result in [update, simple] {
                assert!(
                    result
                        .unwrap()
                        .runtime_instances
                        .iter()
                        .any(|item| item.id == address)
                );
            }
        }
        let execution = app.upsert_runtime_with_execution(runtime(address), Default::default());
        let acp = app.upsert_acp_runtime(runtime(address), Default::default(), launch.clone());
        if matches!(address, CURRENT | OLD) {
            check(
                "upsert_runtime_with_execution",
                address,
                execution,
                |_| unreachable!(),
                true,
            );
            check("upsert_acp_runtime", address, acp, |_| unreachable!(), true);
        } else {
            assert!(
                execution
                    .unwrap()
                    .runtime_instances
                    .iter()
                    .any(|item| item.id == address)
            );
            assert!(
                acp.unwrap()
                    .runtime_instances
                    .iter()
                    .any(|item| item.id == address)
            );
            assert_eq!(app.acp_launch(address.into()).unwrap(), launch);
        }
    }
    let remove = [
        VeluneApplication::delete_runtime,
        VeluneApplication::delete_agent_harness,
    ];
    for operation in remove {
        app.upsert_agent_harness(derived.clone()).unwrap();
        for (address, retains) in [
            ("unknown-removal-agent", true),
            (OLD, true),
            (CURRENT, false),
            (native, false),
        ] {
            let update = operation(&app, address.into()).unwrap();
            assert_eq!(
                update
                    .runtime_instances
                    .iter()
                    .any(|item| item.id == CURRENT),
                retains
            );
            assert!(
                update
                    .runtime_instances
                    .iter()
                    .any(|item| item.id == ACCOUNT)
            );
            if address == native {
                assert!(
                    !update
                        .runtime_instances
                        .iter()
                        .any(|item| item.id == native)
                );
            }
        }
        app.upsert_agent_harness(harness(native)).unwrap();
    }
    app.shutdown().unwrap();
}

#[test]
fn cohub_creation_and_send_bindings_keep_registration_and_source_exact() {
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        for mode in [
            "create_then_send",
            "create_in_project_then_send_cancellable",
            "create_with_first_turn",
        ] {
            let root = TempRoot::new("cohub-binding-submission");
            std::fs::write(
                root.join("cohub_rpc.mjs"),
                include_str!("../../../test-support/fixtures/cohub/address_rpc.py"),
            )
            .unwrap();
            let app = addressed_app(&root);
            let selection = || {
                Some(ModelSelection::Native {
                    provider_id: None,
                    model_id: "matrix-model".into(),
                })
            };
            let turn = || ComposedTurn {
                ignore_daily_limit: false,
                text: "Synthetic address prompt".into(),
                effort: None,
                permission_mode: None,
                attachments: vec![],
            };
            let id = || address.to_owned();
            let snapshot = |result: SnapshotResult| {
                assert_eq!(result.snapshot.unwrap().conversation.id, CONVERSATION)
            };
            let project_id = adopted_space(&app);
            let project = || Some(project_id.clone());
            match mode {
                "create_then_send" => {
                    check(
                        "create_conversation",
                        address,
                        app.create_conversation(id(), None, selection()),
                        snapshot,
                        false,
                    );
                    app.create_conversation(ACCOUNT.into(), None, selection())
                        .unwrap();
                    check(
                        "send_turn",
                        address,
                        app.send_turn(
                            ACCOUNT.into(),
                            CONVERSATION.into(),
                            id(),
                            selection(),
                            turn(),
                            None,
                        ),
                        snapshot,
                        false,
                    );
                }
                "create_in_project_then_send_cancellable" => {
                    check(
                        "create_conversation_in_project",
                        address,
                        app.create_conversation_in_project(id(), project().unwrap(), selection()),
                        snapshot,
                        false,
                    );
                    app.create_conversation(ACCOUNT.into(), None, selection())
                        .unwrap();
                    check(
                        "send_turn_cancellable",
                        address,
                        app.send_turn_cancellable(
                            id(),
                            CONVERSATION.into(),
                            id(),
                            selection(),
                            turn(),
                            VeluneSendCancellation::new(),
                            None,
                        ),
                        snapshot,
                        false,
                    );
                }
                "create_with_first_turn" => {
                    check(
                        "create_conversation_with_turn",
                        address,
                        app.create_conversation_with_turn(
                            id(),
                            None,
                            project(),
                            selection(),
                            FirstTurn {
                                submission_id: None,
                                target_runtime_id: id(),
                                turn: turn(),
                                composer: None,
                            },
                            None,
                            false,
                        ),
                        |result| {
                            snapshot(result.created);
                            assert!(
                                matches!(result.turn, FirstTurnOutcome::Sent { .. }),
                                "{:?}",
                                result.turn
                            );
                        },
                        false,
                    );
                }
                _ => unreachable!(),
            }
            let prompts = root.join("address-prompts.jsonl");
            if matches!(address, ACCOUNT | CURRENT) {
                let contents = std::fs::read_to_string(prompts).unwrap();
                assert_eq!(contents.lines().count(), 1);
                let prompt = serde_json::from_str::<serde_json::Value>(&contents).unwrap();
                assert_eq!(
                    prompt["harness"].as_str(),
                    (address == CURRENT).then_some("claude")
                );
            } else {
                assert!(!prompts.exists());
            }
            app.shutdown().unwrap();
        }
    }
}

#[test]
fn cohub_side_chat_bindings_validate_targets_before_using_an_open_side_chat() {
    let native = "native-side-chat";
    for cancellable in [false, true] {
        let root = TempRoot::new("cohub-binding-side-chat");
        let app = addressed_app(&root);
        let home = root.dir("home");
        let binary = root.executable(
            "codex",
            include_str!("../../../test-support/fixtures/codex/send_turn.py"),
        );
        app.upsert_runtime_with_execution(
            RuntimeInstance {
                id: native.into(),
                enabled: true,
                name: "Synthetic Codex".into(),
                type_id: RuntimeKind::Codex166,
                gateway_id: "default".into(),
                settings: std::collections::BTreeMap::from([
                    ("binary".into(), binary.to_string_lossy().into_owned()),
                    ("nodeBinary".into(), "/usr/bin/false".into()),
                    (
                        "agentDir".into(),
                        home.join(".codex").to_string_lossy().into_owned(),
                    ),
                ]),
            },
            RuntimeExecution {
                home: RuntimeHome::Existing {
                    path: home.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        )
        .unwrap();
        let parent = format!("{native}:abcd");
        let directory = root.join("removed-worktree");
        root.write("saved-cwd", directory.to_str().unwrap());
        assert!(
            velune_test_support::wait_until(std::time::Duration::from_secs(5), || {
                app.snapshot(native.into(), parent.clone())
                    .unwrap()
                    .snapshot
                    .is_some_and(|snapshot| snapshot.actions.can_send)
            }),
            "native fixture did not prepare its side-chat source"
        );
        let side = app
            .open_side_chat(native.into(), parent.clone(), None, None, None)
            .unwrap()
            .snapshot
            .unwrap();
        assert_ne!(side.conversation.id, parent);
        for address in [CURRENT, UNKNOWN, OLD, native] {
            let turn = ComposedTurn {
                ignore_daily_limit: false,
                text: "side question".into(),
                effort: None,
                permission_mode: None,
                attachments: Vec::new(),
            };
            let send = if cancellable {
                app.send_side_chat_cancellable(
                    side.conversation.id.clone(),
                    address.into(),
                    None,
                    turn,
                    VeluneSendCancellation::new(),
                    None,
                )
            } else {
                app.send_side_chat(
                    side.conversation.id.clone(),
                    address.into(),
                    None,
                    turn,
                    None,
                )
            };
            if address == native {
                let sent = send.unwrap().snapshot.unwrap();
                assert_eq!(sent.conversation.id, side.conversation.id);
                assert!(!sent.actions.can_send);
            } else {
                check("send_side_chat", address, send, |_| unreachable!(), true);
            }
        }
        root.write("release-side-reply", b"");
        assert!(
            velune_test_support::wait_until(std::time::Duration::from_secs(5), || {
                app.snapshot(native.into(), side.conversation.id.clone())
                    .unwrap()
                    .snapshot
                    .is_some_and(|snapshot| snapshot.actions.can_send)
            }),
            "synthetic side reply did not settle"
        );
        app.shutdown().unwrap();
    }
}

#[test]
fn cohub_input_promotion_binding_preserves_the_original_address_and_attachments() {
    let root = TempRoot::new("cohub-binding-promotion");
    let app = addressed_app(&root);
    let owner = app.composer_owner_id().unwrap();
    let attachment = app
        .upload_composer_attachment("fixture.txt".into(), b"synthetic bytes".to_vec())
        .unwrap();
    for (index, address) in [ACCOUNT, CURRENT, UNKNOWN, OLD].into_iter().enumerate() {
        let draft = format!("draft:promotion-{index}");
        let input_id = format!("00000000-0000-4000-8000-{index:012x}");
        let content = ComposerInputContent {
            text: "Retained synthetic text".into(),
            attachments: vec![attachment.clone()],
        };
        app.manage_composer_inputs(ComposerInputOperation::Ensure {
            context: ComposerContextKey::Conversation {
                owner_id: owner.clone(),
                conversation_id: draft.clone(),
            },
            input_id: input_id.clone(),
            seed: content.clone(),
        })
        .unwrap();
        let conversation_id = format!("{ACCOUNT}:space/promotion-{index}");
        let choices = ComposerTargetChoices {
            runtime_id: Some(address.into()),
            runtime_owner_id: Some(owner.clone()),
            choice_edited: true,
            ..Default::default()
        };
        let update = app
            .promote_composer_input(
                ComposerPromotion {
                    input_id: input_id.clone(),
                    owner_id: owner.clone(),
                    conversation_id: conversation_id.clone(),
                    runtime_id: address.into(),
                    choices: Some(choices.clone()),
                    source_draft_id: Some(draft),
                    submission_id: None,
                },
                None,
            )
            .unwrap();
        let state = update.state.unwrap();
        assert!(
            state
                .creations
                .iter()
                .any(|creation| creation.input_id == input_id
                    && creation.conversation_id == conversation_id
                    && creation.runtime_id == address)
        );
        assert!(
            state
                .inputs
                .iter()
                .any(|input| input.id == input_id && input.content == content)
        );
        assert_eq!(
            app.read_composer_target(ComposerContextKey::Conversation {
                owner_id: owner.clone(),
                conversation_id
            })
            .unwrap()
            .unwrap()
            .choices,
            choices
        );
    }
    assert_eq!(
        app.read_composer_attachment(attachment.id).unwrap().bytes,
        b"synthetic bytes"
    );
    app.shutdown().unwrap();
}

#[test]
fn cohub_pagination_binding_loads_more_only_for_the_corresponding_account_group() {
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        let root = TempRoot::new("cohub-binding-pagination");
        root.write("many-history", b"");
        let app = addressed_app(&root);
        app.set_conversation_browser_limits(ConversationBrowserLimits { page: 1, total: 5 })
            .unwrap();
        let key = ConversationGroupKey::Runtime {
            runtime_id: ACCOUNT.into(),
        };
        let loaded = |configuration: ConfigurationSnapshot| {
            let groups = configuration.conversation_groups;
            let group = groups.iter().find(|group| group.key == key).unwrap();
            assert_eq!(group.total, 5);
            group.loaded
        };
        let entry = app
            .set_conversation_browser_preferences(ConversationBrowserPreferences {
                grouping: ConversationBrowserGrouping::Runtime,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(loaded(entry), 1);
        check(
            "load_more_conversations",
            address,
            app.load_more_conversations(ConversationGroupKey::Runtime {
                runtime_id: address.into(),
            }),
            |page| assert_eq!(loaded(page), 2),
            false,
        );
        app.shutdown().unwrap();
    }
}

#[test]
fn cohub_observation_binding_tracks_only_live_sources() {
    use std::time::Duration;
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        let root = TempRoot::new("cohub-binding-observation");
        root.write("active-history", b"");
        std::fs::write(
            root.join("cohub_rpc.mjs"),
            include_str!("../../../test-support/fixtures/cohub/address_rpc.py"),
        )
        .unwrap();
        let app = addressed_app(&root);
        app.open_conversation(ACCOUNT.into(), CONVERSATION.into())
            .unwrap();
        app.set_observed_conversations(vec![ObservedConversation {
            runtime_id: address.into(),
            conversation_id: CONVERSATION.into(),
        }])
        .unwrap();
        let log = root.join("address-observations.log");
        if matches!(address, ACCOUNT | CURRENT) {
            assert!(
                velune_test_support::wait_until(Duration::from_secs(5), || log.is_file()),
                "observation did not start for {address}"
            );
        } else {
            assert!(
                !velune_test_support::wait_until(Duration::from_millis(500), || log.is_file()),
                "observation unexpectedly started for {address}"
            );
        }
        app.set_observed_conversations(Vec::new()).unwrap();
        app.shutdown().unwrap();
    }
}

#[test]
fn cohub_analytics_bindings_keep_historical_agent_scopes_separate() {
    let root = TempRoot::new("cohub-binding-analytics");
    let app = addressed_app(&root);
    let seed = r#"
import sqlite3
import sys

with sqlite3.connect(sys.argv[1]) as connection:
    for position, runtime in enumerate(sys.argv[2:], 1):
        identity = 'matrix-turn-' + str(position)
        connection.execute('''
            INSERT INTO turn_execution (
                turn_id, activity_id, execution_id, conversation_id, runtime_id, runtime_name,
                runtime_kind, execution_location, execution_kind, model_source, started_at_ms,
                ended_at_ms, wall_duration_ms, human_wait_ms, human_wait_intervals_json,
                tool_intervals_json, outcome, tool_call_count, tool_failed_count, compaction_count,
                runtime_failure_count, runtime_retry_count, sub_agent_count, background_task_count,
                harness_input_tokens
            ) VALUES (?, ?, ?, 'cohub-1:space/session', ?, 'Fixture', 'cohub', 'local', 'userTurn',
                      'native', 100, 200, 100, 0, '[]', '[]', 'completed', 0, 0, 0, 0, 0, 0, 0, ?)
        ''', (identity, identity, identity, runtime, position + 10))
"#;
    let output = velune_process::command("/usr/bin/python3")
        .args(["-c", seed])
        .arg(root.join("state/analytics.sqlite"))
        .args([ACCOUNT, CURRENT, OLD])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    for (address, expected) in [
        (ACCOUNT, Some(11)),
        (CURRENT, Some(12)),
        (UNKNOWN, None),
        (OLD, Some(13)),
    ] {
        let report = app
            .execution_analytics_query(ExecutionAnalyticsQuery {
                from_ms: 0,
                to_ms: 1_000,
                runtime_id: Some(address.into()),
                model_source: None,
                model_label: None,
                effort: None,
                execution_location: None,
                outcome: None,
                turn_limit: 10,
            })
            .unwrap();
        assert_eq!(
            report.turns.len(),
            usize::from(expected.is_some()),
            "{address}"
        );
        assert_eq!(
            report
                .turns
                .first()
                .and_then(|turn| turn.harness_input_tokens),
            expected,
            "{address}"
        );
        let usage = app
            .read_observed_analytics(ObservedAnalyticsQuery::Usage {
                scope: ObservedScope {
                    from_ms: 0,
                    to_ms: 1_000,
                    day_boundaries_ms: vec![0, 1_000],
                    project_id: None,
                    runtime_id: Some(address.into()),
                    provider_id: None,
                    model_key: None,
                },
                source: ObservedSource::Harness,
                grouping: UsageGrouping::Agent,
            })
            .unwrap();
        let ObservedAnalyticsResult::Usage(usage) = usage else {
            panic!("expected observed usage");
        };
        assert_eq!(usage.totals.input_tokens, expected, "{address}");
    }
    app.shutdown().unwrap();
}
