use super::*;
use std::fs;
use velune_test_support::TempRoot;

fn input<'a>(name: &'a str, canonical: &'a Canonical) -> OverlayInput<'a> {
    OverlayInput {
        id: name,
        name,
        canonical,
    }
}
fn hook() -> Canonical {
    Canonical::Hook {
        config: CommandHook {
            event: "PreToolUse".into(),
            matcher: Some("Write".into()),
            command: "review".into(),
            timeout_seconds: None,
        },
    }
}

#[test]
fn every_supported_native_resource_can_be_conditional() {
    for runtime in RuntimeKind::ALL {
        for kind in ResourceKind::ALL {
            if native_resource_limitation(runtime, kind).is_none() {
                assert_eq!(
                    session_resource_limitation(runtime, kind),
                    None,
                    "{runtime:?} {kind:?}"
                );
            }
        }
    }
}

#[cfg(unix)]
fn start(resources: &SessionResources, home: &Path, script: &str) -> std::process::Child {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let mut agent = Command::new("python3");
    agent
        .args(["-I", "-c", script])
        .env("HOME", home)
        .env("CODEX_HOME", home.join("native"))
        .env("DSH_HOME", home.join("agent"))
        .env_remove("CODEX_SQLITE_HOME");
    let mut launch = resources.launch(&Default::default(), agent);
    let mut child = launch
        .command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(&launch.input_prefix)
        .unwrap();
    child
}

#[cfg(unix)]
fn line(child: &mut std::process::Child) -> PathBuf {
    use std::io::{BufRead, BufReader};
    let mut path = String::new();
    BufReader::new(child.stdout.as_mut().unwrap())
        .read_line(&mut path)
        .unwrap();
    assert!(!path.trim().is_empty());
    PathBuf::from(path.trim())
}

#[cfg(unix)]
fn finish(mut child: std::process::Child) {
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
}

#[test]
#[cfg(unix)]
fn concurrent_codex_views_share_rollouts_and_locks_but_never_another_sessions_config() {
    let dir = TempRoot::new("codex-views");
    let source = dir.path().join("native");
    let projection = dir.path().join("lane");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join("auth.json"),
        r#"{"tokens":{"access_token":"old"}}"#,
    )
    .unwrap();
    let original = r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"other"}]}]}}"#;
    fs::write(source.join("hooks.json"), original).unwrap();
    let rule = Canonical::CommandPolicy {
        body: "prefix_rule(pattern=[\"demo\"], decision=\"forbidden\")".into(),
    };
    let hook = hook();
    let plan = |name| {
        prepare(
            RuntimeKind::Codex166,
            &[input(name, &rule), input("review", &hook)],
            &Default::default(),
            &projection,
            Some(&source),
        )
        .unwrap()
    };
    let first = plan("guard");
    let second = plan("other");
    assert!(!projection.exists());
    let launch = |resources: &SessionResources| {
        start(
            resources,
            dir.path(),
            r#"
import os,sys
from pathlib import Path
p=Path(os.environ["CODEX_HOME"])
assert Path(os.environ["CODEX_SQLITE_HOME"]) == Path.home()/"native"
print(p,flush=True)
sys.stdin.read()
"#,
        )
    };
    let mut one = launch(&first);
    let a = line(&mut one);
    let mut two = launch(&second);
    let b = line(&mut two);
    assert_ne!(a, b);
    assert!(a.join("rules/guard.rules").is_file());
    assert!(!b.join("rules/guard.rules").exists());
    let config: Value = serde_json::from_slice(&fs::read(a.join("hooks.json")).unwrap()).unwrap();
    assert_eq!(config["hooks"]["Stop"][0]["hooks"][0]["command"], "other");
    assert_eq!(
        config["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
        "review"
    );
    let indexed = a.join("sessions/rollout.jsonl");
    fs::write(&indexed, "record").unwrap();
    fs::write(a.join("thread-writer-locks/id"), "held").unwrap();
    assert!(b.join("thread-writer-locks/id").exists());
    for (path, token) in [(&a, "fresh"), (&b, "stale")] {
        fs::write(
            path.join("new"),
            json!({"tokens":{"access_token":token}}).to_string(),
        )
        .unwrap();
        fs::rename(path.join("new"), path.join("auth.json")).unwrap();
    }
    finish(one);
    assert!(!a.join("hooks.json").exists());
    assert!(b.join("rules/other.rules").exists());
    finish(two);
    assert_eq!(
        fs::read_to_string(source.join("auth.json")).unwrap(),
        r#"{"tokens":{"access_token":"fresh"}}"#
    );
    assert_eq!(fs::read_to_string(&indexed).unwrap(), "record");
    assert_eq!(fs::read_dir(&a).unwrap().count(), 2);
    let mut third = launch(&second);
    assert_eq!(line(&mut third), a);
    assert!(!a.join("rules/guard.rules").exists());
    finish(third);
    assert_eq!(
        fs::read_to_string(source.join("hooks.json")).unwrap(),
        original
    );
    assert!(!source.join("rules").exists());
    assert!(indexed.is_file());
}

