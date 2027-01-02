use super::*;
use crate::conversation::TurnSettings;

#[cfg(unix)]
#[test]
fn omitted_effort_leaves_the_native_default_even_with_a_composer_last_choice() {
    use super::super::execution::gateway_execution_tests::{provider, save};
    use velune_application_api::{ModelEfforts, RuntimeComposerChoices, TurnChoice};

    let root = velune_test_support::TempRoot::new("submitted-effort-default");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let mut draft = provider("reasoning", "http://127.0.0.1:1/v1");
    draft.models[0].reasoning_levels = Some(vec!["medium".into(), "high".into()]);
    save(core, draft, "synthetic-test");
    let runtime = RuntimeInstance {
        id: "pi".into(),
        enabled: true,
        name: "Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "default".into(),
        settings: Default::default(),
    };
    let selection = ModelSelection::Managed {
        model_record_key: "reasoning".into(),
    };
    core.composer_choices.runtimes.push(RuntimeComposerChoices {
        runtime_id: runtime.id.clone(),
        runtime_type: runtime.type_id,
        last_chosen: TurnChoice {
            model: Some(selection.clone()),
            effort: Some("high".into()),
            permission_mode: None,
        },
    });
    let mut input = core
        .conversation_next_turn_input(&runtime, None, None, None)
        .unwrap();
    input.known_efforts = Some(
        ModelEfforts::new(
            input.runtime_id.clone(),
            Some(selection.clone()),
            velune_application_api::EffortSource::NativeCatalog,
        )
        .known(Some(vec!["medium".into(), "high".into()]), 1),
    );
    let next = velune_application_api::resolve_next_turn(input);
    assert_eq!(next.effective_effort.as_deref(), Some("high"));
    assert_eq!(
        core.resolve_target_effort(&runtime, None, "pi:draft", Some(&selection), Some("medium"))
            .unwrap()
            .as_deref(),
        Some("medium"),
    );
    assert_eq!(
        core.resolve_target_effort(&runtime, None, "pi:draft", Some(&selection), None)
            .unwrap(),
        None,
    );
}

/// Turning one provider off must not empty the catalog or stop Pi from starting on another.
#[cfg(unix)]
#[test]
fn a_disabled_provider_leaves_the_other_managed_models_usable() {
    use super::super::{
        execution::gateway_execution_tests::{provider, save},
        pi_composition::PiManagedModel,
    };
    use velune_application_api::ManagedModelUnavailableReason;

    let root = velune_test_support::TempRoot::new("disabled-provider-catalog");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    for key in ["running", "stopped"] {
        let mut draft = provider(key, "http://127.0.0.1:1/v1");
        draft.models[0].reasoning_levels = Some(vec!["medium".into(), "high".into()]);
        save(core, draft, "synthetic-test");
    }
    let stopped_alias = core.gateways[0].pi_binding_id("stopped", 0).unwrap();
    core.gateways[0]
        .providers
        .iter_mut()
        .find(|provider| provider.id == "stopped")
        .unwrap()
        .enabled = false;
    let runtime = RuntimeInstance {
        id: "pi".into(),
        enabled: true,
        name: "Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "default".into(),
        settings: Default::default(),
    };

    let models = core.with_managed_models(&runtime, Vec::new()).unwrap();
    let reason = |key: &str| {
        models
            .iter()
            .find(|model| {
                model.selection
                    == ModelSelection::Managed {
                        model_record_key: key.into(),
                    }
            })
            .unwrap()
            .managed_unavailable
    };
    assert_eq!(reason("running"), None);
    assert_eq!(
        reason("stopped"),
        Some(ManagedModelUnavailableReason::ProviderDisabled)
    );
    assert!(PiManagedModel::resolve(&core.gateways[0], "running").is_ok());
    assert!(PiManagedModel::resolve(&core.gateways[0], "stopped").is_err());
    assert_eq!(
        core.gateways[0].pi_binding_id("stopped", 0).unwrap(),
        stopped_alias,
        "history written before the switch still names its model"
    );
}

