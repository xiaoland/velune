use super::*;
use serde_json::{Value, json};
use velune_mcp::{Code, Scope};

async fn library(app: &ApplicationService, scope: Scope, arguments: Value) -> velune_mcp::Result {
    let request =
        serde_json::from_value(json!({"type": "library", "arguments": arguments})).unwrap();
    app.call_mcp(
        crate::McpCaller::remote("library-agent".into(), scope),
        request,
    )
    .await
}

#[tokio::test]
async fn mcp_library_tools_read_and_write_the_same_library_the_ui_commands_see() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let view = ClientViewId("mcp-library".into());
    let device = Scope::DeviceConfiguration;

    let saved = library(
        &app,
        device.clone(),
        json!({"action": "create_template", "template": {
            "id": "", "name": "Style",
            "content": {"kind": "instructions", "body": "Be brief."}
        }}),
    )
    .await;
    let saved = saved.unwrap_or_else(|error| panic!("{error}"));
    let id = saved["summary"]["id"].as_str().unwrap().to_owned();
    assert!(!id.is_empty());

    let Response::ListResourceTemplates(ui) = app
        .execute(view.clone(), Command::ListResourceTemplates)
        .unwrap()
    else {
        panic!("expected templates");
    };
    let via_mcp = library(&app, device.clone(), json!({"action": "list_templates"}))
        .await
        .unwrap();
    assert_eq!(via_mcp, serde_json::to_value(&ui).unwrap());
    assert_eq!(via_mcp.as_array().map(Vec::len), Some(1));

    library(
        &app,
        device.clone(),
        json!({"action": "save_rule", "rule": {
            "id": "r1", "name": "In p1",
            "condition": {"project": "p1"}, "effect": "enable", "templateIds": [id]
        }}),
    )
    .await
    .unwrap();
    let Response::ReadAssemblyRules(rules) = app
        .execute(view.clone(), Command::ReadAssemblyRules)
        .unwrap()
    else {
        panic!("expected rules");
    };
    assert_eq!(
        rules.len(),
        1,
        "a rule written through MCP must be visible to the UI"
    );

    let Response::ReadResourceCatalog(catalog) = app
        .execute(view.clone(), Command::ReadResourceCatalog)
        .unwrap()
    else {
        panic!("expected catalog");
    };
    let mut expected = serde_json::to_value(&catalog).unwrap();
    expected["observationVersion"] = json!(catalog.observation_version + 1);
    assert_eq!(
        library(&app, device.clone(), json!({"action":"catalog"}))
            .await
            .unwrap(),
        expected
    );

    let preview = library(
        &app,
        device.clone(),
        json!({"action": "preview", "context": {"project": "p1"}}),
    )
    .await
    .unwrap();
    let Response::PreviewAssembly(ui_preview) = app
        .execute(
            view,
            Command::PreviewAssembly {
                context: crate::AssemblyContext {
                    project: Some("p1".into()),
                    ..Default::default()
                },
                overrides: Vec::new(),
            },
        )
        .unwrap()
    else {
        panic!("expected a preview");
    };
    assert_eq!(preview, serde_json::to_value(ui_preview).unwrap());
}

#[tokio::test]
async fn mcp_library_writes_refuse_to_invent_a_target_and_need_configuration_scope() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let blank = library(
        &app,
        Scope::DeviceConfiguration,
        json!({"action": "save_template", "template": {
            "id": "", "name": "Style",
            "content": {"kind": "instructions", "body": "x"}
        }}),
    )
    .await
    .unwrap_err();
    assert_eq!(blank.code, Code::InvalidArgument);
    assert_eq!(
        library(
            &app,
            Scope::DeviceConfiguration,
            json!({"action": "list_templates"})
        )
        .await
        .unwrap(),
        json!([]),
        "a refused write must leave the library untouched"
    );
    let unknown = library(
        &app,
        Scope::DeviceConfiguration,
        json!({"action": "save_template", "template": {
            "id": "ghost", "name": "Style",
            "content": {"kind": "instructions", "body": "x"}
        }}),
    )
    .await
    .unwrap_err();
    assert_eq!(
        unknown.code,
        Code::NotFound,
        "an update must not silently create"
    );
    let session_only = library(&app, Scope::SessionControl, json!({"action": "list_rules"}))
        .await
        .unwrap_err();
    assert_eq!(session_only.code, Code::Unauthorized);
}

