use super::*;
use crate::{ModelRoute, ProviderModel, RoutingStrategy, RuntimeKind};

pub(super) fn native(id: &str) -> ModelSelection {
    ModelSelection::Native {
        provider_id: None,
        model_id: id.into(),
    }
}

fn managed(key: &str) -> ModelSelection {
    ModelSelection::Managed {
        model_record_key: key.into(),
    }
}

pub(super) fn model(selection: ModelSelection, name: &str, efforts: &[&str]) -> RuntimeModel {
    RuntimeModel {
        selection,
        name: name.into(),
        provider_model_id: None,
        reasoning_efforts: Some(efforts.iter().map(|level| level.to_string()).collect()),
        is_default: false,
        managed_unavailable: None,
    }
}

fn turn(settings: TurnSettings) -> TranscriptTurn {
    TranscriptTurn {
        id: "turn".into(),
        user_message_id: "user".into(),
        segments: vec![velune_conversation::TranscriptSegment {
            is_running: false,
            shows_turn_details: true,
            id: "segment".into(),
            work_message_ids: Vec::new(),
            work_steps: Vec::new(),
            work_status: Vec::new(),
            live: None,
            reply: None,
        }],
        duration_ms: None,
        is_running: false,
        can_fork: false,
        outcome: None,
        settings: Some(settings),
        usage: None,
    }
}

fn on(runtime: &str, model: &str) -> TurnSettings {
    TurnSettings {
        runtime_id: Some(runtime.into()),
        model: Some(model.into()),
        model_selection: Some(native(model)),
        ..TurnSettings::default()
    }
}

fn provider() -> ProviderSummary {
    ProviderSummary {
        id: "provider".into(),
        name: "Provider".into(),
        protocol: crate::Protocol::ChatCompletions,
        endpoint: "https://example.invalid".into(),
        execution_backend: crate::ExecutionBackend::Http,
        request_profile: crate::RequestProfile::Native,
        codex_client_version: None,
        authentication_source: crate::ProviderAuthenticationSource::ApiKey,
        quota_source: crate::ProviderQuotaSource::None,
        authentication: crate::ProviderAuthenticationDescription {
            method: crate::AuthenticationMethod::ApiKey,
            configured: true,
            account_label: None,
            provenance: None,
            actions: Vec::new(),
            disclosure: None,
            linked_login: None,
        },
        authentication_generations: None,
        quota_authentication: crate::QuotaAuthenticationDescription {
            configured: false,
            binding_confirmed: false,
        },
        budget: None,
        quota_limits: Vec::new(),
        enabled: true,
        models: vec![ProviderModel {
            record_key: "key".into(),
            provider_model_id: "gpt".into(),
            nickname: String::new(),
            icon: None,
            context_window: None,
            max_output_tokens: None,
            reasoning_levels: None,
            request_parameters: None,
        }],
    }
}

pub(super) fn input(
    catalog: Option<Vec<RuntimeModel>>,
    turns: Vec<TranscriptTurn>,
) -> NextTurnInput {
    let conversation_runtime_id = turns
        .last()
        .and_then(|turn| turn.settings.as_ref())
        .and_then(|settings| settings.runtime_id.clone());
    NextTurnInput {
        runtime_id: "runtime".into(),
        runtime_type: Some(runtime_type()),
        providers: vec![provider()],
        catalog: catalog.map(crate::RuntimeModelCatalog::from_models),
        known_efforts: None,
        permission_options: None,
        turn_settings: turns.into_iter().filter_map(|turn| turn.settings).collect(),
        conversation_runtime_id,
        same_account_model_keys: Vec::new(),
        model_record_key: None,
        kept: None,
        runtime_choices: None,
        agent_permission: None,
        new_conversation: NewConversationChoice::LastChosen,
        routes: Vec::new(),
    }
}

pub(crate) fn runtime_type() -> RuntimeTypeDescriptor {
    RuntimeTypeDescriptor {
        id: RuntimeKind::Codex166,
        family_id: String::new(),
        compatible_versions: String::new(),
        can_rename_conversations: false,
        can_delete_conversations: false,
        can_side_chat: true,
        launch_options: false,
        agent_info: false,
        session_options: false,
        native_account_quota: false,
        runtime_authentication: false,
        remote_resources: false,
        supported_protocols: Vec::new(),
        supported_provider_protocols: Vec::new(),
        name: String::new(),
        fields: Vec::new(),
        permission_modes: vec![PermissionMode {
            id: "workspace-write".into(),
            label: "Workspace".into(),
            detail: String::new(),
        }],
    }
}