#[cfg(unix)]
#[test]
fn turn_model_pair_agrees_in_history_and_next_turn() {
    use super::super::{
        composer_choices::stable_turn_key,
        execution::gateway_execution_tests::{provider, save, snapshot},
    };
    use crate::conversation::{Message, MessageBlock, MessageRole};

    let root = velune_test_support::TempRoot::new("turn-model-pairs");
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let mut managed = provider("managed", "http://127.0.0.1:1/v1");
    managed.name = "Gateway".into();
    managed.models[0].nickname = "Gateway model".into();
    save(core, managed, "synthetic-test");
    save(
        core,
        provider("other", "http://127.0.0.1:1/v1"),
        "synthetic-test",
    );
    let managed = ModelSelection::Managed {
        model_record_key: "managed".into(),
    };
    let physical = "shared-model-name";
    let native = ModelSelection::Native {
        provider_id: Some("synthetic".into()),
        model_id: physical.into(),
    };
    let original_pi_alias = core.gateways[0]
        .pi_binding_id(
            "managed",
            core.gateways[0].authentication_revision("managed"),
        )
        .unwrap();
    // A persisted routed Pi turn keeps its managed key across a gateway credential rotation.
    core.gateways[0].providers[0].authentication.generation += 1;
    let gateway_label = "Gateway model（Gateway）";
    let request = TurnSettings {
        model: Some(gateway_label.into()),
        model_selection: Some(managed.clone()),
        ..Default::default()
    };
    let mut comparisons = Vec::new();
    for (
        kind,
        id,
        user_id,
        recorded_model,
        recorded_selection,
        request,
        expected_model,
        expected_name,
    ) in [
        (
            RuntimeKind::Codex166,
            "codex",
            "user",
            physical,
            None,
            Some(&request),
            &managed,
            gateway_label,
        ),
        (
            RuntimeKind::Codex166,
            "codex-native",
            "user",
            physical,
            Some(native.clone()),
            Some(&request),
            &native,
            physical,
        ),
        (
            RuntimeKind::ClaudeCode,
            "claude",
            "00000000-0000-4000-8000-000000000001",
            physical,
            None,
            Some(&request),
            &managed,
            gateway_label,
        ),
        (
            RuntimeKind::Pi,
            "pi-managed",
            "pi:history:user:0",
            &original_pi_alias,
            Some(managed.clone()),
            None,
            &managed,
            gateway_label,
        ),
        (
            RuntimeKind::Pi,
            "pi-native",
            "pi:history:user:0",
            physical,
            Some(native.clone()),
            Some(&request),
            &native,
            physical,
        ),
    ] {
        let runtime = RuntimeInstance {
            enabled: true,
            id: id.into(),
            name: id.into(),
            type_id: kind,
            gateway_id: "default".into(),
            settings: Default::default(),
        };
        core.runtime_instances.push(runtime.clone());
        let conversation_id = format!("{id}:history");
        let mut history = snapshot(&conversation_id);
        history.conversation.runtime_id = id.into();
        history.context_runtime_id = id.into();
        history.messages.push(Message {
            completed: true,
            id: user_id.into(),
            role: MessageRole::User,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::Text {
                text: "persisted prompt".into(),
            }],
            turn_settings: Some(TurnSettings {
                model: Some(recorded_model.into()),
                model_provider: (kind == RuntimeKind::Codex166).then(|| {
                    if id == "codex-native" {
                        "synthetic"
                    } else {
                        "velune"
                    }
                    .into()
                }),
                model_selection: recorded_selection,
                ..Default::default()
            }),
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        });
        if let Some(request) = request {
            let mut requests = core.turn_requests.records().clone();
            assert!(
                requests
                    .entry(conversation_id.clone())
                    .or_default()
                    .insert(
                        stable_turn_key(kind, &conversation_id, user_id).unwrap(),
                        request.clone(),
                    )
                    .is_none()
            );
            core.turn_requests = core.repository.store_turn_requests(&requests).unwrap();
        }
        core.present_history(history, None);
        let view = core.current_snapshot().unwrap();
        let settings = view.transcript_turns[0].settings.as_ref().unwrap();
        let head = core.conversation_head().unwrap();
        let mut basis = core
            .conversation_next_turn_input(&runtime, None, Some(&head), None)
            .unwrap();
        let mut catalog: Vec<_> = basis
            .providers
            .iter()
            .flat_map(|provider| {
                provider
                    .models
                    .iter()
                    .map(|model| RuntimeModel::managed(&provider.name, model, None))
            })
            .collect();
        catalog.push(RuntimeModel {
            name: physical.into(),
            selection: native.clone(),
            reasoning_efforts: Some(Vec::new()),
            provider_model_id: None,
            is_default: true,
            managed_unavailable: None,
        });
        basis.catalog = Some(RuntimeModelCatalog::from_models(catalog));
        let next = velune_application_api::resolve_next_turn(basis);
        let matches = settings.model.as_deref() == Some(expected_name)
            && settings.model_selection.as_ref() == Some(expected_model)
            && next.model_name.as_deref() == Some(expected_name)
            && next.model.as_ref() == Some(expected_model);
        eprintln!(
            "model-pair {id}: detail={:?} {:?}; next={:?} {:?}; consistent={matches}",
            settings.model, settings.model_selection, next.model_name, next.model
        );
        let delivery = core
            .following_model_selection(id, &conversation_id, None)
            .unwrap();
        let expected_delivery = match expected_model {
            ModelSelection::Managed { .. } => Some(expected_model.clone()),
            ModelSelection::Native { .. } => None,
        };
        assert_eq!(delivery, expected_delivery);
        comparisons.push(matches);
    }
    assert_eq!(comparisons, [true; 5]);
}

