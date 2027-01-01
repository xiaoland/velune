use super::*;
use crate::config::{GatewayConfig, ProviderDefinition, ProviderModel};
use crate::provider_account::same_account::AccountCapture;

fn direct_provider<'a>(
    gateway: &'a GatewayConfig,
    key: &str,
) -> Option<(&'a ProviderDefinition, &'a ProviderModel)> {
    gateway.providers.iter().find_map(|provider| {
        provider
            .models
            .iter()
            .find(|model| model.record_key == key)
            .map(|model| (provider, model))
    })
}

fn codex_physical_model(model: &ProviderModel) -> String {
    let tier = model
        .request_parameters
        .as_ref()
        .and_then(|params| params.get("service_tier"));
    match tier {
        Some(tier) => {
            velune_conversation::model_variant::codex_speed_model(&model.provider_model_id, tier)
        }
        None => model.provider_model_id.clone(),
    }
}

impl CoreRuntime {
    fn codex_gateway(&self, runtime: &RuntimeInstance) -> Option<&GatewayConfig> {
        (runtime.type_id == RuntimeKind::Codex166).then_some(())?;
        self.gateways
            .iter()
            .find(|gateway| gateway.id == runtime.gateway_id)
    }

    fn account_capture(
        &self,
        runtime: &RuntimeInstance,
        gateway: &GatewayConfig,
    ) -> Option<AccountCapture> {
        let context = self.history_source_context(runtime).ok()?;
        AccountCapture::new(gateway, context.target, context.agent_dir.join("auth.json"))
    }

    fn same_account_providers<'a>(
        &self,
        runtime: &RuntimeInstance,
        gateway: &'a GatewayConfig,
        observed_only: bool,
    ) -> Vec<&'a ProviderDefinition> {
        let Some(capture) = self.account_capture(runtime, gateway) else {
            return Vec::new();
        };
        let ids = if observed_only {
            self.observed_same_account_providers(runtime, Some(capture))
        } else {
            capture.read(&self.options.home_directory)
        };
        gateway
            .providers
            .iter()
            .filter(|provider| ids.contains(&provider.id))
            .collect()
    }

    pub(in crate::local) fn same_account_model_keys(
        &self,
        runtime: &RuntimeInstance,
    ) -> Vec<String> {
        let gateway = self.codex_gateway(runtime);
        let capture = gateway.and_then(|gateway| self.account_capture(runtime, gateway));
        let ids = self.observed_same_account_providers(runtime, capture);
        gateway
            .into_iter()
            .flat_map(|gateway| gateway.providers.iter())
            .filter(|provider| ids.contains(&provider.id))
            .flat_map(|provider| provider.models.iter().map(|model| model.record_key.clone()))
            .collect()
    }

    fn observed_same_account_providers(
        &self,
        runtime: &RuntimeInstance,
        capture: Option<AccountCapture>,
    ) -> Vec<String> {
        let (ids, paths_changed) = self
            .provider_account
            .same_accounts
            .observe(&runtime.id, capture);
        if paths_changed {
            self.signal_owner(OwnerEvent::Changes);
        }
        ids
    }

    pub(in crate::local) fn refresh_remote_same_account(&self, runtime: &RuntimeInstance) {
        self.provider_account
            .same_accounts
            .refresh_remote(&runtime.id);
    }

    pub(crate) fn same_account_watch_paths(
        &self,
    ) -> std::collections::BTreeSet<std::path::PathBuf> {
        self.provider_account.same_accounts.watch_paths()
    }

    pub(crate) fn same_account_files_changed(&self, touches: impl Fn(&std::path::Path) -> bool) {
        self.provider_account.same_accounts.paths_changed(touches);
    }

    /// Codex rejects a provider ID change on thread/resume. Where both paths use
    /// the same logged-in account, keep the thread provider and translate only
    /// the selected physical model. Never infer an account from a model name.
    pub(in crate::local) fn codex_same_account_selection(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: &str,
        selected: &ModelSelection,
        observed_only: bool,
    ) -> Result<Option<ModelSelection>, RuntimeError> {
        let Some(gateway) = self.codex_gateway(runtime) else {
            return Ok(None);
        };
        if std::iter::once(&self.session)
            .chain(&self.parked)
            .filter_map(|session| session.unsubmitted_draft.as_ref())
            .any(|draft| draft.public_id == conversation_id || draft.native_id == conversation_id)
            || velune_application_api::LocalConversation::of(conversation_id).is_some()
        {
            return Ok(None);
        }
        let Some(head) = self.conversation_head().filter(|head| {
            head.conversation.id == conversation_id && head.context_runtime_id == runtime.id
        }) else {
            return Ok(None);
        };
        let current = head
            .settings
            .composer_settings(&runtime.id)
            .into_iter()
            .rev()
            .find(|settings| settings.model.is_some() || settings.model_selection.is_some());
        let provider_id = current.as_ref().and_then(|settings| {
            settings
                .model_provider
                .as_deref()
                .or_else(|| match &settings.model_selection {
                    Some(ModelSelection::Native { provider_id, .. }) => provider_id.as_deref(),
                    Some(ModelSelection::Managed { .. }) => Some("velune"),
                    None => None,
                })
        });
        match selected {
            ModelSelection::Managed { model_record_key } if provider_id == Some("openai") => {
                let Some((provider, model)) = direct_provider(gateway, model_record_key) else {
                    return Ok(None);
                };
                if self
                    .same_account_providers(runtime, gateway, observed_only)
                    .into_iter()
                    .any(|same| same.id == provider.id)
                {
                    return Ok(Some(ModelSelection::Native {
                        provider_id: Some("openai".into()),
                        model_id: codex_physical_model(model),
                    }));
                }
            }
            ModelSelection::Native {
                provider_id: Some(selected_provider),
                model_id,
            } if provider_id == Some("velune") && selected_provider == "openai" => {
                let Some(ModelSelection::Managed { model_record_key }) = self
                    .following_model_selection(&runtime.id, conversation_id, None)
                    .ok()
                    .flatten()
                else {
                    return Ok(None);
                };
                let Some((provider, _)) = direct_provider(gateway, &model_record_key) else {
                    return Ok(None);
                };
                if self
                    .same_account_providers(runtime, gateway, observed_only)
                    .into_iter()
                    .any(|same| same.id == provider.id)
                {
                    let mut matches = provider
                        .models
                        .iter()
                        .filter(|model| codex_physical_model(model) == *model_id);
                    if let Some(model) = matches.next()
                        && matches.next().is_none()
                    {
                        return Ok(Some(ModelSelection::Managed {
                            model_record_key: model.record_key.clone(),
                        }));
                    }
                    return Err(RuntimeError::invalid(
                        "同一账号的原提供商没有唯一对应的模型，请在执行配置中选择原提供商的模型再发送",
                    ));
                }
            }
            _ => {}
        }
        Ok(None)
    }
}
