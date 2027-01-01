use super::*;
use crate::{AssemblyCondition, AssemblyEffect, AssemblyRule};

#[test]
fn git_library_import_then_launch_only_matching_resources_and_leave_native_configuration_alone() {
    let repo = TempRoot::new("git-example");
    let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/resource-library");
    let mut todo = vec![sample.join("velune")];
    while let Some(dir) = todo.pop() {
        let output = repo.path().join(dir.strip_prefix(&sample).unwrap());
        fs::create_dir_all(&output).unwrap();
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                todo.push(entry.path());
            } else {
                fs::copy(entry.path(), output.join(entry.file_name())).unwrap();
            }
        }
    }
    for args in [
        vec!["init", "-q"],
        vec!["add", "velune"],
        vec![
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=fixture",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "-qm",
            "first",
        ],
    ] {
        assert!(
            velune_process::command("git")
                .current_dir(repo.path())
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let (_, templates) = crate::read_git_library(repo.path()).unwrap();
    assert_eq!(templates.len(), crate::RuntimeResourceKind::ALL.len());
    for mismatch in ["", "provider", "model", "project"] {
        let fixture = Fixture::codex_control("library");
        let app = open_control_service(&fixture);
        let execute = |command| {
            app.execute(ClientViewId("git-library".into()), command)
                .unwrap()
        };
        let ids = templates
            .iter()
            .map(|template| {
                let Response::SaveResourceTemplate(result) =
                    execute(Command::SaveResourceTemplate {
                        template: template.clone(),
                    })
                else {
                    panic!()
                };
                assert!(
                    result.reports.is_empty(),
                    "import must not activate a resource"
                );
                result.summary.id
            })
            .collect::<Vec<_>>();
        let condition = AssemblyCondition {
            project: Some(if mismatch == "project" {
                "/different".into()
            } else {
                fixture.0.to_string_lossy().into_owned()
            }),
            provider: Some(
                if mismatch == "provider" {
                    "other"
                } else {
                    "openai"
                }
                .into(),
            ),
            model: Some(
                if mismatch == "model" {
                    "other"
                } else {
                    "synthetic-native"
                }
                .into(),
            ),
            ..Default::default()
        };
        execute(Command::SaveAssemblyRule {
            rule: AssemblyRule {
                id: "git-test".into(),
                name: "Git".into(),
                condition,
                effect: AssemblyEffect::Enable,
                template_ids: ids,
            },
        });
        created_codex(&app, &fixture, "synthetic", native_selection());
        let args = fs::read_to_string(fixture.0.join("launch-args")).unwrap();
        for marker in [
            "developer_instructions=",
            "mcp_servers.docs=",
            "https://example.invalid/mcp",
        ] {
            assert_eq!(
                args.contains(marker),
                mismatch.is_empty(),
                "{mismatch}: {args}"
            );
        }
        let files: Vec<String> =
            serde_json::from_slice(&fs::read(fixture.0.join("library-files")).unwrap()).unwrap();
        if mismatch.is_empty() {
            assert_eq!(
                files,
                [
                    "hooks.json",
                    "agents/reviewer.toml",
                    "rules/example.rules",
                    "skills/ui-check/SKILL.md",
                    "prompts/release-notes.md"
                ]
            );
        } else {
            assert!(
                files.is_empty(),
                "{mismatch} must not inherit conditional files"
            );
        }
        assert!(!fixture.0.join("native/AGENTS.md").exists());
        assert!(!fixture.0.join("native/hooks.json").exists());
        assert!(
            !args.contains("echo {}"),
            "Codex must not receive untrusted hook arguments"
        );
        app.close(true).unwrap();
    }
}
