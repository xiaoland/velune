use super::*;

#[test]
fn scheduled_save_and_send_reject_the_same_observed_effort() {
    use crate::{ScheduledTarget, ScheduledTask, ScheduledTaskStatus};

    let root = velune_test_support::TempRoot::new("scheduled-observed-effort");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.upsert_legacy_harness(
        serde_json::from_value(serde_json::json!({
            "id": "codex", "name": "Synthetic Codex", "enabled": true,
            "typeId": "codex-0.166", "gatewayId": "default",
            "settings": {
                "binary": "/usr/bin/false", "nodeBinary": "/usr/bin/false",
                "agentDir": root.dir("native")
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let runtime = core
        .resolve_runtime_address("codex")
        .require_configured()
        .unwrap()
        .instance()
        .clone();
    let model = ModelSelection::Native {
        provider_id: None,
        model_id: "synthetic".into(),
    };
    let execution = core.resolve_runtime_execution(&runtime).unwrap();
    let key = CatalogKey {
        source: Some(core.runtime_source_key(&runtime).unwrap()),
        space: None,
        agent: None,
        catalog_model: None,
    };
    let identity = Identity::new(&runtime, &execution, &key);
    core.model_catalogs.borrow_mut().insert(
        key,
        identity,
        vec![RuntimeModel {
            selection: model.clone(),
            name: "Synthetic".into(),
            reasoning_efforts: vec!["medium".into()],
            provider_model_id: None,
            is_default: true,
            managed_unavailable: None,
        }],
        None,
    );
    let turn = crate::ComposedTurn {
        text: "Synthetic prompt".into(),
        effort: Some("high".into()),
        permission_mode: None,
        attachments: vec![],
        ignore_daily_limit: false,
    };
    let send = core.resolve_turn_request("codex", "codex:draft", Some(&model), &turn);
    let send_failure = match send {
        Err(error) => crate::Failure::from(error).into_details(),
        Ok(_) => panic!("send accepted unsupported effort"),
    };
    for purpose in [TurnPurpose::Start, TurnPurpose::Restart, TurnPurpose::Edit] {
        let result = core.resolve_resume_options(
            &runtime,
            "codex:draft",
            Some(&model),
            turn.effort.clone(),
            None,
            purpose,
        );
        let error = match result {
            Err(error) => crate::Failure::from(error).into_details(),
            Ok(_) => panic!("resume accepted unsupported effort"),
        };
        assert_eq!(error.failure_class, send_failure.failure_class);
        assert_eq!(error.code, send_failure.code);
    }
    let task = ScheduledTask {
        id: String::new(),
        revision: 0,
        name: "Synthetic schedule".into(),
        prompt: turn.text.clone(),
        rrule: "FREQ=DAILY".into(),
        time_zone: "Asia/Shanghai".into(),
        status: ScheduledTaskStatus::Paused,
        target: ScheduledTarget::NewConversation {
            runtime_id: "codex".into(),
            working_directories: vec![],
            worktree: false,
        },
        model: Some(model.clone()),
        effort: turn.effort.clone(),
        permission_mode: None,
        notify_only_failures: false,
        next_run_at_unix_ms: None,
        source: None,
        issue: None,
    };
    let save = core.save_scheduled_task(task.clone());
    let save_failure =
        crate::Failure::from(save.expect_err("schedule accepted unsupported effort"))
            .into_details();
    assert_eq!(save_failure.failure_class, send_failure.failure_class);
    assert_eq!(save_failure.code, send_failure.code);
    // A real failed native refresh cannot turn the old medium-only list into a reason to
    // block high on send, edit, or the queue preview.
    let failed = core
        .read_runtime_model_observation("codex", None, None, None, RuntimeModelReadMode::Refresh)
        .unwrap();
    assert!(failed.last_good.is_some() && failed.failure.is_some());
    assert!(failed.fresh_models().is_none());
    for purpose in [
        TurnPurpose::Start,
        TurnPurpose::QueuePreview,
        TurnPurpose::Edit,
    ] {
        let resolved = core
            .resolve_turn_request_for("codex", "codex:draft", Some(&model), &turn, purpose)
            .unwrap();
        assert_eq!(resolved.effort(), Some("high"));
    }
    core.save_scheduled_task(task.clone()).unwrap();
    core.model_catalogs.borrow_mut().invalidate();
    let unobserved = core
        .resolve_turn_request("codex", "codex:draft", Some(&model), &turn)
        .unwrap();
    assert_eq!(unobserved.effort(), Some("high"));
    core.save_scheduled_task(task).unwrap();
    let unset = core
        .resolve_turn_request(
            "codex",
            "codex:draft",
            None,
            &crate::ComposedTurn {
                effort: None,
                ..turn.clone()
            },
        )
        .unwrap();
    assert!(unset.effort().is_none());
    assert!(unset.permission_mode().is_none());

    let mut configured = runtime;
    configured
        .set_default_permission(velune_application_api::AgentPermissionDefault::Fixed {
            mode: "full-access".into(),
        })
        .unwrap();
    let unspecified = crate::ComposedTurn {
        effort: None,
        ..turn
    };
    let cold = core
        .resolve_sending_options(&configured, None, "codex:unopened", None, &unspecified)
        .unwrap();
    assert!(cold.permission_mode().is_none());
    let draft = core
        .resolve_sending_options(
            &configured,
            None,
            "draft:new-conversation",
            None,
            &unspecified,
        )
        .unwrap();
    assert_eq!(draft.permission_mode(), Some("full-access"));
}