#[test]
fn returning_to_a_runtime_restores_its_latest_effort_and_permissions() {
    let mut settings = on("runtime", "a");
    settings.effort = Some("high".into());
    settings.permission_mode = Some("workspace-write".into());
    let mut returning = input(
        Some(vec![model(native("a"), "A", &["low", "high"])]),
        vec![turn(settings), turn(on("other", "b"))],
    );
    returning.runtime_type = Some(runtime_type());
    let next = resolve_next_turn(returning);
    assert!(next.has_current);
    assert_eq!(next.model, Some(native("a")));
    assert_eq!(next.effective_effort.as_deref(), Some("high"));
    assert_eq!(
        next.permission_mode.as_ref().map(|mode| mode.id.as_str()),
        Some("workspace-write")
    );
    assert_eq!(next.choice, TurnChoice::default());
}

#[test]
fn unknown_parts_of_the_latest_runtime_turn_do_not_revive_older_values() {
    let mut older = on("runtime", "a");
    older.effort = Some("high".into());
    older.permission_mode = Some("workspace-write".into());
    let mut returning = input(
        Some(vec![model(native("a"), "A", &["high"])]),
        vec![
            turn(older),
            turn(on("runtime", "a")),
            turn(on("other", "b")),
        ],
    );
    returning.runtime_type = Some(runtime_type());
    let next = resolve_next_turn(returning);
    assert_eq!(next.effective_effort, None);
    assert_eq!(next.current_permission_mode, None);
    assert_eq!(next.permission_mode, None);
}

#[test]
fn sparse_history_does_not_inherit_effort_from_other_sessions() {
    for kind in [
        RuntimeKind::Pi,
        RuntimeKind::Codex166,
        RuntimeKind::ClaudeCode,
        RuntimeKind::Cohub,
    ] {
        let mut target = input(
            Some(vec![model(native("a"), "A", &["low", "medium", "high"])]),
            vec![turn(on("runtime", "a"))],
        );
        target.runtime_type.as_mut().unwrap().id = kind;
        target.runtime_choices = Some(RuntimeComposerChoices {
            runtime_id: "runtime".into(),
            runtime_type: kind,
            last_chosen: TurnChoice {
                effort: Some("high".into()),
                ..Default::default()
            },
        });
        assert_eq!(
            resolve_next_turn(target.clone())
                .effective_effort
                .as_deref(),
            None,
            "{kind:?}"
        );
        target.turn_settings[0].effort = Some("low".into());
        assert_eq!(
            resolve_next_turn(target.clone())
                .effective_effort
                .as_deref(),
            Some("low")
        );
        target.kept = Some(TurnChoice {
            effort: Some("medium".into()),
            ..Default::default()
        });
        assert_eq!(
            resolve_next_turn(target.clone())
                .effective_effort
                .as_deref(),
            Some("medium")
        );
        target.kept = None;
        target.turn_settings[0].effort = None;
        target.runtime_choices.as_mut().unwrap().runtime_id = "other".into();
        assert_eq!(resolve_next_turn(target).effective_effort.as_deref(), None);
    }
}

#[test]
fn an_unread_catalog_offers_the_gateway_models_and_keeps_the_choice() {
    let mut unread = input(None, Vec::new());
    unread.kept = Some(TurnChoice {
        model: Some(native("elsewhere")),
        effort: Some("high".into()),
        permission_mode: None,
    });
    let next = resolve_next_turn(unread);
    assert_eq!(
        next.models,
        vec![RuntimeModel {
            selection: managed("key"),
            name: "gpt（Provider）".into(),
            reasoning_efforts: None,
            provider_model_id: Some("gpt".into()),
            is_default: false,
            managed_unavailable: None,
        }]
    );
    assert_eq!(next.model, Some(native("elsewhere")));
    assert_eq!(next.model_name.as_deref(), Some("elsewhere"));
    assert!(!next.chosen_model_unavailable);
    assert_eq!(next.effective_effort.as_deref(), Some("high"));
    assert!(!next.effort_ready);
    assert!(next.can_start);
    assert_eq!(next.choice.effort.as_deref(), Some("high"));
}