async fn local(app: &ApplicationService, arguments: Value) -> velune_mcp::Result {
    let request = serde_json::from_value(json!({"type":"library","arguments":arguments})).unwrap();
    app.call_mcp(crate::McpCaller::external(), request).await
}

#[tokio::test]
async fn mcp_library_accepts_json_strings_from_clients_with_legacy_schemas() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let mut template =
        json!({"id":"","name":"Style","content":{"kind":"instructions","body":"First"}});
    let saved = local(
        &app,
        json!({"action":"create_template","template":template.to_string()}),
    )
    .await
    .unwrap();
    template["id"] = saved["summary"]["id"].clone();
    template["content"]["body"] = json!("Second");
    local(
        &app,
        json!({"action":"save_template","template":template.to_string()}),
    )
    .await
    .unwrap();
    let rule = json!({"id":"rule","name":"Style","condition":{"project":"here"},"effect":"enable","templateIds":[template["id"]]});
    local(&app, json!({"action":"save_rule","rule":rule.to_string()}))
        .await
        .unwrap();
    let yes = local(
        &app,
        json!({"action":"preview","context":rule["condition"].to_string()}),
    )
    .await
    .unwrap();
    assert_eq!(yes[0]["enabled"], true);
    let manual = json!({"templateId":template["id"],"enabled":false});
    let no = local(&app, json!({"action":"preview","context":rule["condition"].to_string(),"overrides":[manual.to_string()]})).await.unwrap();
    assert_eq!(no[0]["enabled"], false);
}

