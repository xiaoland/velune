use super::*;
use serde_json::Value;
use velune_application_api as api;
use velune_test_support::TempRoot;

#[test]
fn a_blocked_remote_composer_plan_is_written_to_the_client_log() {
    let root = TempRoot::new("composer-plan-log");
    let telemetry = VeluneTelemetry::open(BindingTelemetryOptions {
        home_directory: root.to_string_lossy().into_owned(),
        platform: "ios".into(),
        version: "0.0.0".into(),
        development_profile: None,
        run_id: None,
        local_logs: true,
    })
    .unwrap();
    let conversation_id = "synthetic-private-address";
    let mut basis = ComposerTargetBasis {
        request: api::ComposerTargetRequest {
            runtime_id: "claude".into(),
            conversation_id: Some(conversation_id.into()),
        },
        owner_id: "test-device".into(),
        context: api::ComposerContextKey::Conversation {
            owner_id: "test-device".into(),
            conversation_id: conversation_id.into(),
        },
        default_runtime_id: "claude".into(),
        input: api::NextTurnInput {
            runtime_id: "claude".into(),
            conversation_runtime_id: Some("claude".into()),
            runtime_type: None,
            providers: vec![],
            catalog: None,
            known_efforts: None,
            permission_options: None,
            turn_settings: vec![],
            same_account_model_keys: Vec::new(),
            model_record_key: None,
            kept: None,
            runtime_choices: None,
            agent_permission: None,
            new_conversation: api::config::NewConversationChoice::default(),
            routes: vec![],
        },
        history_input: None,
    };
    let failed = Some(api::RuntimeModelCatalog {
        failure: Some(api::RuntimeModelReadFailure {
            cause: api::Failure::new(api::FailureClass::Unavailable, "offline"),
            at_ms: 1,
        }),
        ..Default::default()
    });
    let mut choices = ComposerTargetChoices {
        choice_edited: true,
        choices: vec![api::ComposerRuntimeChoice {
            owner_id: "test-device".into(),
            runtime_id: "claude".into(),
            choice: api::TurnChoice {
                effort: Some("high".into()),
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    let unknown = telemetry
        .resolve_composer_plan(basis.clone(), choices.clone(), failed.clone(), false)
        .unwrap();
    assert!(unknown.next.can_start);
    basis.input.known_efforts = Some(
        api::ModelEfforts::new(
            basis.input.runtime_id.clone(),
            None,
            velune_application_api::EffortSource::NativeCatalog,
        )
        .known(Some(vec!["low".into()]), 1),
    );
    let continued = telemetry.resolve_composer_plan(basis.clone(), choices.clone(), failed, false);
    assert!(continued.unwrap().next.can_start);
    let selection = api::conversation::ModelSelection::Native {
        provider_id: None,
        model_id: "existing".into(),
    };
    choices.choices[0].choice.model = Some(selection.clone());
    let fresh = Some(api::RuntimeModelCatalog {
        last_good: Some(api::RuntimeModelKnown {
            models: vec![api::RuntimeModel {
                selection,
                name: "Existing".into(),
                reasoning_efforts: Some(vec!["low".into()]),
                provider_model_id: None,
                is_default: false,
                managed_unavailable: None,
            }],
            observed_at_ms: 1,
            fresh: true,
        }),
        ..Default::default()
    });
    // A refresh recomputes the plan; the same confirmed block must not be logged again.
    for _ in 0..3 {
        let blocked =
            telemetry.resolve_composer_plan(basis.clone(), choices.clone(), fresh.clone(), false);
        assert!(!blocked.unwrap().next.can_start);
    }
    let allowed = telemetry.resolve_composer_plan(basis, Default::default(), fresh, false);
    assert!(allowed.unwrap().next.can_start);
    assert!(telemetry.flush());

    let records: Vec<_> = std::fs::read_dir(root.join("logs"))
        .unwrap()
        .filter_map(|file| std::fs::read_to_string(file.unwrap().path()).ok())
        .flat_map(|file| {
            file.lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|record| record["fields"]["event"] == "composer_plan_blocked")
                .collect::<Vec<_>>()
        })
        .collect();
    let [record] = records.as_slice() else {
        panic!("expected one event for the blocked decision, got {records:?}");
    };
    let fields = &record["fields"];
    assert_eq!(fields["composer.model.source"], "explicit");
    assert_eq!(fields["composer.effort.explicit"], true);
    assert_eq!(fields["composer.catalog.state"], "ready");
    assert_eq!(fields["composer.admitted"], false);
    assert_eq!(fields["composer.block.reason"], "effort_unavailable");
    let address = fields["composer.conversation"].as_str().unwrap();
    assert_eq!(address.len(), 16);
    assert!(address.bytes().all(|digit| digit.is_ascii_hexdigit()));
    assert!(!record.to_string().contains(conversation_id));
    telemetry.shutdown().unwrap();
}