#[cfg(unix)]
#[test]
fn command_only_plugin_cannot_inherit_hooks_from_a_previous_execution() {
    let root = TempRoot::new("session-plugin");
    let run = |resource: &Canonical, script: &str| {
        let plan = prepare(
            RuntimeKind::ClaudeCode,
            &[input("review", resource)],
            &Default::default(),
            root.path(),
            None,
        )
        .unwrap();
        let mut child = start(&plan, root.path(), script);
        let path = line(&mut child);
        finish(child);
        assert!(!path.exists());
    };
    run(
        &hook(),
        r#"
from pathlib import Path
import sys
plugin=Path(sys.argv[sys.argv.index("--plugin-dir")+1])
assert (plugin/"hooks/hooks.json").is_file()
print(plugin)
"#,
    );
    run(
        &Canonical::Command {
            body: "Review".into(),
            argument_hint: None,
            description: String::new(),
        },
        r#"
from pathlib import Path
import sys
plugin=Path(sys.argv[sys.argv.index("--plugin-dir")+1])
assert (plugin/"commands/review.md").is_file()
assert not (plugin/"hooks/hooks.json").exists()
print(plugin)
"#,
    );
}

#[test]
#[cfg(unix)]
fn devin_uses_the_execution_home_for_rules_and_the_config_home_for_roles() {
    let dir = TempRoot::new("devin-views");
    let source = dir.path().join(".config/devin");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("config.json"), r#"{"unrelated":true}"#).unwrap();
    fs::write(source.join("AGENTS.md"), "existing").unwrap();
    let rule = Canonical::PathRule {
        pattern: "src/**/*.rs".into(),
        body: "Format".into(),
    };
    let instruction = Canonical::Instructions { body: "new".into() };
    let role = Canonical::Subagent {
        description: "Review".into(),
        instructions: "Read".into(),
        tools: vec!["read".into()],
        model: None,
        skills: vec![],
        effort: None,
        per_turn: false,
    };
    let hook = hook();
    let resources = prepare(
        RuntimeKind::Devin,
        &[
            input("read", &role),
            input("review", &rule),
            input("instructions", &instruction),
            input("hook", &hook),
        ],
        &Default::default(),
        &dir.path().join("lane"),
        Some(&source),
    )
    .unwrap();
    let mut child = start(
        &resources,
        dir.path(),
        r#"
from pathlib import Path
import os,sys
a=Path(os.environ['XDG_CONFIG_HOME'])/'devin'
assert (a/'AGENTS.md').read_text()=='existing\n\nnew'
assert 'unrelated' in (a/'config.json').read_text()
assert 'allowed-tools' in (a/'agents/read.md').read_text()
assert 'trigger: glob' in (Path.home()/'.devin/rules/review.md').read_text()
print(Path.home(),flush=True)
sys.stdin.read()
"#,
    );
    let home = line(&mut child);
    assert!(!source.join("agents").exists());
    assert!(!dir.path().join(".devin").exists());
    finish(child);
    assert!(!home.exists());
    assert_eq!(
        fs::read_to_string(source.join("AGENTS.md")).unwrap(),
        "existing"
    );
}

