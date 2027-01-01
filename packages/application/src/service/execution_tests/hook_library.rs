use super::*;
use crate::{
    ResourceBindingResolution, ResourceSyncState, ResourceTemplateContent, RuntimeResourceKind,
    TemplateApplyOutcome, TemplateApplyTarget,
};
use serde_json::{Value, json};

#[test]
fn hook_library_adopts_one_command_reloads_and_moves_it_without_changing_siblings() {
    let fixture = Fixture::codex();
    let path = fixture.0.join("native/hooks.json");
    fixture.0.dir("native");
    let runtime_id = "hook-codex";
    let other = json!({"matcher":"Write","hooks":[{"type":"command","command":"keep"}]});
    let original = json!({"hooks":{"PreToolUse":[other,{"matcher":"Edit","hooks":[{"type":"command","command":"review","timeout":3}]}]}});
    fs::write(&path, original.to_string()).unwrap();
    let read = || serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
    let id = {
        let app = open_control_service(&fixture);
        let execute = |command| {
            app.execute(ClientViewId("hook-library".into()), command)
                .unwrap()
        };
        execute(Command::UpsertRuntimeWithExecution {
            runtime: codex_control_runtime(&fixture, runtime_id),
            execution: crate::RuntimeExecution {
                home: crate::RuntimeHome::Existing {
                    path: fixture.0.to_string_lossy().into_owned(),
                },
                ..Default::default()
            },
        });
        let Response::ReadResourceCatalog(catalog) = execute(Command::ReadResourceCatalog) else {
            panic!()
        };
        assert_eq!(
            catalog
                .unmanaged
                .iter()
                .filter(|e| e.kind == RuntimeResourceKind::Hooks)
                .count(),
            2
        );
        let Response::AdoptRuntimeResource(saved) = execute(Command::AdoptRuntimeResource {
            runtime_id: runtime_id.into(),
            kind: RuntimeResourceKind::Hooks,
            path: "PreToolUse.Edit".into(),
        }) else {
            panic!()
        };
        assert_eq!(read(), original);
        app.close(true).unwrap();
        saved.summary.id
    };
    let app = open_control_service(&fixture);
    let execute = |command| {
        app.execute(ClientViewId("hook-library".into()), command)
            .unwrap()
    };
    let Response::ReadResourceTemplate(mut template) = execute(Command::ReadResourceTemplate {
        template_id: id.clone(),
    }) else {
        panic!()
    };
    let ResourceTemplateContent::Hook { config } = &mut template.content else {
        panic!()
    };
    assert_eq!(config.timeout_seconds, Some(3));
    config.event = "PostToolUse".into();
    config.command = "review-after".into();
    execute(Command::SaveResourceTemplate {
        template: template.clone(),
    });
    let updated = read();
    assert_eq!(updated["hooks"]["PreToolUse"], json!([other]));
    assert_eq!(
        updated["hooks"]["PostToolUse"][0]["hooks"][0]["command"],
        "review-after"
    );
    // Another template cannot acquire the same slot, even when its bytes match.
    template.name = "copy".into();
    template.id.clear();
    let Response::SaveResourceTemplate(copy) = execute(Command::SaveResourceTemplate { template })
    else {
        panic!()
    };
    let Response::ApplyResourceTemplate(reports) = execute(Command::ApplyResourceTemplate {
        template_id: copy.summary.id,
        targets: vec![TemplateApplyTarget {
            runtime_id: runtime_id.into(),
            overwrite: true,
        }],
    }) else {
        panic!()
    };
    assert!(matches!(
        reports[0].outcome,
        TemplateApplyOutcome::Failed { .. }
    ));
    let Response::ReadResourceCatalog(catalog) = execute(Command::ReadResourceCatalog) else {
        panic!()
    };
    assert!(
        catalog
            .statuses
            .iter()
            .any(|s| s.template_id == id && s.state == ResourceSyncState::Synced)
    );
    execute(Command::ResolveResourceBinding {
        runtime_id: runtime_id.into(),
        template_id: id,
        resolution: ResourceBindingResolution::Remove,
    });
    assert_eq!(read(), json!({"hooks":{"PreToolUse":[other]}}));
    app.close(true).unwrap();
}