#[tokio::test]
async fn mcp_native_copy_uses_the_catalog_and_does_not_adopt_the_agent() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let view = ClientViewId("native".into());
    app.execute(
        view.clone(),
        Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(&fixture, "native"),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let skill = fixture.0.join("native/skills/example");
    fs::create_dir_all(&skill).unwrap();
    fs::create_dir_all(fixture.0.join("native/skills/.system")).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: example\ndescription: Test\n---\nTry",
    )
    .unwrap();
    fs::write(skill.join(".DS_Store"), "private").unwrap();
    fs::write(skill.join(".gitignore"), "out").unwrap();
    let list = json!({"action":"list_native","runtime_id":"native"});
    let items = local(&app, list.clone()).await.unwrap();
    assert_eq!(
        library(&app, Scope::DeviceConfiguration, list.clone())
            .await
            .unwrap(),
        items
    );
    assert_eq!(
        library(&app, Scope::SessionControl, list.clone())
            .await
            .unwrap_err()
            .code,
        Code::Unauthorized
    );
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["path"], "example");
    let saved = local(
        &app,
        json!({"action":"import_native","runtime_id":"native","kind":"skills","path":"example"}),
    )
    .await
    .unwrap();
    assert_eq!(local(&app, list).await.unwrap(), items);
    let result = local(
        &app,
        json!({"action":"read_template","template_id":saved["summary"]["id"]}),
    )
    .await
    .unwrap();
    let files = result["content"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|f| f["path"] == ".gitignore"));
    assert!(skill.join(".DS_Store").exists());
    assert!(
        local(
            &app,
            json!({"action":"import_native","runtime_id":"native","kind":"skills","path":".."})
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn mcp_git_import_and_ui_update_share_receipts_and_protect_edits() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let repo = TempRoot::new("source");
    let root = repo.path();
    let folder = root.join("velune/v1/instructions");
    fs::create_dir_all(&folder).unwrap();
    let commit = |body: &str| {
        fs::write(folder.join("review.md"), body).unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["add", "velune"],
            vec![
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=test",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
                "commit",
                "-qm",
                body,
            ],
        ] {
            assert!(
                velune_process::command("git")
                    .current_dir(root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
    };
    commit("first");
    let list = json!({"action":"list_git","directory":root});
    assert_eq!(
        library(&app, Scope::DeviceConfiguration, list.clone())
            .await
            .unwrap_err()
            .code,
        Code::Forbidden
    );
    let snapshot = local(&app, list).await.unwrap();
    assert_eq!(snapshot["items"][0]["status"], "new");
    let request = json!({"action":"import_git","directory":root,"if_commit":snapshot["commit"],"kind":"userInstructions","name":"review"});
    let saved = local(&app, request.clone()).await.unwrap();
    let details = json!({"action":"list_templates","details":true});
    let entry = &local(&app, details.clone()).await.unwrap()[0];
    assert_eq!(entry["id"], saved["summary"]["id"]);
    assert_eq!(entry["source"]["kind"], "git");
    assert_eq!(entry["source"]["commit"], snapshot["commit"]);
    assert_eq!(entry["source"]["modified"], false);
    let remote = library(&app, Scope::DeviceConfiguration, details.clone())
        .await
        .unwrap();
    assert_eq!(remote[0]["source"], json!({"kind":"unknown"}));
    assert_eq!(saved["reports"], json!([]));
    assert_eq!(local(&app, request.clone()).await.unwrap(), saved);
    let recent = json!({"action":"list_git"});
    assert_eq!(
        local(&app, recent.clone()).await.unwrap()["items"][0]["status"],
        "current"
    );
    commit("second");
    assert!(local(&app, request).await.is_err());
    let update = local(&app, recent.clone()).await.unwrap();
    assert_eq!(
        update["items"][0]["if_version"],
        saved["summary"]["version"]
    );
    let view = ClientViewId("git".into());
    let Response::ImportGitResource(new) = app
        .execute(
            view.clone(),
            Command::ImportGitResource {
                directory: root.to_string_lossy().into_owned(),
                if_commit: update["commit"].as_str().unwrap().into(),
                kind: crate::RuntimeResourceKind::UserInstructions,
                name: "review".into(),
                if_version: Some(saved["summary"]["version"].as_str().unwrap().into()),
            },
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(saved["summary"]["id"], new.summary.id);
    assert_ne!(saved["summary"]["version"], new.summary.version);
    let Response::ReadResourceTemplate(mut template) = app
        .execute(
            view.clone(),
            Command::ReadResourceTemplate {
                template_id: new.summary.id,
            },
        )
        .unwrap()
    else {
        panic!()
    };
    template.content = crate::ResourceTemplateContent::Instructions {
        body: "local".into(),
    };
    app.execute(view, Command::SaveResourceTemplate { template })
        .unwrap();
    assert_eq!(
        local(&app, details).await.unwrap()[0]["source"]["modified"],
        true
    );
    assert_eq!(
        local(&app, recent).await.unwrap()["items"][0]["status"],
        "conflict"
    );
    assert!(local(&app,json!({"action":"import_git","directory":root,"if_commit":update["commit"],"kind":"userInstructions","name":"review","if_version":new.summary.version})).await.is_err());
}

#[tokio::test]
async fn explanations_distinguish_absence_priority_and_manual_choices_without_reading_bodies() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let mut preview = json!({"action":"preview","explain":true,"context":{"agent_kind":"codex"}});
    assert_eq!(
        local(&app, preview.clone()).await.unwrap(),
        json!({
            "template_count":0,"decision_count":0,"items":[]
        })
    );
    let saved = local(
        &app,
        json!({"action":"create_template","template":{
            "name":"Style", "content":{"kind":"instructions","body":"private text"}
        }}),
    )
    .await
    .unwrap();
    let id = &saved["summary"]["id"];
    let empty = local(&app, preview.clone()).await.unwrap();
    assert_eq!(empty["template_count"], 1);
    assert_eq!(empty["decision_count"], 0);
    assert_eq!(empty["items"][0]["reason"], "no_rule");
    assert_eq!(empty["items"][0]["enabled"], Value::Null);
    for effect in ["enable", "disable"] {
        local(
            &app,
            json!({"action":"save_rule","rule":{
                "id":effect,"name":"Project","condition":{"project":"p1","agent_kind":"codex"},
                "effect":effect,"template_ids":[id]
            }}),
        )
        .await
        .unwrap();
    }
    let details = local(&app, json!({"action":"list_templates","details":true}))
        .await
        .unwrap();
    assert_eq!(&details[0]["id"], id);
    assert_eq!(details[0]["source"]["kind"], "standalone");
    assert_eq!(
        details[0]["rules"][0]["condition"],
        json!({"agent_kind":"codex","project":"p1"})
    );
    assert_eq!(details[0]["bindings"], json!([]));
    assert!(!details.to_string().contains("private text"));
    let miss = local(&app, preview.clone()).await.unwrap();
    assert_eq!(miss["items"][0]["reason"], "no_matching_rule");
    assert_eq!(miss["items"][0]["enabled"], Value::Null);
    assert_eq!(
        miss["items"][0]["rules"][0]["mismatches"],
        json!([{"field":"project","expected":"p1","actual":null}])
    );
    preview["context"]["project"] = json!("p1");
    let matched = local(&app, preview.clone()).await.unwrap();
    assert_eq!(matched["decision_count"], 1);
    assert_eq!(matched["items"][0]["enabled"], false);
    for rule in matched["items"][0]["rules"].as_array().unwrap() {
        assert_eq!(
            rule["status"],
            if rule["rule_id"] == "disable" {
                "selected"
            } else {
                "lower_priority"
            }
        );
    }
    preview["overrides"] = json!([{"template_id":id,"enabled":true}]);
    let manual = local(&app, preview).await.unwrap();
    assert_eq!(manual["items"][0]["enabled"], true);
    assert_eq!(manual["items"][0]["reason"], "manual");
    assert_eq!(manual["items"][0]["rules"][0]["status"], "overridden");
}

#[tokio::test]
async fn template_details_join_an_existing_ui_binding_to_its_agent() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let view = ClientViewId("bound".into());
    let runtime = codex_control_runtime(&fixture, "bound");
    let kind = runtime.type_id.id();
    app.execute(
        view.clone(),
        Command::UpsertRuntimeWithExecution {
            runtime,
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let saved = local(
        &app,
        json!({"action":"create_template","template":{
            "name":"Style","content":{"kind":"instructions","body":"Be concise"}
        }}),
    )
    .await
    .unwrap();
    app.execute(
        view,
        Command::ApplyResourceTemplate {
            template_id: saved["summary"]["id"].as_str().unwrap().into(),
            targets: vec![crate::TemplateApplyTarget {
                runtime_id: "bound".into(),
                overwrite: false,
            }],
        },
    )
    .unwrap();
    let entries = local(&app, json!({"action":"list_templates","details":true}))
        .await
        .unwrap();
    assert_eq!(
        entries[0]["bindings"],
        json!([{
            "runtime_id":"bound","name":"Synthetic Codex","agent_kind":kind
        }])
    );
}

#[tokio::test]
async fn mcp_native_binding_tracks_real_files_and_preserves_unmanaged_edits() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    let view = ClientViewId("binding".into());
    for id in ["source", "target"] {
        let mut runtime = codex_control_runtime(&fixture, id);
        fs::create_dir_all(fixture.0.join(id)).unwrap();
        runtime.settings.insert(
            "agentDir".into(),
            fixture.0.join(id).to_string_lossy().into_owned(),
        );
        app.execute(
            view.clone(),
            Command::UpsertRuntimeWithExecution {
                runtime,
                execution: crate::RuntimeExecution {
                    home: crate::RuntimeHome::Existing {
                        path: fixture.0.to_string_lossy().into_owned(),
                    },
                    ..Default::default()
                },
            },
        )
        .unwrap();
    }
    let source = fixture.0.join("source/skills/check/SKILL.md");
    let target = fixture.0.join("target/skills/check/SKILL.md");
    let skill = "---\nname: check\ndescription: Check\n---\nTest";
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, skill).unwrap();
    let candidate = |action: &str| json!({"action":action,"runtime_id":"source","kind":"skills","path":"check"});
    let preview = local(&app, candidate("inspect_native")).await.unwrap();
    assert_eq!(preview["template"]["name"], "check");
    assert_eq!(
        local(&app, json!({"action":"list_templates"}))
            .await
            .unwrap(),
        json!([])
    );
    let adopted = local(&app, candidate("adopt_native")).await.unwrap();
    let id = &adopted["summary"]["id"];
    assert_eq!(
        adopted["reports"][0]["binding"]["kind"], "committed",
        "{adopted}"
    );
    assert!(local(&app, candidate("adopt_native")).await.is_err());
    let apply =
        json!({"action":"apply_template","template_id":id,"targets":[{"runtime_id":"target"}]});
    let mut duplicate = apply.clone();
    duplicate["targets"] =
        json!([{"runtime_id":"target"},{"runtime_id":"target","overwrite":true}]);
    assert!(local(&app, duplicate).await.is_err());
    assert!(!target.exists());
    let reports = library(&app, Scope::DeviceConfiguration, apply.clone())
        .await
        .unwrap();
    assert_eq!(reports[0]["binding"]["kind"], "committed", "{reports}");
    assert_eq!(fs::read_to_string(&target).unwrap(), skill);
    let query = |action: &str| json!({"action":action,"template_id":id,"runtime_id":"target"});
    let status = local(&app, query("sync_status")).await.unwrap();
    assert_eq!(status.as_array().unwrap().len(), 1);
    assert_eq!(status[0]["state"]["kind"], "synced");
    let changed = format!("{skill} local");
    fs::write(&target, &changed).unwrap();
    let conflict = local(&app, apply).await.unwrap();
    assert_eq!(conflict[0]["outcome"]["kind"], "conflict");
    assert_eq!(
        local(&app, query("sync_status")).await.unwrap()[0]["state"]["kind"],
        "drifted"
    );
    assert_eq!(
        local(&app, query("read_drift")).await.unwrap()[0]["native"],
        changed
    );
    let native = local(&app, query("read_native")).await.unwrap();
    assert_eq!(native["template"]["id"], *id);
    assert_eq!(fs::read_to_string(&source).unwrap(), skill);
    let mut resolve = query("resolve_binding");
    resolve["resolution"] = json!("takeNative");
    local(&app, resolve.clone()).await.unwrap();
    assert_eq!(fs::read_to_string(&source).unwrap(), changed);
    resolve["resolution"] = json!("unmanage");
    local(&app, resolve.clone()).await.unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), changed);
    assert_eq!(
        local(&app, query("sync_status")).await.unwrap()[0]["state"]["kind"],
        "notEnabled"
    );
    resolve["runtime_id"] = json!("source");
    resolve["resolution"] = json!("remove");
    local(&app, resolve).await.unwrap();
    assert!(!source.exists());
}

