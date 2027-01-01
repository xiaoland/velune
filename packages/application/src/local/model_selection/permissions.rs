use super::*;

impl CoreRuntime {
    pub(in crate::local) fn validate_permission_in_space(
        &self,
        runtime: &RuntimeInstance,
        agent: Option<&CohubAgent>,
        space: Option<&str>,
        mode: Option<&str>,
    ) -> Result<Vec<crate::config::PermissionMode>, RuntimeError> {
        let allowed = match agent {
            Some(agent) => match self.cohub_agent_permission_options(agent, space) {
                PermissionOptions::Known { modes } => modes,
                PermissionOptions::Unknown { .. } => return Ok(Vec::new()),
            },
            None => configured_permission_modes(runtime.type_id),
        };
        if let Some(mode) = mode
            && !allowed.iter().any(|known| known.id == mode)
        {
            let name = agent.map_or_else(
                || runtime.name.clone(),
                |agent| self.cohub_diagnostic_name(agent, None),
            );
            let id = agent.map_or_else(|| runtime.id.clone(), CohubAgent::id);
            let requested = if agent.is_some() {
                velune_application_api::cohub_permission_modes(&[mode.into()])
                    .into_iter()
                    .next()
            } else {
                None
            }
            .or_else(|| {
                runtime_types()
                    .into_iter()
                    .flat_map(|kind| kind.permission_modes)
                    .find(|known| known.id == mode)
            })
            .map_or_else(|| "未知模式".into(), |known| known.label);
            let labels = if allowed.is_empty() {
                "仅代理默认".into()
            } else {
                allowed
                    .iter()
                    .map(|mode| mode.label.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            };
            let ids = allowed
                .iter()
                .map(|mode| mode.id.as_str())
                .collect::<Vec<_>>()
                .join("、");
            let ids = if ids.is_empty() { "—" } else { &ids };
            return Err(RuntimeError::classified_invalid(
                format!(
                    "代理「{}」不支持所选权限「{}」。可用权限为「{}」（代理地址：{}，请求：{}，允许：{}）",
                    name.escape_debug(),
                    requested,
                    labels,
                    id.escape_debug(),
                    mode.escape_debug(),
                    ids,
                ),
                velune_application_api::FailureClass::Unsupported,
            ));
        }
        Ok(allowed)
    }

    pub(in crate::local) fn validate_permission_mode(
        &self,
        runtime: &RuntimeInstance,
        mode: &str,
    ) -> Result<(), RuntimeError> {
        self.validate_permission_in_space(runtime, None, None, Some(mode))
            .map(|_| ())
    }
}
