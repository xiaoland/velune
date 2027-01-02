use super::*;

#[test]
fn codex_fork_plan_agrees_with_submission_and_only_rebuilds_confirmed_rejections() {
    for (history_mode, outcome) in [
        ("paginated", "native"),
        ("legacy", "reject:-32600"),
        ("paginated", "reject:-32601"),
        ("paginated", "reject:-32602"),
        ("paginated", "unknown"),
        ("paginated", "translated"),
        ("paginated", "missing-cutoff"),
    ] {
        let root = TempRoot::new("codex-fork-plan");
        let binary = root.executable("codex", include_str!("resend.py"));
        let native = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let id = format!("codex:{native}");
        root.write("fork-outcome", outcome);
        root.write(
            format!("{native}.json"),
            json!({
                "id":native,"cwd":root.path(),"historyMode":history_mode,
                "modelProvider":"openai","model":"synthetic","status":{"type":"idle"},
                "turns":[
                    {"id":"original","status":"completed","items":[user("question"),user("steer"),reply("answer","final_answer")]},
                    {"id":"later","status":"completed","items":[user("later"),reply("later-answer","final_answer")]}
                ]
            }).to_string(),
        );
        let mut app = application(&root);
        let core = &mut app.runtime;
        core.runtime_instances[0].settings = serde_json::from_value(json!({
            "binary":binary,"agentDir":root.dir("native")
        }))
        .unwrap();
        if outcome == "translated" {
            let claude = root.executable("claude", include_str!("../claude/resend.py"));
            core.runtime_instances.push(RuntimeInstance {
                enabled: true,
                id: "claude".into(),
                name: "Claude".into(),
                type_id: RuntimeKind::ClaudeCode,
                gateway_id: String::new(),
                settings: serde_json::from_value(
                    json!({"binary":claude,"agentDir":root.dir("claude-native")}),
                )
                .unwrap(),
            });
        }
        let mut history = core.read_history("codex", &id).unwrap();
        if outcome == "missing-cutoff" {
            for message in &mut history.messages {
                message.branch_point = None;
            }
        }
        core.present_history(history, None);
        let view = settled_edit_snapshot(core);
        let turns = &view.transcript_turns;
        assert_eq!(turns.len(), 3, "{history_mode} {outcome}");
        assert!(!turns[0].can_fork);
        assert!(turns[1].can_fork);
        let first = &turns[0].user_message_id;
        let selected = &turns[1].user_message_id;
        assert!(mcp_fork_admission(core, &id, first).is_err());
        assert!(core.fork_message("codex", &id, first).is_err());
        assert_eq!(
            mcp_fork_admission(core, &id, selected).unwrap()["state"],
            "planned"
        );
        let source = std::fs::read(root.join(format!("{native}.json"))).unwrap();
        let result = if outcome == "translated" {
            let action =
                || super::super::super::translation::TranslationAction::Fork { selection: None };
            assert!(
                core.prepare_translation(view.clone(), first, "claude", action())
                    .is_err()
            );
            let work = core
                .prepare_translation(view.clone(), selected, "claude", action())
                .unwrap();
            let result = core.finish_translation(work.load().unwrap());
            assert!(!root.join("fork-attempt").exists());
            result
        } else {
            let result = core.fork_message("codex", &id, selected);
            assert_eq!(
                std::fs::read_to_string(root.join("fork-attempt")).unwrap(),
                "original"
            );
            result
        };
        assert_eq!(
            std::fs::read(root.join(format!("{native}.json"))).unwrap(),
            source
        );
        if outcome == "unknown" {
            let failure = crate::Failure::from(result.err().expect("ambiguous copy must fail"));
            assert_eq!(failure.class(), crate::FailureClass::OutcomeUnknown);
            assert!(!failure.message.contains('{'));
            assert!(!failure.message.chars().any(char::is_control));
            assert!(
                failure
                    .diagnostics
                    .chain_json(&failure.message)
                    .contains("-32000")
            );
            assert_eq!(core.current_snapshot().unwrap().conversation.id, id);
            assert!(
                !root.join("native/sessions").exists(),
                "must not create an imported duplicate"
            );
        } else {
            result.unwrap_or_else(|error| panic!("{history_mode} {outcome}: {error}"));
            let copy = core.current_snapshot().unwrap();
            assert_ne!(copy.conversation.id, id);
            assert_eq!(
                copy.conversation.runtime_id,
                if outcome == "translated" {
                    "claude"
                } else {
                    "codex"
                }
            );
            let texts: Vec<_> = copy
                .messages
                .iter()
                .filter(|message| message.role == MessageRole::User)
                .flat_map(|message| &message.blocks)
                .filter_map(|block| match block {
                    MessageBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(texts, ["question", "steer"], "{history_mode} {outcome}");
        }
    }
}
