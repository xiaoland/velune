use super::*;
use crate::{
    ModelSelection, NextTurn, NextTurnInput, ProviderModel, ProviderSummary, RuntimeModel,
};

pub(super) fn model(id: &str) -> ModelSelection {
    ModelSelection::Native {
        provider_id: None,
        model_id: id.into(),
    }
}

pub(super) fn catalog() -> Vec<RuntimeModel> {
    ["current", "selected"]
        .into_iter()
        .map(|id| RuntimeModel {
            selection: model(id),
            name: id.into(),
            provider_model_id: None,
            reasoning_efforts: Some(vec!["low".into(), "high".into()]),
            is_default: false,
            managed_unavailable: None,
        })
        .collect()
}

pub(super) fn next() -> NextTurn {
    NextTurn {
        runtime_id: "runtime".into(),
        runtime_type: Some(crate::RuntimeKind::Codex166),
        choice: TurnChoice {
            model: Some(model("current")),
            effort: Some("low".into()),
            permission_mode: None,
        },
        has_current: true,
        same_account_model_keys: Vec::new(),
        models: catalog(),
        model: Some(model("current")),
        delivery_model: Some(model("current")),
        continues_existing_conversation: true,
        current_model: Some(model("current")),
        model_name: Some("current".into()),
        chosen_model_unavailable: false,
        can_start: true,
        efforts: vec!["low".into(), "high".into()],
        effort_observation: None,
        effective_effort: Some("low".into()),
        effort_ready: true,
        chosen_effort_unavailable: false,
        previous_effort_unavailable: None,
        permission_options: None,
        permission_modes: vec![],
        permission_mode: None,
        current_permission_mode: None,
        chosen_permission_unavailable: false,
        delivery_choice: None,
        default_model_override: None,
        model_unavailable_reason: None,
        model_unavailable: None,
    }
}

pub(super) fn prepared() -> PreparedComposerTarget {
    PreparedComposerTarget {
        request: ComposerTargetRequest {
            runtime_id: "runtime".into(),
            conversation_id: Some("conversation".into()),
        },
        owner_id: "owner".into(),
        context: ComposerContextKey::NewConversation,
        target: ComposerTarget {
            context: ComposerContextKey::NewConversation,
            revision: 7,
            choices: Default::default(),
        },
        default_runtime_id: "runtime".into(),
        history_input: None,
        basis: NextTurnInput {
            runtime_id: "runtime".into(),
            runtime_type: None,
            providers: vec![managed_provider()],
            catalog: None,
            known_efforts: None,
            permission_options: None,
            turn_settings: vec![],
            conversation_runtime_id: None,
            same_account_model_keys: Vec::new(),
            model_record_key: None,
            kept: None,
            runtime_choices: None,
            routes: Vec::new(),
            agent_permission: None,
            new_conversation: crate::config::NewConversationChoice::Chosen {
                choice: TurnChoice {
                    model: Some(model("current")),
                    effort: Some("low".into()),
                    permission_mode: None,
                },
            },
        },
    }
}

pub(super) fn scoped(owner: &str, runtime: &str) -> ComposerRuntimeChoice {
    ComposerRuntimeChoice {
        owner_id: owner.into(),
        runtime_id: runtime.into(),
        choice: TurnChoice {
            model: Some(model("selected")),
            effort: Some("high".into()),
            permission_mode: None,
        },
    }
}

fn managed_provider() -> ProviderSummary {
    ProviderSummary {
        id: "provider".into(),
        name: "Provider".into(),
        protocol: crate::Protocol::ChatCompletions,
        endpoint: "https://example.invalid".into(),
        execution_backend: crate::ExecutionBackend::Http,
        request_profile: crate::RequestProfile::Native,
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
        quota_authentication: crate::QuotaAuthenticationDescription {
            configured: false,
            binding_confirmed: false,
        },
        authentication_generations: None,
        budget: None,
        quota_limits: Vec::new(),
        models: vec![ProviderModel {
            record_key: "managed".into(),
            provider_model_id: "managed-model".into(),
            nickname: String::new(),
            icon: None,
            context_window: None,
            max_output_tokens: None,
            reasoning_levels: None,
            request_parameters: None,
        }],
        codex_client_version: None,
        enabled: true,
    }
}