#[test]
fn styles_are_exclusive_and_pi_prompts_are_bound_to_the_session() {
    let style = Canonical::OutputStyle {
        body: "---\nkeep-coding-instructions: true\n---\nBrief".into(),
    };
    let claude = |items: &[OverlayInput<'_>]| {
        build_overlay(RuntimeKind::ClaudeCode, items, Path::new("tmp"))
    };
    let one = claude(&[input("brief", &style)]).unwrap();
    assert_eq!(one.output_style.as_deref(), Some("velune-session:brief"));
    let (_, bytes) = one
        .files
        .iter()
        .find(|(p, _)| p.ends_with("output-styles/brief.md"))
        .unwrap();
    let text = std::str::from_utf8(bytes).unwrap();
    assert!(
        text.contains("force-for-plugin: true") && text.contains("keep-coding-instructions: true")
    );
    assert!(claude(&[input("brief", &style), input("long", &style)]).is_err());
    let prompt = Canonical::Command {
        description: "Review".into(),
        body: "Review $1".into(),
        argument_hint: None,
    };
    let pi = build_overlay(
        RuntimeKind::Pi,
        &[input("review", &prompt)],
        Path::new("tmp"),
    )
    .unwrap();
    assert!(
        pi.files
            .iter()
            .any(|(p, _)| p.ends_with("prompts/review.md"))
    );
    let (_, bytes) = pi
        .files
        .iter()
        .find(|(p, _)| p.ends_with("pi-resources.json"))
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(bytes).unwrap()["prompts"],
        json!(["review"])
    );
}

#[cfg(unix)]
#[test]
fn replacing_a_bundle_does_not_import_old_scripts_and_failure_rolls_back() {
    let dir = TempRoot::new("session-clean");
    let source = dir.path().join("agent");
    let projection = dir.path().join("project");
    let native = source.join("skills/review");
    fs::create_dir_all(&native).unwrap();
    fs::write(native.join("obsolete.sh"), "old").unwrap();
    let skill = Canonical::Skill {
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            bytes: b"new".to_vec(),
            executable: false,
        }],
    };
    let session = prepare(
        RuntimeKind::DeepSeek,
        &[input("review", &skill)],
        &Default::default(),
        &projection,
        Some(&source),
    )
    .unwrap();
    finish(start(
        &session,
        dir.path(),
        r#"
from pathlib import Path
import os
a=Path(os.environ["DSH_HOME"])/"skills/review"
assert (a/"SKILL.md").read_text()=="new"
assert not (a/"obsolete.sh").exists()
"#,
    ));
    assert!(native.join("obsolete.sh").exists());
    fs::write(source.join("hooks.json"), r#"{"hooks":[]}"#).unwrap();
    let broken = prepare(
        RuntimeKind::Codex166,
        &[input("review", &hook())],
        &Default::default(),
        &projection,
        Some(&source),
    )
    .unwrap();
    assert!(!start(&broken, dir.path(), "pass").wait().unwrap().success());
    assert_eq!(
        fs::read_to_string(source.join("hooks.json")).unwrap(),
        r#"{"hooks":[]}"#
    );
}

#[test]
fn native_path_rules_round_trip_without_becoming_unconditional() {
    let value = Canonical::PathRule {
        pattern: "src/**/*.rs".into(),
        body: "Review".into(),
    };
    for runtime in [RuntimeKind::ClaudeCode, RuntimeKind::Devin] {
        let Rendering::Files { files, .. } = render(runtime, "review", &value).unwrap() else {
            panic!()
        };
        let read = |bytes| {
            parse(
                runtime,
                ResourceKind::PathRules,
                "review",
                vec![SkillFile {
                    path: "review.md".into(),
                    bytes,
                    executable: false,
                }],
            )
        };
        assert_eq!(read(files[0].bytes.clone()).unwrap().0, value);
        assert!(read(b"Unconditional".to_vec()).is_err());
        assert!(read(b"---\ntrigger: always_on\nglobs: '**'\n---\nBody".to_vec()).is_err());
    }
}

#[test]
fn devin_import_must_not_widen_an_empty_tool_allowlist() {
    let read = |list: &str| {
        parse(
            RuntimeKind::Devin,
            ResourceKind::NativeAgentDefinitions,
            "review",
            vec![SkillFile {
                path: "review.md".into(),
                bytes: format!(
                    "---\nname: review\ndescription: Review\nallowed-tools: {list}\n---\nCheck"
                )
                .into_bytes(),
                executable: false,
            }],
        )
    };
    assert!(read("[]").is_err());
    assert!(read("[read]\nmax-nesting: 1").is_err());
    let (role, _) = read("[read]").unwrap();
    assert!(matches!(role,Canonical::Subagent{tools,..} if tools==["read"]));
}