#[test]
fn a_current_claude_model_the_catalog_lists_under_an_alias_comes_first() {
    let catalog = vec![model(native("opus"), "Opus", &["low", "high"])];
    let mut claude = input(Some(catalog), vec![turn(on("runtime", "claude-opus-4"))]);
    claude.runtime_type = Some(RuntimeTypeDescriptor {
        id: RuntimeKind::ClaudeCode,
        ..runtime_type()
    });
    let next = resolve_next_turn(claude);
    assert_eq!(next.models[0].name, "claude-opus-4");
    assert_eq!(next.models[0].reasoning_efforts, None);
    assert_eq!(next.model, Some(native("claude-opus-4")));
    assert_eq!(next.current_model, next.model);
    assert!(next.has_current);
}

#[test]
fn an_unlisted_current_model_elsewhere_follows_the_current_session() {
    let recorded = ModelSelection::Native {
        provider_id: Some("anthropic".into()),
        model_id: "claude-opus-5-5".into(),
    };
    let mut settings = on("runtime", "claude-opus-5-5");
    settings.model_selection = Some(recorded.clone());
    let mut default = model(native("default"), "Default", &[]);
    default.is_default = true;
    let mut cohub = input(
        Some(vec![model(native("opus"), "Opus", &[]), default]),
        vec![turn(settings)],
    );
    cohub.runtime_type = Some(RuntimeTypeDescriptor {
        id: RuntimeKind::Cohub,
        ..runtime_type()
    });
    let next = resolve_next_turn(cohub.clone());
    assert!(!next.models.iter().any(|model| model.selection == recorded));
    assert_eq!(next.current_model, None);
    assert_eq!(next.model, None);
    assert_eq!(next.model_name, None);
    cohub.runtime_choices = Some(RuntimeComposerChoices {
        runtime_id: "runtime".into(),
        runtime_type: RuntimeKind::Cohub,
        last_chosen: TurnChoice {
            model: Some(native("opus")),
            permission_mode: Some("workspace-write".into()),
            ..TurnChoice::default()
        },
    });
    let next = resolve_next_turn(cohub);
    assert_eq!(next.model, None);
    assert_eq!(next.choice, TurnChoice::default());
    assert_eq!(next.permission_mode, None);
}

#[test]
fn a_variant_recorded_by_display_name_names_the_variant() {
    let variant = velune_conversation::model_variant::codex_speed_model("gpt", "priority");
    let catalog = vec![
        model(native("gpt"), "GPT", &["high"]),
        model(native(&variant), "GPT · Priority", &["high"]),
    ];
    let next = resolve_next_turn(input(Some(catalog), vec![turn(on("runtime", &variant))]));
    assert_eq!(next.model, Some(native(&variant)));
}

#[test]
fn a_stale_recorded_name_is_not_sent_as_a_codex_model_id() {
    let catalog = vec![model(native("gpt"), "GPT", &["high"])];
    let next = resolve_next_turn(input(
        Some(catalog),
        vec![turn(on("runtime", "gpt · retired-tier"))],
    ));
    assert_eq!(next.model, None);
}

#[test]
fn a_recorded_gateway_selection_names_its_managed_model() {
    let catalog = vec![model(managed("key"), "gpt · Provider", &["medium"])];
    let mut settings = on("runtime", "gpt");
    settings.model_selection = Some(managed("key"));
    let next = resolve_next_turn(input(Some(catalog), vec![turn(settings)]));
    assert_eq!(next.model, Some(managed("key")));
    assert_eq!(next.efforts, ["medium"]);
}

mod availability;

#[test]
fn a_rejected_choice_cannot_show_or_submit_the_current_model() {
    let mut read = input(
        Some(vec![
            model(native("a"), "A", &[]),
            model(native("b"), "B", &[]),
        ]),
        vec![turn(on("runtime", "b"))],
    );
    read.kept = Some(TurnChoice {
        model: Some(native("gone")),
        ..TurnChoice::default()
    });
    let next = resolve_next_turn(read);
    assert!(next.chosen_model_unavailable);
    assert_eq!(next.current_model, Some(native("b")));
    assert_eq!(next.model, None);
    assert_eq!(next.model_name.as_deref(), Some("gone"));
    assert!(!next.effort_ready);
    assert!(next.efforts.is_empty());
}

#[test]
fn a_runtime_without_turns_starts_from_its_new_conversation_choice() {
    let mut fresh = input(Some(Vec::new()), vec![turn(on("other", "x"))]);
    fresh.runtime_choices = Some(RuntimeComposerChoices {
        runtime_id: "runtime".into(),
        runtime_type: RuntimeKind::Codex166,
        last_chosen: TurnChoice {
            effort: Some("low".into()),
            ..TurnChoice::default()
        },
    });
    let next = resolve_next_turn(fresh.clone());
    assert!(!next.has_current);
    assert_eq!(next.choice.effort.as_deref(), Some("low"));
    fresh.turn_settings.push(on("runtime", "x"));
    assert_eq!(resolve_next_turn(fresh).choice, TurnChoice::default());
}

