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
            core.edit_message_with_revision(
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
