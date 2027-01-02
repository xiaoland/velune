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
            reasoning_efforts: Some(vec!["medium".into()]),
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

/// A catalog's observation, rather than the presence of an array in a reply,
/// governs both the picker and all paths that prepare a turn.
#[test]
fn effort_observation_admits_the_same_explicit_choice_in_preview_and_prepare() {
    use std::time::{Duration, Instant};
    use velune_application_api::{
        EffortStatus, TurnChoice, effort_status, resolve_observed_next_turn,
    };

    let root = velune_test_support::TempRoot::new("effort-observation-admission");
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
            "settings": { "binary": "/usr/bin/false", "nodeBinary": "/usr/bin/false",
                "agentDir": root.dir("native") }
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
    let selection = ModelSelection::Native {
        provider_id: None,
        model_id: "one".into(),
    };
    let key = CatalogKey {
        source: Some(core.runtime_source_key(&runtime).unwrap()),
        space: None,
        agent: None,
        catalog_model: None,
    };
    let identity = Identity::new(
        &runtime,
        &core.resolve_runtime_execution(&runtime).unwrap(),
        &key,
    );
    let clock = Instant::now();
    let choice = TurnChoice {
        model: Some(selection.clone()),
        effort: Some("high".into()),
        ..Default::default()
    };
    let turn = crate::ComposedTurn {
        text: "try".into(),
        effort: choice.effort.clone(),
        permission_mode: None,
        attachments: Vec::new(),
        ignore_daily_limit: false,
    };
    let row = |levels| RuntimeModel {
        selection: selection.clone(),
        name: "One".into(),
        reasoning_efforts: levels,
        provider_model_id: None,
        is_default: true,
        managed_unavailable: None,
    };
    for (step, expected, admitted) in [
        ("unread", EffortStatus::Unread, true),
        ("omitted", EffortStatus::Unread, true),
        ("empty", EffortStatus::Empty, false),
        ("known", EffortStatus::Ready, false),
        ("expired", EffortStatus::Retained, true),
        ("failed", EffortStatus::Failed, true),
    ] {
        let (at, ms) = if matches!(step, "expired" | "failed") {
            (clock + Duration::from_secs(1), 2000)
        } else {
            (clock, 1000)
        };
        core.set_catalog_clock((at, ms));
        match step {
            "omitted" => core.model_catalogs.borrow_mut().insert(
                key.clone(),
                identity.clone(),
                vec![row(None)],
                None,
            ),
            "empty" => core.model_catalogs.borrow_mut().insert(
                key.clone(),
                identity.clone(),
                vec![row(Some(vec![]))],
                None,
            ),
            "known" => core.model_catalogs.borrow_mut().insert(
                key.clone(),
                identity.clone(),
                vec![row(Some(vec!["low".into()]))],
                None,
            ),
            "failed" => {
                let mut cache = core.model_catalogs.borrow_mut();
                let attempt = cache.begin(&key, &identity);
                cache.settle(
                    &identity,
                    attempt,
                    Err(crate::Failure::new(
                        velune_application_api::FailureClass::Unavailable,
                        "synthetic offline",
                    )),
                    None,
                );
            }
            _ => {}
        }
        let catalog = core
            .observed_model_catalog(&runtime, None, None, None)
            .unwrap();
        let mut input = core
            .conversation_next_turn_input(&runtime, None, None, Some(choice.clone()))
            .unwrap();
        input.known_efforts = Some(core.effort_observation(&runtime, None, None, Some(&selection)));
        let next = resolve_observed_next_turn(input, Some(catalog));
        assert_eq!(
            effort_status(next.effort_observation.clone()),
            expected,
            "{step}"
        );
        assert_eq!(next.can_start, admitted, "{step}");
        assert_eq!(next.model.as_ref(), Some(&selection), "{step}");
        assert_eq!(next.effective_effort.as_deref(), Some("high"), "{step}");
        if matches!(step, "expired" | "failed") {
            assert_eq!(next.efforts, ["low"], "{step}");
            let evidence = next.effort_observation.as_ref().unwrap();
            assert_eq!(evidence.observed_at_ms, Some(1000));
            if step == "failed" {
                assert_eq!(
                    evidence.failure.as_ref().unwrap().cause.message,
                    "synthetic offline"
                );
            }
        }
        for purpose in [
            TurnPurpose::Start,
            TurnPurpose::QueuePreview,
            TurnPurpose::Edit,
            TurnPurpose::Restart,
        ] {
            let prepared = core.resolve_turn_request_for(
                &runtime.id,
                "codex:draft",
                Some(&selection),
                &turn,
                purpose,
            );
            assert_eq!(prepared.is_ok(), admitted, "{step}");
            if let Ok(prepared) = prepared {
                assert_eq!(prepared.effort(), Some("high"), "{step}");
                assert_eq!(prepared.selection(), Some(&selection), "{step}");
            }
        }
    }
}

#[test]
fn cohub_effort_observation_stays_in_its_space() {
    use velune_application_api::{TurnChoice, resolve_observed_next_turn};
    let root = velune_test_support::TempRoot::new("cohub-effort-space");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.upsert_legacy_harness(serde_json::from_value(serde_json::json!({
        "id":"cloud","name":"Cloud","enabled":true,"typeId":"cohub-10","gatewayId":"default",
        "settings":{"binary":"/usr/bin/false","nodeBinary":"/usr/bin/false","agentDir":root.dir("native")}
    })).unwrap()).unwrap();
    let runtime = core
        .resolve_runtime_address("cloud")
        .require_configured()
        .unwrap()
        .instance()
        .clone();
    let selection = ModelSelection::Native {
        provider_id: None,
        model_id: "same".into(),
    };
    let clock = std::time::Instant::now();
    core.set_catalog_clock((clock, 1000));
    for (space, levels) in [("a", vec!["low".into()]), ("b", vec!["high".into()])] {
        let key = CatalogKey {
            source: Some(core.runtime_source_key(&runtime).unwrap()),
            space: Some(space.into()),
            agent: None,
            catalog_model: None,
        };
        let identity = Identity::new(
            &runtime,
            &core.resolve_runtime_execution(&runtime).unwrap(),
            &key,
        );
        core.model_catalogs.borrow_mut().insert(
            key,
            identity,
            vec![RuntimeModel {
                selection: selection.clone(),
                name: "Same".into(),
                reasoning_efforts: Some(levels),
                is_default: true,
                provider_model_id: None,
                managed_unavailable: None,
            }],
            None,
        );
    }
    for (space, allowed) in [("a", false), ("b", true)] {
        let conversation = format!("cloud:{space}/session");
        let mut input = core
            .conversation_next_turn_input(
                &runtime,
                None,
                None,
                Some(TurnChoice {
                    model: Some(selection.clone()),
                    effort: Some("high".into()),
                    ..Default::default()
                }),
            )
            .unwrap();
        input.known_efforts =
            Some(core.effort_observation(&runtime, None, Some(&conversation), Some(&selection)));
        let other = if space == "a" { "b" } else { "a" };
        let mismatched = core
            .observed_model_catalog(&runtime, Some(other.into()), None, None)
            .unwrap();
        let preview = resolve_observed_next_turn(input, Some(mismatched));
        assert_eq!(preview.can_start, allowed);
        assert_eq!(
            preview.effort_observation.unwrap().space.as_deref(),
            Some(space)
        );
        assert_eq!(
            core.resolve_target_effort(
                &runtime,
                None,
                &conversation,
                Some(&selection),
                Some("high")
            )
            .is_ok(),
            allowed
        );
    }
}
