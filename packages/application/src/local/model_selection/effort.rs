use super::*;
use velune_application_api::{EffortSource, ModelEfforts, RuntimeModelReadFailure};

fn reasoning_levels(runtime: &RuntimeInstance, model: &ProviderModel) -> Option<Vec<String>> {
    if !effort_channel_supported(runtime.type_id) || runtime.type_id == RuntimeKind::Cohub {
        return Some(Vec::new());
    }
    let declared = model.reasoning_levels.as_ref()?;
    let levels = if runtime.type_id == RuntimeKind::Pi {
        pi_declared_levels(model)
    } else {
        declared.clone()
    };
    Some(
        levels
            .into_iter()
            .filter(|level| runtime.type_id.accepts_effort(level))
            .collect(),
    )
}

impl CoreRuntime {
    pub(crate) fn runtime_reasoning_efforts(
        &self,
        runtime_id: String,
        model_record_key: String,
    ) -> Result<ModelEfforts, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?;
        let model = ModelSelection::Managed { model_record_key };
        let evidence = self.effort_observation(runtime.instance(), None, None, Some(&model));
        if let Some(failure) = evidence.failure {
            return Err(failure.cause.into());
        }
        Ok(evidence)
    }

    pub(crate) fn catalog_effort_observation(
        &self,
        runtime_id: &str,
        selection: &ModelSelection,
        catalog: &RuntimeModelCatalog,
    ) -> Result<ModelEfforts, RuntimeError> {
        let (configured, agent) = self
            .resolve_runtime_address(runtime_id)
            .require_available()?
            .into_execution();
        let runtime = configured.instance();
        if matches!(selection, ModelSelection::Managed { .. })
            || !effort_channel_supported(runtime.type_id)
        {
            return Ok(self.effort_observation(runtime, agent.as_ref(), None, Some(selection)));
        }
        Ok(ModelEfforts::from_catalog(
            runtime_id.to_owned(),
            Some(runtime.type_id),
            Some(selection.clone()),
            false,
            catalog,
        ))
    }

    pub(in crate::local) fn reasoning_efforts(
        &self,
        runtime: &RuntimeInstance,
        key: &str,
    ) -> Result<Option<Vec<String>>, RuntimeError> {
        let gateway = self
            .gateways
            .iter()
            .find(|gateway| gateway.id == runtime.gateway_id)
            .ok_or_else(|| RuntimeError::not_found("网关", &runtime.gateway_id))?;
        let model = gateway
            .resolve_dispatch(key)
            .map_err(|reason| reason.failure())?
            .model();
        Ok(reasoning_levels(runtime, model))
    }

    pub(in crate::local) fn configured_reasoning_efforts(
        &self,
        runtime: &RuntimeInstance,
        key: &str,
    ) -> Result<Option<Vec<String>>, RuntimeError> {
        let gateway = self
            .gateways
            .iter()
            .find(|gateway| gateway.id == runtime.gateway_id)
            .ok_or_else(|| RuntimeError::not_found("网关", &runtime.gateway_id))?;
        let model = gateway
            .resolve_configured(key)
            .map_err(RuntimeError::invalid)?
            .model();
        Ok(reasoning_levels(runtime, model))
    }

    pub(in crate::local) fn effort_observation(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        conversation_id: Option<&str>,
        selection: Option<&ModelSelection>,
    ) -> ModelEfforts {
        let target = agent.map_or_else(|| runtime.id.clone(), CohubAgent::id);
        let model = selection.cloned();
        let now = unix_ms_now();
        if let Some(ModelSelection::Managed { model_record_key }) = selection {
            let mut evidence = ModelEfforts::new(target, model, EffortSource::ManagedConfiguration);
            match self.reasoning_efforts(runtime, model_record_key) {
                Ok(levels) => return evidence.known(levels, now),
                Err(error) => {
                    evidence.failure = Some(RuntimeModelReadFailure {
                        cause: error.into(),
                        at_ms: now,
                    });
                    return evidence;
                }
            }
        }
        if !effort_channel_supported(runtime.type_id) {
            return ModelEfforts::new(target, model, EffortSource::RuntimeCapability)
                .known(Some(vec![]), 0);
        }
        if let Some(evidence) = self.active_effort_observation(runtime, conversation_id, selection)
        {
            return evidence;
        }
        let mut evidence =
            ModelEfforts::new(target.clone(), model.clone(), EffortSource::NativeCatalog);
        let space = if runtime.type_id == RuntimeKind::Cohub {
            match self.cohub_model_space(runtime, agent, conversation_id, None) {
                Ok(space) => space,
                Err(error) => {
                    evidence.failure = Some(RuntimeModelReadFailure {
                        cause: error.into(),
                        at_ms: now,
                    });
                    return evidence;
                }
            }
        } else {
            None
        };
        let catalog_model = match selection {
            Some(ModelSelection::Native { model_id, .. })
                if runtime.type_id == RuntimeKind::ClaudeCode =>
            {
                Some(model_id.clone())
            }
            _ => None,
        };
        evidence.space.clone_from(&space);
        evidence.catalog_model.clone_from(&catalog_model);
        let Some(observed) =
            self.observed_model_catalog(runtime, space, agent.cloned(), catalog_model)
        else {
            return evidence;
        };
        ModelEfforts::from_catalog(
            target,
            Some(runtime.type_id),
            model,
            selection.is_none()
                && conversation_id
                    .is_some_and(|id| velune_application_api::LocalConversation::of(id).is_none()),
            &observed,
        )
    }

    fn active_effort_observation(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: Option<&str>,
        selection: Option<&ModelSelection>,
    ) -> Option<ModelEfforts> {
        if self.session.execution_runtime_id() != Some(&runtime.id)
            || conversation_id.is_none()
            || self.session.conversation_id() != conversation_id
        {
            return None;
        }
        let (levels, observed_at_ms) = match &self.session.active_state {
            ActiveState::Pi(session) => {
                let (model, reasoning, observed_at_ms) = session.startup_model()?;
                if !selection.map_or(self.session.model_selection == Some(None), |selected| {
                    selected == model
                }) {
                    return None;
                }
                (
                    Some(if reasoning {
                        pi::PI_THINKING_LEVELS.map(str::to_owned).to_vec()
                    } else {
                        vec![]
                    }),
                    observed_at_ms,
                )
            }
            ActiveState::Acp(session) if session.snapshot().is_some() => {
                let models = session.models().ok()?;
                let selected = models
                    .into_iter()
                    .map(|option| runtime_model(runtime.type_id, option))
                    .find(|model| selection == Some(&model.selection))?;
                (
                    selected.reasoning_efforts,
                    session.model_options_observed_at_ms()?,
                )
            }
            _ => return None,
        };
        let mut evidence = ModelEfforts::new(
            runtime.id.clone(),
            selection.cloned(),
            EffortSource::ActiveSession,
        );
        evidence.conversation_id = conversation_id.map(str::to_owned);
        Some(evidence.known(levels, observed_at_ms))
    }

    pub(in crate::local) fn resolve_target_effort(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        conversation_id: &str,
        selection: Option<&ModelSelection>,
        effort: Option<&str>,
    ) -> Result<Option<String>, RuntimeError> {
        if let Some(effort) = effort {
            self.validate_target_effort(runtime, agent, Some(conversation_id), selection, effort)?;
        }
        Ok(effort.map(str::to_owned))
    }
}
