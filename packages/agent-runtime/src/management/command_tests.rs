use super::*;
use velune_conversation::RuntimeKind;

fn config(runtime: RuntimeKind) -> Config {
    Config {
        runtime,
        execution: Default::default(),
        os_home: None,
        agent_dir: Some("/tmp/agent".into()),
        cwd: Some("/tmp/project".into()),
    }
}

fn rendered(runtime: RuntimeKind, canonical: &Canonical) -> RenderedFile {
    match render(runtime, "review", canonical).unwrap() {
        Rendering::Files { mut files, .. } => files.remove(0),
        Rendering::Skipped { reason } => panic!("skipped: {reason}"),
    }
}

fn command() -> Canonical {
    Canonical::Command {
        description: "Review the change".into(),
        argument_hint: Some("[path]".into()),
        body: "Review $ARGUMENTS".into(),
    }
}

#[test]
fn command_lands_in_each_agents_own_directory_and_reads_back() {
    for (runtime, directory) in [
        (RuntimeKind::ClaudeCode, "commands"),
        (RuntimeKind::Codex166, "prompts"),
        (RuntimeKind::Pi, "prompts"),
    ] {
        let file = rendered(runtime, &command());
        assert_eq!(file.key.path, "review.md");
        let config = config(runtime);
        let layout = layout::resolve(&config, ResourceKind::Commands, ResourceScope::User).unwrap();
        assert_eq!(layout.prefix, directory);
        let (back, notes) = parse(
            runtime,
            ResourceKind::Commands,
            "review",
            vec![SkillFile {
                path: "review.md".into(),
                bytes: file.bytes,
                executable: false,
            }],
        )
        .unwrap();
        assert_eq!(back, command());
        assert!(notes.is_empty(), "{notes:?}");
    }
}

#[test]
fn command_without_frontmatter_is_all_body_and_extra_fields_are_reported() {
    let read = |text: &str| {
        parse(
            RuntimeKind::ClaudeCode,
            ResourceKind::Commands,
            "plain",
            vec![SkillFile {
                path: "plain.md".into(),
                bytes: text.as_bytes().to_vec(),
                executable: false,
            }],
        )
        .unwrap()
    };
    let (plain, notes) = read("Just run the tests\n");
    assert_eq!(
        plain,
        Canonical::Command {
            description: String::new(),
            argument_hint: None,
            body: "Just run the tests".into()
        }
    );
    assert!(notes.is_empty());
    let (_, notes) = read("---\ndescription: d\nallowed-tools: Bash\n---\nBody\n");
    assert_eq!(notes, ["字段 allowed-tools 没有对应位置，未导入"]);
}

#[test]
fn agents_without_user_commands_say_so_instead_of_inventing_a_path() {
    for runtime in [RuntimeKind::Devin, RuntimeKind::DeepSeek] {
        assert!(matches!(
            render(runtime, "review", &command()).unwrap(),
            Rendering::Skipped { .. }
        ));
    }
    let config = config(RuntimeKind::Codex166);
    assert!(layout::resolve(&config, ResourceKind::Commands, ResourceScope::Project).is_err());
}

#[test]
fn subagent_with_bom_and_crlf_reads_back_like_the_validator_accepts_it() {
    let source = "\u{feff}---\r\nname: helper\r\ndescription: Helps\r\n---\r\nDo the thing\r\n";
    let (parsed, _) = parse(
        RuntimeKind::ClaudeCode,
        ResourceKind::NativeAgentDefinitions,
        "helper",
        vec![SkillFile {
            path: "helper.md".into(),
            bytes: source.as_bytes().to_vec(),
            executable: false,
        }],
    )
    .unwrap();
    let Canonical::Subagent {
        description,
        instructions,
        ..
    } = parsed
    else {
        panic!("expected a subagent");
    };
    assert_eq!(
        (description.as_str(), instructions.as_str()),
        ("Helps", "Do the thing")
    );
}

#[test]
fn subagent_import_does_not_silently_drop_restrictions_or_model_fields() {
    let read = |runtime, source: &str| {
        parse(
            runtime,
            ResourceKind::NativeAgentDefinitions,
            "helper",
            vec![SkillFile {
                path: "helper".into(),
                bytes: source.as_bytes().to_vec(),
                executable: false,
            }],
        )
    };
    let (Canonical::Subagent { tools, skills, .. }, notes) = read(
        RuntimeKind::ClaudeCode,
        "---\ntools: read, edit\nskills: [build, test]\nextra: true\n---\nHelp",
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(tools, ["read", "edit"]);
    assert_eq!(skills, ["build", "test"]);
    assert_eq!(notes.len(), 1);
    assert!(
        read(
            RuntimeKind::ClaudeCode,
            "---\ntools: [read, {invalid: true}]\n---\nHelp"
        )
        .is_err()
    );
    assert!(read(RuntimeKind::Codex166, "model = 24").is_err());
    let (Canonical::Subagent { model, .. }, notes) =
        read(RuntimeKind::Codex166, "model = 'm'\n[future]\nkey = 'x'").unwrap()
    else {
        panic!()
    };
    assert_eq!(model.as_deref(), Some("m"));
    assert_eq!(notes.len(), 1);
}

#[test]
fn native_mcp_keeps_timeout_units_and_rejects_partial_commands() {
    let read = |runtime, source: &str| {
        parse(
            runtime,
            ResourceKind::McpServers,
            "helper",
            vec![SkillFile {
                path: "helper".into(),
                bytes: source.as_bytes().to_vec(),
                executable: false,
            }],
        )
    };
    let (
        Canonical::Mcp {
            timeout_seconds, ..
        },
        notes,
    ) = read(
        RuntimeKind::ClaudeCode,
        r#"{"command":"run","timeout":1500,"extra":1}"#,
    )
    .unwrap()
    else {
        panic!()
    };
    assert_eq!(timeout_seconds, Some(2));
    assert_eq!(notes.len(), 1);
    assert!(
        read(
            RuntimeKind::Codex166,
            r#"{"command":"run","args":["--target",42,"other"]}"#
        )
        .is_err()
    );
    assert!(
        read(
            RuntimeKind::Devin,
            r#"{"transport":"http","command":"run"}"#
        )
        .is_err()
    );
}