#[test]
fn managed_edit_model_keeps_identity_after_history_is_named() {
    let root = std::env::temp_dir().join(format!("velune-edit-model-{}", crate::new_record_key()));
    std::fs::create_dir_all(&root).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Synthetic Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "synthetic".into(),
        settings: Default::default(),
    }];
    core.gateways = vec![GatewayConfig {
        id: "synthetic".into(),
        name: "Synthetic".into(),
        routes: Vec::new(),
        providers: vec![crate::config::ProviderDefinition {
            enabled: true,
            id: "provider".into(),
            name: "ChatGPT1".into(),
            protocol: Protocol::Responses,
            endpoint: "http://127.0.0.1:1/v1".into(),
            execution_backend: crate::config::ExecutionBackend::Http,
            request_profile: crate::config::RequestProfile::Native,
            codex_client_version: None,
            quota_source: crate::config::ProviderQuotaSource::None,
            authentication: Default::default(),
            quota_authentication: Default::default(),
            billing: Default::default(),
            budget: None,
            quota_limits: Vec::new(),
            models: vec![crate::config::ProviderModel {
                record_key: "managed-model".into(),
                provider_model_id: "gpt-6.1-sol".into(),
                nickname: "GPT-6.1-Sol".into(),
                icon: None,
                context_window: None,
                max_output_tokens: None,
                reasoning_levels: None,
                request_parameters: None,
                pi_projection: None,
            }],
        }],
    }];
    let alias = core.gateways[0].pi_binding_id("managed-model", 0).unwrap();
    let mut turns = vec![crate::conversation::TranscriptTurn {
        id: "turn".into(),
        user_message_id: "user".into(),
        segments: vec![velune_conversation::TranscriptSegment {
            is_running: false,
            shows_turn_details: true,
            id: "segment".into(),
            work_message_ids: vec![],
            work_steps: Vec::new(),
            work_status: Vec::new(),
            live: None,
            reply: Some(velune_conversation::TranscriptBlockRange {
                id: "reply".into(),
                message_id: "reply".into(),
                start: 0,
                end: 1,
            }),
        }],
        duration_ms: None,
        is_running: false,
        can_fork: false,
        outcome: Some(crate::conversation::TurnOutcome::Completed),
        usage: None,
        settings: Some(TurnSettings {
            runtime_id: Some("pi".into()),
            model: Some(alias),
            ..Default::default()
        }),
    }];
    core.name_turn_models(&mut turns, &Default::default(), "", &Default::default());
    let settings = turns[0].settings.as_ref().unwrap();
    assert_eq!(settings.model.as_deref(), Some("GPT-6.1-Sol（ChatGPT1）"));
    assert_eq!(
        settings.model_selection,
        Some(ModelSelection::Managed {
            model_record_key: "managed-model".into()
        }),
        "a display label must not erase the managed identity needed by the editor"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn name_turn_models_caches_pi_aliases_skips_non_aliases_and_invalidates_on_gateway_change() {
    let root = std::env::temp_dir().join(format!("velune-name-models-{}", crate::new_record_key()));
    std::fs::create_dir_all(&root).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Synthetic Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "synthetic".into(),
        settings: Default::default(),
    }];
    core.gateways = vec![GatewayConfig {
        id: "synthetic".into(),
        name: "Synthetic".into(),
        routes: Vec::new(),
        providers: vec![
            crate::config::ProviderDefinition {
                enabled: true,
                id: "openai".into(),
                name: "ChatGPT1".into(),
                protocol: Protocol::Responses,
                endpoint: "http://127.0.0.1:1/v1".into(),
                execution_backend: crate::config::ExecutionBackend::Http,
                request_profile: crate::config::RequestProfile::Native,
                codex_client_version: None,
                quota_source: crate::config::ProviderQuotaSource::None,
                authentication: Default::default(),
                quota_authentication: Default::default(),
                billing: Default::default(),
                budget: None,
                quota_limits: Vec::new(),
                models: vec![crate::config::ProviderModel {
                    record_key: "openai-model".into(),
                    provider_model_id: "gpt-6.2-sol".into(),
                    nickname: "GPT-6.2 Sol".into(),
                    icon: None,
                    context_window: None,
                    max_output_tokens: None,
                    reasoning_levels: None,
                    request_parameters: None,
                    pi_projection: None,
                }],
            },
            crate::config::ProviderDefinition {
                enabled: true,
                id: "gemini".into(),
                name: "Google".into(),
                protocol: Protocol::Gemini,
                endpoint: "http://127.0.0.1:1/v1beta".into(),
                execution_backend: crate::config::ExecutionBackend::Http,
                request_profile: crate::config::RequestProfile::Native,
                codex_client_version: None,
                quota_source: crate::config::ProviderQuotaSource::None,
                authentication: Default::default(),
                quota_authentication: Default::default(),
                billing: Default::default(),
                budget: None,
                quota_limits: Vec::new(),
                models: vec![crate::config::ProviderModel {
                    record_key: "gemini-model".into(),
                    provider_model_id: "gemini-flash-latest".into(),
                    nickname: "Gemini Flash".into(),
                    icon: None,
                    context_window: None,
                    max_output_tokens: None,
                    reasoning_levels: None,
                    request_parameters: None,
                    pi_projection: None,
                }],
            },
        ],
    }];
    let openai_alias = core.gateways[0].pi_binding_id("openai-model", 0).unwrap();
    let gemini_alias = core.gateways[0].pi_binding_id("gemini-model", 0).unwrap();
    assert!(openai_alias.starts_with("vln_"));
    assert!(gemini_alias.contains("--vln_"));

    let make_turn = |id: &str, model: &str| crate::conversation::TranscriptTurn {
        id: id.into(),
        user_message_id: format!("user-{id}"),
        segments: vec![velune_conversation::TranscriptSegment {
            is_running: false,
            shows_turn_details: true,
            id: "segment".into(),
            work_message_ids: vec![],
            work_steps: Vec::new(),
            work_status: Vec::new(),
            live: None,
            reply: Some(format!("reply-{id}")).map(|message_id: String| {
                velune_conversation::TranscriptBlockRange {
                    id: message_id.clone(),
                    message_id,
                    start: 0,
                    end: 1,
                }
            }),
        }],
        duration_ms: None,
        is_running: false,
        can_fork: false,
        outcome: Some(crate::conversation::TurnOutcome::Completed),
        usage: None,
        settings: Some(TurnSettings {
            runtime_id: Some("pi".into()),
            model: Some(model.into()),
            ..Default::default()
        }),
    };

    let mut non_alias_turns = vec![make_turn("t0", "claude-sonnet-4")];
    core.name_turn_models(
        &mut non_alias_turns,
        &Default::default(),
        "",
        &Default::default(),
    );
    assert!(core.pi_binding_aliases.borrow().is_empty());
    assert_eq!(
        non_alias_turns[0]
            .settings
            .as_ref()
            .unwrap()
            .model
            .as_deref(),
        Some("claude-sonnet-4")
    );

    let mut turns = vec![
        make_turn("t1", &openai_alias),
        make_turn("t2", &gemini_alias),
    ];
    core.name_turn_models(&mut turns, &Default::default(), "", &Default::default());
    assert_eq!(core.pi_binding_aliases.borrow().len(), 1);
    assert_eq!(
        turns[0].settings.as_ref().unwrap().model.as_deref(),
        Some("GPT-6.2 Sol（ChatGPT1）")
    );
    assert_eq!(
        turns[1].settings.as_ref().unwrap().model.as_deref(),
        Some("Gemini Flash（Google）")
    );

    core.gateways[0].providers[0].authentication.generation = 2;
    let updated_alias = core.gateways[0].pi_binding_id("openai-model", 2).unwrap();
    assert_ne!(updated_alias, openai_alias);
    let mut stale_and_updated = vec![
        make_turn("t3", &openai_alias),
        make_turn("t4", &updated_alias),
    ];
    core.name_turn_models(
        &mut stale_and_updated,
        &Default::default(),
        "",
        &Default::default(),
    );
    assert_eq!(
        stale_and_updated[0]
            .settings
            .as_ref()
            .unwrap()
            .model
            .as_deref(),
        Some(openai_alias.as_str())
    );
    assert_eq!(
        stale_and_updated[1]
            .settings
            .as_ref()
            .unwrap()
            .model
            .as_deref(),
        Some("GPT-6.2 Sol（ChatGPT1）")
    );

    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn claude_catalog_asks_the_agent_about_the_recorded_native_model() {
    use super::super::execution::gateway_execution_tests::snapshot;
    use crate::conversation::{Message, MessageBlock, MessageRole};
    use std::os::unix::fs::PermissionsExt;

    let root = velune_test_support::TempRoot::new("claude-catalog-model");
    let binary = root.join("claude");
    std::fs::write(
        &binary,
        r#"#!/usr/bin/python3
import json,pathlib,sys
if '--version' in sys.argv:
    print('2.1.358 (Claude Code)')
    sys.exit(0)
for line in sys.stdin:
    frame = json.loads(line)
    assert frame["request"]["subtype"] == "initialize"
    models = [{'value':'default','supportsEffort':True,'supportedEffortLevels':['high']},
              {'value':'legacy','supportsEffort':False}]
    for arg in sys.argv:
      if arg.startswith('--model='):
        model = arg.split('=', 1)[1]
        with pathlib.Path(__file__).with_name('probes').open('a') as probes:
            print(model, file=probes)
        levels = ['medium'] if model == 'claude-other-model' else ['low','xhigh']
        models.append({'value':model,'resolvedModel':model,'supportsEffort':True,
                       'supportedEffortLevels':levels})
    print(json.dumps({'type':'control_response','response':{'subtype':'success',
        'request_id':frame['request_id'],'response':{'models':models}}}), flush=True)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.dir("state"),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let core = &mut app.runtime;
    let runtime = RuntimeInstance {
        id: "test-claude".into(),
        name: "Synthetic Claude".into(),
        enabled: true,
        type_id: RuntimeKind::ClaudeCode,
        gateway_id: "default".into(),
        settings: [
            ("binary".into(), binary.to_string_lossy().into_owned()),
            (
                "agentDir".into(),
                root.path().to_string_lossy().into_owned(),
            ),
        ]
        .into(),
    };
    core.runtime_instances.push(runtime.clone());
    let model = ModelSelection::Native {
        provider_id: None,
        model_id: "claude-new-model".into(),
    };
    let conversation = "test-claude:00000000-0000-4000-8000-000000000001";
    let mut view = snapshot(conversation);
    view.conversation.runtime_id = runtime.id.clone();
    view.context_runtime_id = runtime.id.clone();
    view.messages.push(Message {
        id: "00000000-0000-4000-8000-000000000002".into(),
        role: MessageRole::User,
        completed: true,
        turn_settings: Some(TurnSettings {
            runtime_id: Some(runtime.id.clone()),
            model: Some("claude-new-model".into()),
            model_selection: Some(model.clone()),
            ..Default::default()
        }),
        blocks: vec![MessageBlock::Text {
            text: "Synthetic prior turn".into(),
        }],
        timestamp_unix_ms: None,
        timestamp_is_observed: false,
        turn_usage: None,
        branch_point: None,
        agent_source: None,
        phase: None,
        delivery: Default::default(),
    });
    let base = core.runtime_models(runtime.id.clone()).unwrap();
    assert!(base.iter().all(|row| row.selection != model));
    let levels = |models: &[RuntimeModel], selection: &ModelSelection| {
        models
            .iter()
            .find(|row| &row.selection == selection)
            .and_then(|row| row.reasoning_efforts.clone())
    };
    let new_turn = core
        .runtime_models_for(&runtime.id, None, None, Some("claude-new-model"))
        .unwrap();
    assert_eq!(
        levels(new_turn.as_slice(), &model),
        Some(vec!["low".into(), "xhigh".into()]),
        "a first turn must get the levels for the chosen default even without history"
    );

    core.session.set_history(view);
    let continued = core
        .runtime_models_for(&runtime.id, Some(conversation), None, None)
        .unwrap();
    assert_eq!(
        levels(continued.as_slice(), &model),
        Some(vec!["low".into(), "xhigh".into()]),
        "continuing the recorded model reuses the same capability query"
    );
    let replacement = ModelSelection::Native {
        provider_id: None,
        model_id: "claude-other-model".into(),
    };
    let changed = core
        .runtime_models_for(
            &runtime.id,
            Some(conversation),
            None,
            Some("claude-other-model"),
        )
        .unwrap();
    assert_eq!(
        levels(changed.as_slice(), &replacement),
        Some(vec!["medium".into()]),
        "an explicit next-turn model takes precedence over the conversation history"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("probes")).unwrap(),
        "claude-new-model\nclaude-other-model\n",
        "a model's capabilities are shared across drafts and existing conversations"
    );
    for (selected, level, accepted) in [
        (&replacement, "medium", true),
        (&replacement, "xhigh", false),
        (&model, "xhigh", true),
        (&model, "high", false),
    ] {
        let head = core.conversation_head().unwrap();
        let mut input = core
            .next_turn_defaults(&runtime, None, Some(&head))
            .unwrap();
        input.kept = Some(velune_application_api::TurnChoice {
            model: Some(selected.clone()),
            effort: Some(level.into()),
            ..Default::default()
        });
        input.known_efforts =
            Some(core.effort_observation(&runtime, None, Some(conversation), Some(selected)));
        let next = velune_application_api::resolve_next_turn(input);
        assert_eq!(next.can_start, accepted);
        assert_eq!(
            next.effort_observation.unwrap().catalog_model.as_deref(),
            match selected {
                ModelSelection::Native { model_id, .. } => Some(model_id.as_str()),
                _ => None,
            }
        );
        assert_eq!(
            core.resolve_target_effort(&runtime, None, conversation, Some(selected), Some(level))
                .is_ok(),
            accepted
        );
    }
    assert!(
        core.runtime_models(runtime.id)
            .unwrap()
            .iter()
            .all(|row| row.selection != model)
    );
}
