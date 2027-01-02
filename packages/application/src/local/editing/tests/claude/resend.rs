use super::*;
use velune_test_support::TempRoot;

#[test]
fn claude_repeated_resend_from_fresh_history() {
    for nonfirst in [false, true] {
        let root = TempRoot::new("claude-resend-chain");
        let binary = root.executable("claude", include_str!("resend.py"));
        let native = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let id = format!("claude:{native}");
        let mut records = Vec::new();
        for (index, (role, text)) in [
            ("user", "retained"),
            ("assistant", "answer"),
            ("user", "question"),
        ]
        .into_iter()
        .enumerate()
        .skip(if nonfirst { 0 } else { 2 })
        {
            let uuid = format!("00000000-0000-4000-8000-{index:012}");
            let parent = records
                .last()
                .map(|r: &serde_json::Value| r["uuid"].clone());
            records.push(json!({"type":role,"uuid":uuid,"parentUuid":parent,"sessionId":native,
                "cwd":root.path(),"timestamp":"2026-11-01T00:00:00Z",
                "message":{"id":uuid,"role":role,"stop_reason":"end_turn","content":[{"type":"text","text":text}]}}));
        }
        root.write(
            format!("native/projects/synthetic/{native}.jsonl"),
            records.iter().map(|r| format!("{r}\n")).collect::<String>(),
        );
        let open = || {
            let mut app = crate::Application::open(crate::Options {
                home_directory: root.dir("app"),
                resources_directory: root.dir("resources"),
            })
            .unwrap();
            app.runtime.runtime_instances = vec![RuntimeInstance {
                enabled: true,
                id: "claude".into(),
                name: "Claude".into(),
                type_id: RuntimeKind::ClaudeCode,
                gateway_id: String::new(),
                settings: serde_json::from_value(
                    json!({"binary":binary,"agentDir":root.join("native")}),
                )
                .unwrap(),
            }];
            app
        };
        let mut app = open();
        let history = app.runtime.read_history("claude", &id).unwrap();
        app.runtime.present_history(history, None);
        for round in 0..3 {
            let failed = round != 1;
            if failed {
                root.write("failed", "");
            } else {
                std::fs::remove_file(root.join("failed")).unwrap();
            }
            let core = &mut app.runtime;
            let current = settled_edit_snapshot(core);
            let target = current
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::User)
                .unwrap();
            let choice = current
                .follow_up
                .editable
                .iter()
                .find(|e| e.message_id == target.id)
                .unwrap();
            assert!(choice.in_place);
            core.edit_message_for_test(
                "claude",
                &id,
                &target.id,
                EditPlacement::InPlace,
                None,
                choice.revision.as_deref(),
                None,
                crate::ComposedTurn {
                    text: "question".into(),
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
            let users = |view: &ConversationSnapshot| {
                view.messages
                    .iter()
                    .filter(|m| m.role == MessageRole::User)
                    .map(|m| m.id.clone())
                    .collect::<Vec<_>>()
            };
            assert!(
                live.messages
                    .iter()
                    .all(|message| !message.id.ends_with(":boundary")),
                "same-agent replacement must not announce an agent switch"
            );
            let live_users = users(&live);
            assert_eq!(live_users.len(), if nonfirst { 2 } else { 1 });
            app.close_stopping_work().unwrap();
            drop(app);
            app = open();
            app.runtime.read_conversation("claude", &id).unwrap();
            app.runtime.focus_conversation(&id);
            let fresh = settled_edit_snapshot(&mut app.runtime);
            assert!(
                fresh
                    .messages
                    .iter()
                    .all(|message| !message.id.ends_with(":boundary")),
                "cold history must agree with the live transcript"
            );
            assert_eq!(
                live_users,
                users(&fresh),
                "round {round}: live and cold identities"
            );
            assert!(
                fresh
                    .follow_up
                    .editable
                    .iter()
                    .any(|choice| Some(&choice.message_id) == live_users.last() && choice.in_place),
                "round {round}: {:?}",
                fresh.follow_up
            );
        }
        app.close_stopping_work().unwrap();
    }
}

#[test]
fn claude_history_edit_plan_uses_the_same_route_for_display_mcp_and_submit() {
    for case in [
        "ordinary",
        "page",
        "linked-tail",
        "compacted",
        "missing-replay",
    ] {
        let root = TempRoot::new("claude-edit-plan");
        let binary = root.executable("claude", include_str!("resend.py"));
        let native = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let addressed = format!("claude:{native}");
        let selected = "00000000-0000-4000-8000-000000000003";
        let record = |role: &str, uuid: &str, parent: Option<&str>, text: &str, session: &str| {
            json!({"type":role,"uuid":uuid,"parentUuid":parent,"sessionId":session,
                "cwd":root.path(),"timestamp":"2026-11-01T00:00:00Z",
                "message":{"id":uuid,"role":role,"stop_reason":"end_turn",
                    "content":[{"type":"text","text":text}]}})
        };
        let first = "00000000-0000-4000-8000-000000000001";
        let answer = "00000000-0000-4000-8000-000000000002";
        let later = "00000000-0000-4000-8000-000000000004";
        let mut records = vec![
            record("user", first, None, "retained", native),
            record("assistant", answer, Some(first), "answer", native),
            record("user", selected, Some(answer), "question", native),
            record(
                "assistant",
                later,
                Some(selected),
                "discarded answer",
                native,
            ),
        ];
        if case == "compacted" {
            records.push(
                json!({"type":"system","subtype":"compact_boundary","parentUuid":null,
                "uuid":"compact","logicalParentUuid":later,"compactMetadata":{"trigger":"manual"}}),
            );
            let mut summary = record("user", "summary", Some("compact"), "later summary", native);
            summary["isCompactSummary"] = json!(true);
            records.push(summary);
            records.push(record(
                "user",
                "future",
                Some("summary"),
                "future prompt",
                native,
            ));
        }
        let source_file = format!("native/projects/synthetic/{native}.jsonl");
        root.write(
            &source_file,
            records.iter().map(|r| format!("{r}\n")).collect::<String>(),
        );
        let mut app = crate::Application::open(crate::Options {
            home_directory: root.dir("app"),
            resources_directory: root.dir("resources"),
        })
        .unwrap();
        let core = &mut app.runtime;
        core.runtime_instances = vec![RuntimeInstance {
            enabled: true,
            id: "claude".into(),
            name: "Claude".into(),
            type_id: RuntimeKind::ClaudeCode,
            gateway_id: String::new(),
            settings: serde_json::from_value(
                json!({"binary":binary,"agentDir":root.join("native")}),
            )
            .unwrap(),
        }];
        let mut history = core.read_history("claude", &addressed).unwrap();
        let (logical_id, target_id) = if case == "linked-tail" {
            let former = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeef";
            let former_id = format!("claude:{former}");
            let former_record = record("user", "former", None, "previous segment", former);
            root.write(
                format!("native/projects/synthetic/{former}.jsonl"),
                format!("{former_record}\n"),
            );
            let previous = core.read_history("claude", &former_id).unwrap();
            let mut segment = core.segment_reference(&previous).unwrap();
            segment.cutoff = Some(crate::config::ConversationCutoff {
                message_count: previous.messages.len() as u64,
                prefix_digest: continuation::prefix_digest(&previous.messages).unwrap(),
            });
            let link = crate::config::ConversationLink {
                id: former_id.clone(),
                segments: vec![segment, core.segment_reference(&history).unwrap()],
            };
            core.store_links(vec![link.clone()]).unwrap();
            let (tail, projection) = core.read_link(&link).unwrap();
            core.present_history(tail, Some(projection));
            (former_id, continuation::display_id(1, selected))
        } else {
            if case == "page" {
                history.messages.drain(..2);
            }
            if case == "missing-replay" {
                for execution in &mut history.executions.records {
                    execution.replay_through = None;
                }
            }
            core.present_history(history, None);
            (addressed.clone(), selected.to_owned())
        };
        let view = settled_edit_snapshot(core);
        let fork_turn = view
            .transcript_turns
            .iter()
            .find(|turn| turn.user_message_id == target_id)
            .unwrap();
        assert!(fork_turn.can_fork, "{case}");
        assert_eq!(
            mcp_fork_admission(core, &logical_id, &target_id)
                .unwrap_or_else(|error| panic!("{case}: {error:?}"))["state"],
            "planned",
            "{case}"
        );
        let origin = core.session.key;
        let original = std::fs::read(root.join(&source_file)).unwrap();
        core.fork_message("claude", &logical_id, &target_id)
            .unwrap_or_else(|error| panic!("{case}: {error}"));
        let copy = core.current_snapshot().unwrap();
        assert_ne!(copy.conversation.id, logical_id);
        assert!(
            copy.messages
                .iter()
                .any(|message| message_text(message) == "discarded answer"),
            "{case}"
        );
        assert!(
            !copy
                .messages
                .iter()
                .any(|message| message_text(message) == "future prompt"),
            "{case}"
        );
        assert_eq!(
            std::fs::read(root.join(&source_file)).unwrap(),
            original,
            "{case}"
        );
        core.focus_key(origin);
        let choice = view
            .follow_up
            .editable
            .iter()
            .find(|item| item.message_id == target_id)
            .unwrap();
        assert!(choice.in_place, "{case}");
        assert_eq!(
            core.mcp_editing_runtime(&view, &target_id, EditPlacement::InPlace)
                .unwrap(),
            "claude",
            "{case}"
        );
        let plan = core.history_edit_plan(&view, &target_id, EditPlacement::InPlace, None);
        if case == "compacted" {
            assert!(
                matches!(plan, HistoryOperationPlan::ReadRequired(_)),
                "{case}: {plan:?}"
            );
        } else {
            assert!(
                matches!(plan, HistoryOperationPlan::Native(_)),
                "{case}: {plan:?}"
            );
        }
        core.edit_message_for_test(
            "claude",
            &logical_id,
            &target_id,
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
        )
        .unwrap_or_else(|error| panic!("{case}: {error}"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let result = loop {
            core.drain_sessions().unwrap();
            let result = core.current_snapshot().unwrap();
            if !core.session.work_pending() && result.run_state == RunState::Idle {
                break result;
            }
            assert!(std::time::Instant::now() < deadline, "{case}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(result.conversation.id, logical_id, "{case}");
        let users: Vec<_> = result
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .map(message_text)
            .collect();
        assert_eq!(
            users,
            if case == "linked-tail" {
                vec!["previous segment", "retained", "replacement"]
            } else {
                vec!["retained", "replacement"]
            },
            "{case}"
        );
        let links = core.repository.load_conversation_links().unwrap();
        assert_eq!(
            links.len(),
            usize::from(case == "linked-tail" || case == "compacted"),
            "{case}"
        );
        app.close_stopping_work().unwrap();
    }
}
