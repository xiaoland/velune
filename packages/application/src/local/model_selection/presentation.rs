use super::*;

impl CoreRuntime {
    pub(in crate::local) fn turn_model_name(
        &self,
        runtime_id: &str,
        selection: &ModelSelection,
    ) -> Option<String> {
        match selection {
            ModelSelection::Managed { model_record_key } => {
                let runtime = self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance()
                    .ok()?;
                let gateway = self
                    .gateways
                    .iter()
                    .find(|gateway| gateway.id == runtime.gateway_id)?;
                if let Some(route) = gateway.route(model_record_key) {
                    return Some(route.name.clone());
                }
                gateway.providers.iter().find_map(|provider| {
                    let model = provider
                        .models
                        .iter()
                        .find(|model| &model.record_key == model_record_key)?;
                    let name = if model.nickname.is_empty() {
                        &model.provider_model_id
                    } else {
                        &model.nickname
                    };
                    Some(format!("{name}（{}）", provider.name))
                })
            }
            ModelSelection::Native { model_id, .. } => {
                let kind = self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance()
                    .ok()?
                    .type_id;
                Some(velune_conversation::model_variant::display_model_name(
                    kind, model_id,
                ))
            }
        }
    }

    pub(in crate::local) fn named_turn_settings(
        &self,
        runtime_id: &str,
        settings: &TurnSettings,
        requested: Option<&TurnSettings>,
    ) -> Option<TurnSettings> {
        if settings.model.is_none() && settings.model_selection.is_none() {
            return None;
        }
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()
            .ok()?;
        let managed = match settings.model_selection.as_ref() {
            Some(selection @ ModelSelection::Managed { .. }) => Some(selection.clone()),
            Some(ModelSelection::Native { .. }) => None,
            None if runtime.type_id == RuntimeKind::Codex166
                && settings.model_provider.as_deref() != Some("velune") =>
            {
                None
            }
            None => settings
                .model
                .as_deref()
                .and_then(|model| self.identify_recorded_gateway_model(runtime, model, requested))
                .or_else(|| self.confirmed_gateway_history_model(runtime, settings)),
        };
        if let Some(selection) = managed
            && let Some(name) = self.turn_model_name(runtime_id, &selection)
        {
            return Some(TurnSettings {
                model: Some(name),
                model_selection: Some(selection),
                ..settings.clone()
            });
        }
        let model = settings.model.as_deref()?;
        let name = velune_conversation::model_variant::display_model_name(runtime.type_id, model);
        let selection = settings.model_selection.clone().or_else(|| {
            (runtime.type_id == RuntimeKind::ClaudeCode
                && settings.model_provider.is_none()
                && velune_application_api::claude_model_id_is_valid(model))
            .then(|| ModelSelection::Native {
                provider_id: None,
                model_id: model.to_owned(),
            })
        });
        (model != name || selection != settings.model_selection).then(|| TurnSettings {
            model: Some(name),
            model_selection: selection,
            ..settings.clone()
        })
    }

    pub(in crate::local) fn confirmed_gateway_history_model(
        &self,
        runtime: &RuntimeInstance,
        settings: &TurnSettings,
    ) -> Option<ModelSelection> {
        let gateway = self
            .gateways
            .iter()
            .find(|gateway| gateway.id == runtime.gateway_id)?;
        velune_application_api::confirmed_gateway_history_model(
            &crate::GatewaySummary::from(gateway).providers,
            settings,
        )
    }

