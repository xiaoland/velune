use super::*;
use std::collections::BTreeMap;
use velune_conversation::RuntimeKind;
use velune_test_support::TempRoot;

fn mcp() -> Canonical {
    Canonical::Mcp {
        transport: McpTransport::Stdio {
            command: "tool".into(),
            args: vec!["--serve".into()],
            env: BTreeMap::new(),
            cwd: None,
        },
        timeout_seconds: None,
    }
}

fn items<'a>(parts: &'a [(&'a str, &'a Canonical)]) -> Vec<OverlayInput<'a>> {
    parts
        .iter()
        .map(|(name, canonical)| OverlayInput {
            id: name,
            name,
            canonical,
        })
        .collect()
}

fn snapshot(root: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push((path.clone(), std::fs::read(path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn claude_overlay_lands_only_in_the_session_directory_and_leaves_the_agent_home_alone() {
    let root = TempRoot::new("overlay-home");
    let agent_home = root.path().join("home/.claude");
    std::fs::create_dir_all(&agent_home).unwrap();
    std::fs::write(agent_home.join("CLAUDE.md"), "mine").unwrap();
    std::fs::write(agent_home.join(".claude.json"), "{\"mcpServers\":{}}").unwrap();
    let before = snapshot(&agent_home);
    let session = root.path().join("session");

    let instructions = Canonical::Instructions {
        body: "Be brief.".into(),
    };
    let command = Canonical::Command {
        description: "Review".into(),
        argument_hint: None,
        body: "Review it".into(),
    };
    let overlay = build_overlay(
        RuntimeKind::ClaudeCode,
        &items(&[
            ("rules", &instructions),
            ("srv", &mcp()),
            ("review", &command),
        ]),
        &session,
    )
    .unwrap();
    overlay.write().unwrap();

    assert_eq!(
        snapshot(&agent_home),
        before,
        "the user's own configuration must not change"
    );
    assert!(
        overlay
            .files
            .iter()
            .all(|(path, _)| path.starts_with(&session))
    );
    assert!(
        overlay
            .args
            .windows(2)
            .any(|pair| pair[0] == "--mcp-config" && pair[1].ends_with("mcp.json"))
    );
    assert!(
        overlay
            .args
            .iter()
            .any(|arg| arg == "--append-system-prompt-file")
    );
    assert!(overlay.args.iter().any(|arg| arg == "--plugin-dir"));
    let mcp_json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(session.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(mcp_json["mcpServers"]["srv"]["command"], "tool");
    assert!(session.join("plugin/commands/review.md").exists());
    assert!(session.join("plugin/.claude-plugin/plugin.json").exists());
    assert_eq!(overlay.included, ["rules", "srv", "review"]);
}

#[test]
fn nothing_enabled_means_an_empty_overlay_and_no_files() {
    let session = std::path::Path::new("/nonexistent/session");
    let overlay = build_overlay(RuntimeKind::ClaudeCode, &[], session).unwrap();
    assert_eq!(overlay, Overlay::default());
}

#[test]
fn codex_overlay_carries_mcp_and_instructions_as_config_overrides_and_projects_skills() {
    let instructions = Canonical::Instructions {
        body: "Be brief.".into(),
    };
    let skill = Canonical::Skill {
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            bytes: b"x".to_vec(),
            executable: false,
        }],
    };
    let overlay = build_overlay(
        RuntimeKind::Codex166,
        &items(&[("rules", &instructions), ("srv", &mcp()), ("skill", &skill)]),
        std::path::Path::new("/unused"),
    )
    .unwrap();
    assert!(
        overlay.files.is_empty(),
        "Codex overrides travel as arguments, not files"
    );
    assert!(
        overlay
            .args
            .iter()
            .any(|arg| arg.starts_with("mcp_servers.srv={")),
        "{:?}",
        overlay.args
    );
    assert!(
        overlay
            .args
            .iter()
            .any(|arg| arg.starts_with("developer_instructions="))
    );
    assert!(overlay.skipped.is_empty());
    assert!(!overlay.home.is_empty());
}

#[test]
fn agents_without_session_resources_report_every_item_instead_of_dropping_it() {
    let instructions = Canonical::Instructions { body: "x".into() };
    let overlay = build_overlay(
        RuntimeKind::Cohub,
        &items(&[("rules", &instructions)]),
        std::path::Path::new("/unused"),
    )
    .unwrap();
    assert!(overlay.args.is_empty() && overlay.included.is_empty());
    assert_eq!(overlay.skipped.len(), 1);
}

#[test]
fn pi_manifest_separates_skills_instructions_and_mcp_from_the_agent_home() {
    let root = TempRoot::new("pi-resources");
    let instructions = Canonical::Instructions {
        body: "review-policy".into(),
    };
    let skill = Canonical::Skill {
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            bytes: b"test body".to_vec(),
            executable: false,
        }],
    };
    let result = build_overlay(
        RuntimeKind::Pi,
        &items(&[
            ("instructions", &instructions),
            ("validate", &skill),
            ("docs", &mcp()),
        ]),
        root.path(),
    )
    .unwrap();
    result.write().unwrap();
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&result.args[1]).unwrap()).unwrap();
    assert_eq!(config["instructions"][0], "review-policy");
    assert_eq!(config["skills"][0], "validate");
    assert_eq!(config["servers"]["docs"]["command"], "tool");
    assert_eq!(
        std::fs::read(root.path().join("skills/validate/SKILL.md")).unwrap(),
        b"test body"
    );
    assert!(result.files.iter().all(|(p, _)| p.starts_with(root.path())));
}

#[test]
fn acp_keeps_transport_fields_or_reports_unrepresentable_settings() {
    let mut stdio = mcp();
    let Canonical::Mcp {
        transport: McpTransport::Stdio { env, .. },
        ..
    } = &mut stdio
    else {
        unreachable!()
    };
    env.insert("LANG".into(), "en".into());
    let http = Canonical::Mcp {
        transport: McpTransport::Http {
            url: "https://example.invalid/mcp".into(),
            headers: BTreeMap::from([("X-Project".into(), "app".into())]),
        },
        timeout_seconds: None,
    };
    for agent in [RuntimeKind::Acp, RuntimeKind::Devin, RuntimeKind::DeepSeek] {
        let result =
            build_overlay(agent, &items(&[("a", &stdio), ("b", &http)]), Path::new("")).unwrap();
        assert_eq!(
            result.acp_servers[0],
            serde_json::json!({"name":"a","command":"tool","args":["--serve"],"env":[{"name":"LANG","value":"en"}]})
        );
        assert_eq!(result.acp_servers[1]["type"], "http");
        assert_eq!(result.acp_servers[1]["headers"][0]["value"], "app");
        assert!(result.args.is_empty() && result.files.is_empty());
        assert!(build_overlay(agent, &items(&[("velune_local", &http)]), Path::new("")).is_err());
    }
}
