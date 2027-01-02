use super::*;

fn reasoning_levels(runtime: &RuntimeInstance, model: &ProviderModel) -> Vec<String> {
    if runtime.type_id == RuntimeKind::Cohub {
        return Vec::new();
    }
    let declared = if runtime.type_id == RuntimeKind::Pi {
        pi_declared_levels(model)
    } else {
        model.reasoning_levels.clone().unwrap_or_default()
    };
    declared
        .into_iter()
        .filter(|level| accepts_effort(runtime.type_id, level))
        .collect()
}

impl CoreRuntime {
    pub(crate) fn runtime_reasoning_efforts(
        &self,
        runtime_id: String,
        model_record_key: String,
    ) -> Result<Vec<String>, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?;
        self.reasoning_efforts(runtime.instance(), &model_record_key)
    }

    pub(in crate::local) fn reasoning_efforts(
        &self,
        runtime: &RuntimeInstance,
        key: &str,
    ) -> Result<Vec<String>, RuntimeError> {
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
    ) -> Result<Vec<String>, RuntimeError> {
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

    fn cached_effort_levels(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        conversation_id: Option<&str>,
        selection: Option<&ModelSelection>,
        levels: impl Fn(&[RuntimeModel]) -> Option<Vec<String>>,
    ) -> Option<Vec<String>> {
        let space = if runtime.type_id == RuntimeKind::Cohub {
            self.cohub_model_space(runtime, agent, conversation_id, None)
                .ok()?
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
        let observed =
            self.observed_model_catalog(runtime, space, agent.cloned(), catalog_model)?;
        levels(observed.fresh_models()?)
    }

    pub(in crate::local) fn known_effort_levels(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        conversation_id: Option<&str>,
        selection: Option<&ModelSelection>,
    ) -> Option<Vec<String>> {
        match selection {
            Some(ModelSelection::Managed { model_record_key }) => {
                self.reasoning_efforts(runtime, model_record_key).ok()
            }
            _ if !effort_channel_supported(runtime.type_id) => Some(Vec::new()),
            _ => self
                .known_pi_effort_levels(runtime, conversation_id, selection)
                .or_else(|| {
                    self.cached_effort_levels(
                        runtime,
                        agent,
                        conversation_id,
                        selection,
                        |catalog| {
                            catalog_effort_levels(catalog, selection).filter(|levels| {
                                runtime.type_id != RuntimeKind::Devin || !levels.is_empty()
                            })
                        },
                    )
                }),
        }
    }

    fn known_pi_effort_levels(
        &self,
        runtime: &RuntimeInstance,
        conversation_id: Option<&str>,
        selection: Option<&ModelSelection>,
    ) -> Option<Vec<String>> {
        let ActiveState::Pi(session) = &self.session.active_state else {
            return None;
        };
        if self.session.execution_runtime_id() != Some(&runtime.id) {
            return None;
        }
        let (model, reasoning) = session.startup_model()?;
        let matches = match selection {
            Some(selection) => model == selection,
            None => {
                self.session.conversation_id() == conversation_id
                    && self.session.model_selection == Some(None)
            }
        };
        matches.then(|| {
            if reasoning {
                pi::PI_THINKING_LEVELS.map(str::to_owned).to_vec()
            } else {
                Vec::new()
            }
        })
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
