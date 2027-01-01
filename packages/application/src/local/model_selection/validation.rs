use super::*;

impl CoreRuntime {
    pub(in crate::local) fn validate_effort(
        &self,
        runtime: &RuntimeInstance,
        selection: Option<&ModelSelection>,
        effort: &str,
    ) -> Result<(), RuntimeError> {
        let accepted = match selection {
            Some(ModelSelection::Managed { model_record_key }) => self
                .reasoning_efforts(runtime, model_record_key)?
                .iter()
                .any(|level| level == effort),
            Some(ModelSelection::Native { .. }) | None => accepts_effort(runtime.type_id, effort),
        };
        if !accepted {
            return Err(RuntimeError::classified_invalid(
                "所选模型或运行时不支持此推理强度".into(),
                velune_application_api::FailureClass::Unsupported,
            ));
        }
        Ok(())
    }

    pub(in crate::local) fn validate_target_effort(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        conversation_id: Option<&str>,
        selection: Option<&ModelSelection>,
        effort: &str,
    ) -> Result<(), RuntimeError> {
        self.validate_effort(runtime, selection, effort)?;
        if self
            .known_effort_levels(runtime, agent, conversation_id, selection)
            .is_some_and(|levels| !levels.iter().any(|level| level == effort))
        {
            return Err(RuntimeError::classified_invalid(
                "所选模型或运行时不支持此推理强度".into(),
                velune_application_api::FailureClass::Unsupported,
            ));
        }
        Ok(())
    }

    pub(in crate::local) fn validate_model_selection(
        &self,
        runtime: &RuntimeInstance,
        selection: Option<&ModelSelection>,
    ) -> Result<(), RuntimeError> {
        self.validate_model_selection_with(runtime, selection, |model| {
            self.validate_session_model(runtime, model)
        })
    }

    pub(in crate::local) fn validate_model_selection_for_environment(
        &self,
        runtime: &RuntimeInstance,
        selection: Option<&ModelSelection>,
        spec: &velune_application_api::runtime_catalog::RuntimeEnvironmentSpec,
    ) -> Result<(), RuntimeError> {
        self.validate_model_selection_with(runtime, selection, |model| {
            let (target, _) = runtime_execution::environment_target(spec.clone());
            self.validate_managed_model(
                runtime,
                model,
                runtime_execution::allows_host_loopback(&target),
            )
        })
    }

    fn validate_model_selection_with(
        &self,
        runtime: &RuntimeInstance,
        selection: Option<&ModelSelection>,
        validate_managed: impl FnOnce(&str) -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        let Some(selection) = selection else {
            return Ok(());
        };
        if runtime.type_id.uses_acp_client() {
            return match selection {
                ModelSelection::Native {
                    provider_id: None,
                    model_id,
                } if !model_id.is_empty() && !model_id.chars().any(char::is_control) => Ok(()),
                _ => Err(RuntimeError::unsupported(
                    "此代理只接受默认模型或会话提供的原生模型选项，不支持托管网关模型".into(),
                )),
            };
        }
        if runtime.type_id == RuntimeKind::Cohub {
            return match selection {
                ModelSelection::Native {
                    provider_id,
                    model_id,
                } if !model_id.trim().is_empty()
                    && !model_id.chars().any(char::is_control)
                    && provider_id.as_ref().is_none_or(|id| {
                        !id.trim().is_empty() && !id.chars().any(char::is_control)
                    }) =>
                {
                    Ok(())
                }
                ModelSelection::Managed { .. } => Err(RuntimeError::unsupported(
                    "Cohub 使用云端执行与内置模型目录，不支持 Velune 托管网关模型注入".into(),
                )),
                _ => Err(RuntimeError::invalid("Cohub 原生模型标识无效")),
            };
        }
        match selection {
            ModelSelection::Managed { model_record_key } => validate_managed(model_record_key),
            ModelSelection::Native {
                provider_id,
                model_id,
            } => {
                if model_id.trim().is_empty()
                    || model_id.chars().any(char::is_control)
                    || provider_id
                        .as_ref()
                        .is_some_and(|id| id.trim().is_empty() || id.chars().any(char::is_control))
                {
                    return Err(RuntimeError::invalid("原生提供商或模型标识无效"));
                }
                let policy = runtime.type_id.native_model_provider();
                if !policy.accepts(provider_id.as_deref()) {
                    return Err(RuntimeError::invalid(match policy {
                        NativeModelProvider::Required => "此运行时的原生模型必须指定提供商",
                        _ => "此运行时的原生模型使用其既有单一提供商",
                    }));
                }
                Ok(())
            }
        }
    }
}
