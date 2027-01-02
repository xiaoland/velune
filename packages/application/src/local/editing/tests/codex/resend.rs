use super::*;

#[test]
fn codex_repeated_resend_from_fresh_history() {
    exercise_codex_resend_chain(false);
}

#[test]
fn codex_rebuilt_nonfirst_resend_from_fresh_history() {
    exercise_codex_resend_chain(true);
}

fn exercise_codex_resend_chain(nonfirst: bool) {
    let root = TempRoot::new("codex-resend-chain");
    let binary = root.executable("codex", include_str!("resend.py"));
    let native = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let id = format!("codex:{native}");
    let mut items = vec![user("question")];
    // Two user inputs in the same native turn require rebuilding the second input.
    if nonfirst {
        items.insert(0, user("retained"));
        items.push(reply("answer", "final_answer"));
    }
    root.write(
        format!("{native}.json"),
        json!({
            "id":native,"cwd":root.path(),"historyMode":"paginated","modelProvider":"previous-provider",
            "model":"synthetic","preview":if nonfirst {"retained"} else {"question"},"status":{"type":"idle"},"turns":[
                {"id":"original","status":if nonfirst {"completed"} else {"failed"},"items":items,
                 "error":if nonfirst {Value::Null} else {json!({"message":"401 Unauthorized"})}}
            ]
        })
        .to_string(),
    );
    let open = || {
        let mut app = application(&root);
        app.runtime.runtime_instances[0].settings = serde_json::from_value(json!({
            "binary":binary,"agentDir":root.dir("native")
        }))
        .unwrap();
        app
    };
    let mut app = open();
    let history = app.runtime.read_history("codex", &id).unwrap();
    app.runtime.present_history(history, None);
    for round in 0..3 {
        let failed = round != 1;
        if failed {
            root.write("failed", "");
        } else {
            std::fs::remove_file(root.join("failed")).unwrap();
        }
        let core = &mut app.runtime;
        let view = settled_edit_snapshot(core);
        let title = if nonfirst { "retained" } else { "question" };
        assert_eq!(view.conversation.title.display_text(), title);
        let target = view
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .unwrap();
        let choice = view
            .follow_up
            .editable
            .iter()
            .find(|e| e.message_id == target.id)
            .unwrap();
        assert!(choice.in_place, "round {round}: {:?}", view.follow_up);
        assert_eq!(
            core.mcp_editing_runtime(&view, &target.id, EditPlacement::InPlace)
                .unwrap(),
            "codex"
        );
        core.edit_message_for_test(
            "codex",
            &id,
            &target.id,
            EditPlacement::InPlace,
            None,
            choice.revision.as_deref(),
            None,
            crate::ComposedTurn {
                text: format!("replacement {round}"),
                attachments: vec![],
                effort: None,
                permission_mode: None,
                ignore_daily_limit: false,
            },
            None,
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let live = loop {
            core.drain_sessions().unwrap();
            let view = core.current_snapshot().unwrap();
            assert_eq!(
                view.conversation.title.display_text(),
                title,
                "round {round}: live title"
            );
            if !core.session.work_pending()
                && view.run_state
                    == if failed {
                        RunState::Failed
                    } else {
                        RunState::Idle
                    }
            {
                break view;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "round {round}: {view:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let user_ids = |snapshot: &ConversationSnapshot| {
            snapshot
                .messages
                .iter()
                .filter(|m| m.role == MessageRole::User)
                .map(|m| m.id.clone())
                .collect::<Vec<_>>()
        };
        let live_users = user_ids(&live);
        assert_eq!(live_users.len(), if nonfirst { 2 } else { 1 });
        // Restart the core before the final replacement; also read native history
        // afresh after each preceding replacement.
        if round == 1 {
            app.close_stopping_work().unwrap();
            drop(app);
            app = open();
            app.runtime.read_conversation("codex", &id).unwrap();
            app.runtime.focus_conversation(&id);
        } else {
            core.invalidate_execution().unwrap();
            let link = core.repository.load_conversation_links().unwrap().remove(0);
            let (fresh, projection) = core.read_link(&link).unwrap();
            core.present_history(fresh, Some(projection));
        }
        let fresh = settled_edit_snapshot(&mut app.runtime);
        assert_eq!(
            fresh.conversation.title.display_text(),
            title,
            "round {round}: cold title"
        );
        assert_eq!(
            live_users,
            user_ids(&fresh),
            "round {round}: live and cold user identities differ"
        );
        let visible_ids = |snapshot: &ConversationSnapshot| {
            snapshot
                .messages
                .iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            visible_ids(&live),
            visible_ids(&fresh),
            "round {round}: live and cold segments differ"
        );
        for id in &live_users {
            assert_eq!(
                live.follow_up
                    .editable
                    .iter()
                    .find(|choice| &choice.message_id == id),
                fresh
                    .follow_up
                    .editable
                    .iter()
                    .find(|choice| &choice.message_id == id),
                "round {round}: editing eligibility differs for {id}"
            );
        }
        assert!(
            fresh
                .follow_up
                .editable
                .iter()
                .any(|e| Some(&e.message_id) == live_users.last() && e.in_place),
            "round {round}: live users {live_users:?}, fresh editable {:?}, reason {:?}",
            fresh.follow_up.editable,
            fresh.follow_up.edit_unavailable_reason
        );
        for snapshot in [&live, &fresh] {
            assert_eq!(snapshot.messages.iter().flat_map(|m| &m.blocks).any(|block|
                matches!(block, MessageBlock::RuntimeFailure { detail, .. } if detail.contains("401 Unauthorized"))),
                failed, "round {round}: failure detail missing or stale");
        }
    }
    let core = &mut app.runtime;
    let link = core.repository.load_conversation_links().unwrap().remove(0);
    let tail_id = link
        .segments
        .last()
        .unwrap()
        .native_conversation_id
        .strip_prefix("codex:")
        .unwrap();
    std::fs::remove_file(root.join(format!("{tail_id}.json"))).unwrap();
    let (unavailable, projection) = core.read_link(&link).unwrap();
    core.present_history(unavailable, Some(projection));
    let unavailable = core.current_snapshot().unwrap();
    assert!(unavailable.follow_up.editable.is_empty());
    assert_eq!(
        unavailable.follow_up.edit_unavailable_reason.as_deref(),
        Some("会话历史暂时无法完整读取，无法确认消息编辑状态")
    );
    app.close_stopping_work().unwrap();
}

#[test]
fn codex_resend_fresh_editor_reads_the_same_failed_replacement_as_source_view() {
    use crate::{ClientViewId, Command, DeliveredBlock, Response, service::ApplicationService};
    let root = TempRoot::new("codex-resend-editor");
    let binary = root.executable("codex", include_str!("resend.py"));
    let native = "11111111-2222-4333-8444-555555555555";
    let id = format!("codex:{native}");
    root.write(
        format!("{native}.json"),
        json!({
            "id":native,"cwd":root.path(),"historyMode":"paginated","modelProvider":"previous-provider",
            "model":"synthetic","status":{"type":"idle"},"turns":[
                {"id":"original","status":"failed","items":[user("question")],"error":{"message":"401 Unauthorized"}}
            ]
        })
        .to_string(),
    );
    let options = crate::Options {
        home_directory: root.dir("app"),
        resources_directory: root.dir("resources"),
    };
    let mut app = ApplicationService::open(options.clone()).unwrap();
    let source = ClientViewId("source".into());
    app.execute(source.clone(), Command::UpsertRuntime {
        runtime: serde_json::from_value(json!({
            "id":"codex","name":"Synthetic Codex","enabled":true,"typeId":"codex-0.166","gatewayId":"default",
            "settings":{"binary":binary,"nodeBinary":"/usr/bin/false","agentDir":root.dir("native")},
        })).unwrap(),
    }).unwrap();
    let observe = |app: &ApplicationService| {
        app.execute(
            source.clone(),
            Command::SetObservedConversations {
                conversations: vec![velune_application_api::ObservedConversation {
                    runtime_id: "codex".into(),
                    conversation_id: id.clone(),
                }],
            },
        )
        .unwrap();
    };
    observe(&app);
    let open = |app: &ApplicationService, view: ClientViewId| {
        let response = app
            .execute(
                view.clone(),
                Command::ReadConversationHistoryPage {
                    runtime_id: "codex".into(),
                    conversation_id: id.clone(),
                    before: None,
                    retain: true,
                },
            )
            .unwrap();
        if let Response::ReadConversationHistoryPage(Some(page)) = response {
            return page.snapshot;
        }
        let Response::ReadConversation(result) = app
            .execute(
                view,
                Command::ReadConversation {
                    runtime_id: "codex".into(),
                    conversation_id: id.clone(),
                },
            )
            .unwrap()
        else {
            panic!("full conversation response");
        };
        result.snapshot.unwrap()
    };
    let mut shown = open(&app, source.clone());
    root.write("failed", "");
    for round in 0..3 {
        let editor = if round == 1 {
            source.clone()
        } else {
            ClientViewId(format!("editor-{round}"))
        };
        if round == 1 {
            app.execute(
                editor.clone(),
                Command::OpenConversation {
                    runtime_id: "codex".into(),
                    conversation_id: id.clone(),
                },
            )
            .unwrap();
        }
        let mut reviewed = open(&app, editor.clone());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
        while reviewed.actions.input_access == crate::conversation::InputAccess::CheckingControl {
            assert!(
                std::time::Instant::now() < deadline,
                "control check did not settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
            let Response::ReadSnapshot(result) = app
                .execute(
                    editor.clone(),
                    Command::ReadSnapshot {
                        runtime_id: "codex".into(),
                        conversation_id: id.clone(),
                    },
                )
                .unwrap()
            else {
                panic!("editor snapshot response")
            };
            reviewed = result.snapshot.unwrap();
        }
        let shown_target = shown
            .messages
            .iter()
            .rev()
            .find(|m| m.role == MessageRole::User)
            .unwrap();
        let shown_cursor = shown.cursor;
        assert_eq!(
            shown.message_ids, reviewed.message_ids,
            "round {round}: editor and source transcript order differ"
        );
        let choice = reviewed.follow_up.editable.iter().find(|e| e.message_id == shown_target.id).unwrap_or_else(|| {
            panic!("round {round}: source {}, fresh messages {:?}, fresh editable {:?}, reason {:?}",
                shown_target.id, reviewed.messages.iter().map(|m| &m.id).collect::<Vec<_>>(),
                reviewed.follow_up.editable, reviewed.follow_up.edit_unavailable_reason)
        });
        assert!(choice.in_place);
        app.execute(
            editor,
            Command::EditMessage {
                submission_id: None,
                runtime_id: "codex".into(),
                conversation_id: id.clone(),
                message_id: choice.message_id.clone(),
                expected_revision: choice.revision.clone(),
                placement: EditPlacement::InPlace,
                target_runtime_id: None,
                selection: None,
                turn: crate::ComposedTurn {
                    text: "question".into(),
                    attachments: vec![],
                    effort: None,
                    permission_mode: None,
                    ignore_daily_limit: false,
                },
            },
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        shown = loop {
            let Response::ReadSnapshotUpdate(update) = app
                .execute(
                    source.clone(),
                    Command::ReadSnapshotUpdate {
                        runtime_id: "codex".into(),
                        conversation_id: id.clone(),
                        since: shown_cursor,
                    },
                )
                .unwrap()
            else {
                panic!("source snapshot response");
            };
            if let crate::SnapshotUpdate::Changed { mut snapshot } = update
                && snapshot.run_state == RunState::Failed
                && snapshot.actions.input_access == crate::conversation::InputAccess::Editable
                && snapshot
                    .messages
                    .iter()
                    .any(|m| m.role == MessageRole::User && m.id != shown_target.id)
            {
                // Apply the published delta as the source window would. Reading
                // a complete snapshot here could refresh an otherwise stale view.
                snapshot.messages = snapshot
                    .message_ids
                    .iter()
                    .map(|id| {
                        snapshot
                            .messages
                            .iter()
                            .chain(&shown.messages)
                            .find(|message| &message.id == id)
                            .unwrap()
                            .clone()
                    })
                    .collect();
                break snapshot;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "round {round}: no terminal replacement in source view"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(shown.messages.iter().flat_map(|m| &m.blocks).any(|block|
            matches!(block, DeliveredBlock::RuntimeFailure { detail, .. } if detail.contains("401 Unauthorized"))),
            "round {round}: no 401 explanation in source transcript");
        let failure = shown.messages.iter().find(|message| message.blocks.iter().any(|block|
            matches!(block, DeliveredBlock::RuntimeFailure { detail, .. } if detail.contains("401 Unauthorized")))).unwrap();
        assert!(
            shown
                .transcript_turns
                .iter()
                .any(|turn| turn.segments[0].work_message_ids.contains(&failure.id)),
            "round {round}: failure is missing from the transcript work rows"
        );
        let Response::ReadSnapshotUpdate(crate::SnapshotUpdate::Changed { snapshot: delta }) = app
            .execute(
                source.clone(),
                Command::ReadSnapshotUpdate {
                    runtime_id: "codex".into(),
                    conversation_id: id.clone(),
                    since: shown_cursor,
                },
            )
            .unwrap()
        else {
            panic!("round {round}: replacement was not delivered to the source view");
        };
        assert_eq!(delta.message_ids, shown.message_ids);
        assert_eq!(delta.follow_up.editable, shown.follow_up.editable);
        if round == 1 {
            app.close(true).unwrap();
            drop(app);
            app = ApplicationService::open(options.clone()).unwrap();
            observe(&app);
        }
    }
    app.close(true).unwrap();
}

#[test]
fn managed_history_no_choice_codex_send_and_edit_use_the_same_wire_settings() {
    use crate::local::conversations::TurnRequest;
    use crate::local::execution::gateway_execution_tests::{provider, save};

    let mut delivered = Vec::new();
    for placement in [
        None,
        Some(EditPlacement::InPlace),
        Some(EditPlacement::Fork),
    ] {
        let root = TempRoot::new("codex-managed-history-edit");
        root.write("managed-history-test", "");
        let binary = root.executable("codex", include_str!("resend.py"));
        let native = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let id = format!("codex:{native}");
        root.write(format!("{native}.json"), json!({
            "id":native,"cwd":root.path(),"historyMode":"paginated","modelProvider":"velune",
            "model":"shared-model-name","preview":"question","status":{"type":"idle"},"turns":[
                {"id":"original","status":"completed","items":[user("question"),reply("answer","final_answer")],"effort":"high"}
            ]
        }).to_string());
        let mut app = application(&root);
        let core = &mut app.runtime;
        let mut configured = provider("only", "http://127.0.0.1:9/v1");
        configured.models[0].reasoning_levels = Some(vec!["high".into()]);
        save(core, configured, "synthetic-key");
        core.runtime_instances[0].gateway_id = "default".into();
        core.runtime_instances[0].settings = serde_json::from_value(json!({
            "binary":binary,"agentDir":root.dir("native")
        }))
        .unwrap();
        let history = core.read_history("codex", &id).unwrap();
        core.present_history(history, None);
        let view = settled_edit_snapshot(core);
        let turn = crate::ComposedTurn {
            text: "replacement".into(),
            attachments: vec![],
            effort: None,
            permission_mode: None,
            ignore_daily_limit: false,
        };
        if let Some(placement) = placement {
            let edit = view
                .follow_up
                .editable
                .iter()
                .find(|edit| edit.message_id == "question")
                .unwrap();
            core.edit_message_for_test(
                "codex",
                &id,
                &edit.message_id,
                placement,
                None,
                edit.revision.as_deref(),
                None,
                turn,
                None,
            )
            .unwrap();
        } else {
            core.send_turn(TurnRequest {
                question_id: None,
                source_runtime_id: "codex".into(),
                conversation_id: id,
                runtime_id: "codex".into(),
                selection: None,
                turn,
                submission_id: None,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::Human,
            })
            .unwrap();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let settings = loop {
            core.drain_sessions().unwrap();
            let wire: Vec<Value> = std::fs::read_to_string(root.join("wire.jsonl"))
                .unwrap_or_default()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            if let Some(turn) = wire.iter().find(|record| record["method"] == "turn/start") {
                let setup = wire
                    .iter()
                    .rev()
                    .find(|record| {
                        matches!(
                            record["method"].as_str(),
                            Some("thread/start" | "thread/resume")
                        )
                    })
                    .unwrap();
                break (
                    turn["params"]["model"].clone(),
                    setup["params"]["modelProvider"].clone(),
                    turn["params"]["effort"].clone(),
                );
            }
            assert!(
                std::time::Instant::now() < deadline,
                "missing native turn: {wire:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        delivered.push(settings);
        app.close_stopping_work().unwrap();
    }
    assert_eq!(
        delivered[0],
        (json!("shared-model-name"), json!("velune"), json!("high"))
    );
    assert_eq!(delivered[1], delivered[0], "in-place edit");
    assert_eq!(delivered[2], delivered[0], "fork edit");
}

#[test]
fn codex_edit_unknown_provider_and_indeterminate_rewind_use_one_plan() {
    for (mode, history_mode) in [
        ("unknown-provider", "legacy"),
        ("unknown-provider", "paginated"),
        ("unknown-default", "paginated"),
        ("indeterminate", "paginated"),
    ] {
        let root = TempRoot::new("codex-edit-plan");
        let binary = root.executable("codex", include_str!("resend.py"));
        let native = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let id = format!("codex:{native}");
        root.write("revert-outcome", mode);
        root.write(
            format!("{native}.json"),
            json!({
                "id":native, "cwd":root.path(), "historyMode":history_mode,
                "modelProvider":if mode == "unknown-default" {"previous-provider"} else {"openai"}, "model":"synthetic", "status":{"type":"idle"},
                "turns":[{"id":"original", "status":"completed", "items":[user("question")]}],
            })
            .to_string(),
        );
        let mut app = application(&root);
        let core = &mut app.runtime;
        core.runtime_instances[0].settings = serde_json::from_value(json!({
            "binary":binary, "agentDir":root.dir("native"),
        }))
        .unwrap();
        let history = core.read_history("codex", &id).unwrap();
        core.present_history(history, None);
        let view = settled_edit_snapshot(core);
        let target = view
            .messages
            .iter()
            .find(|m| m.role == MessageRole::User)
            .unwrap();
        let choice = view
            .follow_up
            .editable
            .iter()
            .find(|choice| choice.message_id == target.id)
            .unwrap();
        assert!(choice.in_place, "{mode}/{history_mode}");
        assert_eq!(
            core.mcp_editing_runtime(&view, &target.id, EditPlacement::InPlace)
                .unwrap(),
            "codex"
        );
        assert!(matches!(
            core.history_edit_plan(&view, &target.id, EditPlacement::InPlace, None),
            HistoryOperationPlan::Native(_)
        ));
        let result = core.edit_message_for_test(
            "codex",
            &id,
            &target.id,
            EditPlacement::InPlace,
            None,
            choice.revision.as_deref(),
            None,
            crate::ComposedTurn {
                text: "replacement".into(),
                attachments: vec![],
                effort: None,
                permission_mode: None,
                ignore_daily_limit: false,
            },
            None,
        );
        assert!(
            root.join("reverted").exists(),
            "{mode}/{history_mode}: {result:?}"
        );
        if mode == "indeterminate" {
            let failure = crate::Failure::from(result.unwrap_err());
            assert_eq!(failure.code, "runtime_operation_indeterminate");
            assert!(!failure.message.contains('{'));
            assert!(!failure.message.chars().any(char::is_control));
            assert!(!failure.message.contains("请检查适配器版本与配置"));
        } else {
            result.unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            while core.turn_running() || core.session.work_pending() {
                core.drain_sessions().unwrap();
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let saved: Value =
            serde_json::from_slice(&std::fs::read(root.join(format!("{native}.json"))).unwrap())
                .unwrap();
        let turns = saved["turns"].as_array().unwrap();
        assert_eq!(turns.len(), usize::from(mode != "indeterminate"));
        if let Some(turn) = turns.first() {
            assert_eq!(turn["items"][0]["content"][0]["text"], "replacement");
        }
        assert!(
            core.repository
                .load_conversation_links()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            std::fs::read_dir(root.path())
                .unwrap()
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
                .count(),
            1
        );
        let closed = app.close_stopping_work();
        if mode == "indeterminate" {
            if let Err(error) = closed {
                assert!(
                    error.to_string().contains("运行时协议连接已关闭"),
                    "{error}"
                );
            }
        } else {
            closed.unwrap();
        }
    }
}