#[test]
fn a_new_adapter_ignores_old_last_choice_but_keeps_explicit_target_choices() {
    let mut fresh = input(Some(Vec::new()), Vec::new());
    fresh.runtime_choices = Some(RuntimeComposerChoices {
        runtime_id: "runtime".into(),
        runtime_type: RuntimeKind::Acp,
        last_chosen: TurnChoice {
            effort: Some("old-type".into()),
            ..TurnChoice::default()
        },
    });
    assert_eq!(
        resolve_next_turn(fresh.clone()).choice,
        TurnChoice::default()
    );
    let explicit = TurnChoice {
        effort: Some("explicit-target".into()),
        ..TurnChoice::default()
    };
    fresh.kept = Some(explicit.clone());
    assert_eq!(resolve_next_turn(fresh.clone()).choice, explicit);
    fresh.kept = None;
    fresh.new_conversation = NewConversationChoice::Chosen {
        choice: TurnChoice {
            permission_mode: Some("workspace-write".into()),
            ..TurnChoice::default()
        },
    };
    let next = resolve_next_turn(fresh);
    assert_eq!(
        next.choice.permission_mode.as_deref(),
        Some("workspace-write")
    );
    let changed = change_next_turn(
        next,
        None,
        TurnChoiceChange::PermissionMode {
            mode: Some("workspace-write".into()),
        },
    )
    .unwrap();
    assert_eq!(
        changed.runtime_choices.unwrap().runtime_type,
        RuntimeKind::Codex166
    );
}

#[test]
fn session_options_leave_the_default_model_without_levels() {
    let mut acp = input(Some(vec![model(native("a"), "A", &["high"])]), Vec::new());
    assert_eq!(resolve_next_turn(acp.clone()).efforts, ["high"]);
    acp.runtime_type = Some(RuntimeTypeDescriptor {
        id: RuntimeKind::Acp,
        family_id: String::new(),
        compatible_versions: String::new(),
        can_rename_conversations: false,
        can_delete_conversations: false,
        launch_options: true,
        can_side_chat: false,
        agent_info: true,
        session_options: true,
        native_account_quota: false,
        runtime_authentication: false,
        remote_resources: false,
        supported_protocols: Vec::new(),
        supported_provider_protocols: Vec::new(),
        name: String::new(),
        fields: Vec::new(),
        permission_modes: Vec::new(),
    });
    let next = resolve_next_turn(acp);
    assert!(next.efforts.is_empty());
    assert!(next.effort_ready);
}

#[test]
fn first_turn_uses_the_native_default_models_levels() {
    let mut default = model(native("basic"), "Basic", &["low", "high"]);
    default.is_default = true;
    let alternate = model(native("deep"), "Deep", &["medium", "high"]);
    let next = resolve_next_turn(input(Some(vec![alternate, default]), Vec::new()));
    assert_eq!(next.model, Some(native("basic")));
    assert_eq!(next.model_name.as_deref(), Some("Basic"));
    assert_eq!(next.efforts, ["low", "high"]);
    assert_eq!(next.effective_effort.as_deref(), Some("low"));
    assert!(next.effort_ready);
}

#[test]
fn explicitly_incompatible_effort_blocks_start() {
    let mut previous = on("runtime", "old");
    previous.effort = Some("high".into());
    let mut target = input(
        Some(vec![
            model(native("old"), "Old", &["high"]),
            model(native("new"), "New", &["low", "medium"]),
        ]),
        vec![turn(previous)],
    );
    target.kept = Some(TurnChoice {
        model: Some(native("new")),
        effort: Some("high".into()),
        ..TurnChoice::default()
    });
    let next = resolve_next_turn(target);
    assert!(!next.can_start);
    assert!(next.chosen_effort_unavailable);
    assert!(next.effort_ready);
}