    fn identify_recorded_gateway_model(
        &self,
        runtime: &RuntimeInstance,
        model: &str,
        requested: Option<&TurnSettings>,
    ) -> Option<ModelSelection> {
        let gateway = self
            .gateways
            .iter()
            .find(|gateway| gateway.id == runtime.gateway_id)?;
        if runtime.type_id == RuntimeKind::Pi
            && (model.starts_with("vln_") || model.contains("--vln_"))
            && let Some(model_record_key) = self.pi_binding_model_key(gateway, model)
        {
            return Some(ModelSelection::Managed { model_record_key });
        }
        // Codex supplies the native provider in the rollout. A matching model
        // name or even an old request cannot override a native provider.
        let selection @ ModelSelection::Managed { model_record_key } =
            requested?.model_selection.as_ref()?
        else {
            return None;
        };
        if !matches!(
            runtime.type_id,
            RuntimeKind::Codex166 | RuntimeKind::ClaudeCode | RuntimeKind::Pi
        ) {
            return None;
        }
        // The request identifies the gateway only when its bound model matches native history.
        let recorded = (runtime.type_id == RuntimeKind::Codex166)
            .then(|| velune_conversation::model_variant::split_codex_speed(model))
            .flatten();
        let model = recorded.as_ref().map_or(model, |(base, _)| base);
        (gateway
            .resolve_dispatch(model_record_key)
            .ok()?
            .model()
            .provider_model_id
            == model)
            .then(|| selection.clone())
    }

    pub(in crate::local) fn name_turn_models(
        &self,
        turns: &mut [crate::conversation::TranscriptTurn],
        requests: &BTreeMap<String, TurnSettings>,
    ) {
        for turn in turns.iter_mut() {
            if let Some(settings) = &mut turn.settings
                && let Some(runtime_id) = &settings.runtime_id
                && let Some(named) = self.named_turn_settings(
                    runtime_id,
                    settings,
                    requests.get(&turn.user_message_id),
                )
            {
                *settings = named;
            }
        }
        for turn in turns.iter_mut() {
            if let (Some(settings), Some(usage)) = (&turn.settings, turn.usage.as_mut())
                && usage.context_tokens.is_some()
                && let Some(window) =
                    self.managed_context_window(settings, usage.context_window.is_some())
            {
                usage.context_window = Some(window);
            }
        }
    }

    fn pi_binding_model_key(&self, gateway: &GatewayConfig, alias: &str) -> Option<String> {
        let mut cache = self.pi_binding_aliases.borrow_mut();
        let needs_rebuild = cache
            .get(&gateway.id)
            .is_none_or(|cached| &cached.config != gateway);
        if needs_rebuild {
            let mut model_keys = std::collections::HashMap::new();
            for key in gateway.selectable_keys() {
                if let Ok(binding_alias) =
                    gateway.pi_binding_id(key, gateway.authentication_revision(key))
                {
                    model_keys
                        .entry(binding_alias)
                        .or_insert_with(|| key.to_owned());
                }
            }
            cache.insert(
                gateway.id.clone(),
                PiBindingAliases {
                    config: gateway.clone(),
                    model_keys,
                },
            );
        }
        cache
            .get(&gateway.id)
            .and_then(|cached| cached.model_keys.get(alias).cloned())
    }

    pub(in crate::local) fn configured_model_context_window(
        &self,
        runtime_id: &str,
        model_record_key: &str,
    ) -> Option<u64> {
        let gateway = self
            .session
            .execution()
            .filter(|configuration| configuration.runtime.id == runtime_id)
            .and_then(|configuration| configuration.gateway().map(|gateway| gateway.config()))
            .or_else(|| {
                let runtime = self
                    .resolve_runtime_address(runtime_id)
                    .configured_instance()
                    .ok()?;
                self.gateways
                    .iter()
                    .find(|gateway| gateway.id == runtime.gateway_id)
            })?;
        gateway
            .resolve_dispatch(model_record_key)
            .ok()?
            .model()
            .context_window
            .map(u64::from)
    }

    fn managed_context_window(
        &self,
        settings: &crate::conversation::TurnSettings,
        _reported: bool,
    ) -> Option<u64> {
        let ModelSelection::Managed { model_record_key } = settings.model_selection.as_ref()?
        else {
            return None;
        };
        self.configured_model_context_window(settings.runtime_id.as_deref()?, model_record_key)
    }
}