#[tokio::test]
async fn mcp_distribution_rejects_stale_updates_and_resolves_source_ids_in_rules() {
    let fixture = Fixture::codex();
    let app = open_control_service(&fixture);
    app.execute(
        ClientViewId("distribution".into()),
        Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(&fixture, "native"),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        },
    )
    .unwrap();
    let mut distribute = json!({
        "action":"distribute_template","source_device_id":"origin",
        "template":{"id":"original","name":"Style","content":{"kind":"instructions","body":"First"}},
        "initial_rule":{"id":"rule","name":"Style","condition":{"runtimeId":"native"},
                        "effect":"enable","templateIds":["original"]}
    });
    let saved = local(&app, distribute.clone()).await.unwrap();
    let id = &saved["summary"]["id"];
    assert_ne!(id, "original");
    let rules = local(&app, json!({"action":"list_rules"})).await.unwrap();
    assert_eq!(rules[0]["templateIds"], json!([id]));
    distribute.as_object_mut().unwrap().remove("initial_rule");
    distribute["template"]["content"]["body"] = json!("Second");
    assert!(local(&app, distribute.clone()).await.is_err());
    let read = json!({"action":"read_template","template_id":id});
    assert_eq!(
        local(&app, read.clone()).await.unwrap()["content"]["body"],
        "First"
    );
    distribute["if_version"] = saved["summary"]["version"].clone();
    local(&app, distribute).await.unwrap();
    assert_eq!(
        local(&app, read).await.unwrap()["content"]["body"],
        "Second"
    );
    assert!(!fixture.0.join("native/AGENTS.md").exists());
}