#[test]
fn known_effort_levels_apply_only_to_the_target_the_host_checked() {
    let mut target = input(None, Vec::new());
    target.known_efforts = Some(
        ModelEfforts::new(
            target.runtime_id.clone(),
            Some(managed("key")),
            EffortSource::NativeCatalog,
        )
        .known(Some(vec!["low".into(), "medium".into(), "high".into()]), 1),
    );
    assert!(!resolve_next_turn(target.clone()).effort_ready);
    target.kept = Some(TurnChoice {
        model: Some(managed("key")),
        ..Default::default()
    });
    let next = resolve_next_turn(target);
    assert_eq!(next.effective_effort.as_deref(), Some("medium"));
    assert!(next.effort_ready);
}

#[test]
fn a_read_catalog_supersedes_earlier_confirmed_effort_levels() {
    let mut target = input(Some(vec![model(native("a"), "A", &["low"])]), Vec::new());
    target.known_efforts = Some(
        ModelEfforts::new(
            target.runtime_id.clone(),
            Some(native("a")),
            EffortSource::NativeCatalog,
        )
        .known(Some(vec!["high".into()]), 1),
    );
    target.kept = Some(TurnChoice {
        model: Some(native("a")),
        effort: Some("high".into()),
        ..Default::default()
    });
    let next = resolve_next_turn(target);
    assert_eq!(next.efforts, ["low"]);
    assert!(!next.can_start);
    assert!(next.chosen_effort_unavailable);
}

#[test]
fn unknown_default_with_conflicting_models_can_follow_the_agent() {
    let reasoning = model(native("deep"), "Deep", &["medium"]);
    let simple = model(native("simple"), "Simple", &[]);
    let next = resolve_next_turn(input(Some(vec![reasoning, simple]), Vec::new()));
    assert_eq!(next.effective_effort, None);
    assert!(!next.effort_ready);
    assert!(next.can_start);
}

#[test]
fn following_the_current_part_is_no_choice_for_the_runtime() {
    let next = resolve_next_turn(input(
        Some(vec![model(native("a"), "A", &["high"])]),
        vec![turn(on("runtime", "a"))],
    ));
    let follow = change_next_turn(next.clone(), None, TurnChoiceChange::Effort { level: None })
        .expect("offered");
    assert_eq!(follow.runtime_choices, None);
    let chosen = change_next_turn(
        next.clone(),
        None,
        TurnChoiceChange::Effort {
            level: Some("high".into()),
        },
    )
    .expect("offered");
    assert_eq!(chosen.choice.effort.as_deref(), Some("high"));
    assert_eq!(
        chosen
            .runtime_choices
            .map(|choices| choices.last_chosen.effort),
        Some(Some("high".into()))
    );
    assert_eq!(
        change_next_turn(
            next,
            None,
            TurnChoiceChange::Effort {
                level: Some("max".into())
            }
        ),
        None
    );
}

#[test]
fn preview_and_submission_agree_when_a_kept_choice_is_unavailable() {
    let mut current = on("runtime", "a");
    current.effort = Some("high".into());
    current.permission_mode = Some("workspace-write".into());
    let mut target = input(
        Some(vec![model(native("a"), "A", &["low", "medium", "high"])]),
        vec![turn(current), turn(on("other", "b"))],
    );
    target.kept = Some(TurnChoice {
        effort: Some("max".into()),
        permission_mode: Some("unavailable".into()),
        ..Default::default()
    });
    let preview = resolve_next_turn(target.clone());
    assert_eq!(preview.choice, target.configured_choice());
    assert_eq!(preview.effective_effort.as_deref(), Some("max"));
    assert!(preview.chosen_effort_unavailable);
    assert!(!preview.can_start);
    assert_eq!(
        preview.delivery_choice.unwrap().effort.as_deref(),
        Some("max")
    );
    assert!(preview.chosen_permission_unavailable);
    assert_eq!(preview.permission_mode, None);
    assert_eq!(
        preview.current_permission_mode.unwrap().id,
        "workspace-write"
    );
    target.kept.as_mut().unwrap().permission_mode = None;
    let reset = resolve_next_turn(target);
    assert!(!reset.chosen_permission_unavailable);
    assert_eq!(reset.permission_mode.unwrap().id, "workspace-write");
}

#[test]
fn changing_models_clears_effort_in_the_turn_and_reusable_defaults() {
    let mut target = input(
        Some(vec![model(native("new"), "New", &["medium", "high"])]),
        vec![],
    );
    let last = RuntimeComposerChoices {
        runtime_id: "runtime".into(),
        runtime_type: RuntimeKind::Codex166,
        last_chosen: TurnChoice {
            model: Some(native("old")),
            effort: Some("high".into()),
            ..Default::default()
        },
    };
    target.runtime_choices = Some(last.clone());
    let update = change_next_turn(
        resolve_next_turn(target.clone()),
        Some(last),
        TurnChoiceChange::Model {
            selection: Some(native("new")),
        },
    )
    .unwrap();
    assert_eq!(update.choice.effort, None);
    assert_eq!(update.cleared_model_effort.as_deref(), Some("high"));
    assert_eq!(update.runtime_choices.unwrap().last_chosen.effort, None);
    target.kept = Some(update.choice);
    let resolved = resolve_next_turn(target);
    assert_eq!(resolved.choice.effort, None);
    assert_eq!(resolved.effective_effort.as_deref(), Some("medium"));
}

#[test]
fn a_retired_last_choice_can_only_be_replaced_for_a_reusable_first_turn() {
    let mut offered = model(native("new"), "New", &[]);
    offered.is_default = true;
    let mut basis = input(Some(vec![offered]), vec![]);
    basis.conversation_runtime_id = None;
    basis.runtime_choices = Some(RuntimeComposerChoices {
        runtime_id: "runtime".into(),
        runtime_type: RuntimeKind::Codex166,
        last_chosen: TurnChoice {
            model: Some(native("old")),
            effort: Some("high".into()),
            ..Default::default()
        },
    });
    let source = crate::ComposerTargetBasis {
        request: crate::ComposerTargetRequest {
            runtime_id: "runtime".into(),
            conversation_id: None,
        },
        owner_id: "one".into(),
        context: crate::ComposerContextKey::NewConversation,
        default_runtime_id: "runtime".into(),
        input: basis,
        history_input: None,
    };
    let strict =
        crate::resolve_composer_plan(source.clone(), Default::default(), None, false).unwrap();
    assert!(strict.next.chosen_model_unavailable);
    let plan = crate::resolve_composer_plan(source, Default::default(), None, true).unwrap();
    assert_eq!(plan.next.model, Some(native("new")));
    assert_eq!(plan.choices.choices[0].choice.model, plan.next.model);
    assert_eq!(plan.next.choice.effort, None);
}

#[test]
fn even_a_supported_level_does_not_belong_to_a_different_model() {
    let mut original = on("runtime", "old");
    original.model_selection = Some(native("old"));
    original.effort = Some("high".into());
    let mut target = input(
        Some(vec![model(native("new"), "New", &["medium", "high"])]),
        vec![turn(original)],
    );
    target.kept = Some(TurnChoice {
        model: Some(native("new")),
        ..Default::default()
    });
    let next = resolve_next_turn(target);
    assert_eq!(next.effective_effort.as_deref(), Some("medium"));
    assert_eq!(next.delivery_choice.unwrap().effort, None);
}

#[test]
fn choosing_the_advertised_default_does_not_restore_another_policy_model() {
    let mut default = model(native("default"), "Default", &[]);
    default.is_default = true;
    let mut target = input(
        Some(vec![default, model(native("policy"), "Policy", &[])]),
        vec![],
    );
    assert!(
        resolve_next_turn(target.clone())
            .default_model_override
            .is_none()
    );
    target.new_conversation = NewConversationChoice::Chosen {
        choice: TurnChoice {
            model: Some(native("policy")),
            ..Default::default()
        },
    };
    let next = resolve_next_turn(target.clone());
    assert_eq!(next.model, Some(native("policy")));
    target.kept = Some(TurnChoice {
        model: next.default_model_override,
        ..Default::default()
    });
    assert_eq!(
        resolve_next_turn(target.clone()).model,
        Some(native("default"))
    );
    target.turn_settings.push(on("runtime", "policy"));
    assert!(resolve_next_turn(target).default_model_override.is_none());
}

#[test]
fn devin_uses_the_agent_level_unless_the_user_picks_one() {
    let mut fresh = input(
        Some(vec![model(native("a"), "A", &["brief", "medium", "full"])]),
        Vec::new(),
    );
    fresh.runtime_type.as_mut().unwrap().id = RuntimeKind::Devin;
    let native_choice = resolve_next_turn(fresh.clone());
    assert_eq!(native_choice.efforts, ["brief", "medium", "full"]);
    assert_eq!(native_choice.effective_effort, None);
    fresh.new_conversation = NewConversationChoice::Chosen {
        choice: TurnChoice {
            model: Some(native("a")),
            effort: Some("full".into()),
            ..Default::default()
        },
    };
    assert_eq!(
        resolve_next_turn(fresh).effective_effort.as_deref(),
        Some("full")
    );
}

mod admission;

mod history_identity;
