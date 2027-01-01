use super::{Error, NEW_CONVERSATION_SETTING, NewConversationChoice, Value};
use velune_application_api::{AgentHarness, AgentPermissionDefault, DEFAULT_PERMISSION_SETTING};

// Older releases wrote permissionMode (including null for agent default)
// alongside a pinned model. Keep deliberate pins. Never guess from history.
pub(super) fn split_permission(harness: &mut AgentHarness) -> Result<bool, Error> {
    let Some(raw) = harness.settings.get(NEW_CONVERSATION_SETTING) else {
        return Ok(false);
    };
    let mut policy = harness.new_conversation_choice()?;
    let NewConversationChoice::Chosen { choice } = &mut policy else {
        return Ok(false);
    };
    if serde_json::from_str::<Value>(raw)?["choice"]
        .get("permissionMode")
        .is_none()
    {
        return Ok(false);
    }
    let permission = choice
        .permission_mode
        .take()
        .map_or(AgentPermissionDefault::AgentDefault, |mode| {
            AgentPermissionDefault::Fixed { mode }
        });
    if harness.settings.contains_key(DEFAULT_PERMISSION_SETTING)
        && harness.default_permission()? != permission
    {
        return Err(Error::invalid(
            "旧新会话权限与代理的默认权限冲突；原文件保留",
        ));
    }
    harness.set_default_permission(permission)?;
    harness.set_new_conversation_choice(policy)?;
    Ok(true)
}

pub(super) fn split_permissions(normalized: &mut Value) -> Result<bool, Error> {
    let mut changed = false;
    for raw in normalized["agentHarnesses"]
        .as_array_mut()
        .into_iter()
        .flatten()
    {
        if raw["settings"].get(NEW_CONVERSATION_SETTING).is_none() {
            continue;
        }
        let mut harness: AgentHarness = serde_json::from_value(raw.clone())?;
        if split_permission(&mut harness)? {
            raw["settings"] = serde_json::to_value(harness.settings)?;
            changed = true;
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_application_api::{HarnessRuntimeBinding, RuntimeKind};

    #[test]
    fn splits_permission_and_retains_intentional_model_and_effort_once() {
        for mode in [Some("full-access"), None] {
            let old = serde_json::json!({"kind":"chosen","choice":{
                "model":{"managed":{"model_record_key":"route"}},
                "effort":"high","permissionMode":mode}});
            let mut agent = AgentHarness {
                id: "id".into(),
                name: "Test".into(),
                enabled: false,
                type_id: RuntimeKind::Codex166,
                gateway_id: "default".into(),
                runtime_binding: HarnessRuntimeBinding::LegacyUnresolved {
                    raw_execution: "".into(),
                },
                legacy_execution_raw: None,
                settings: [(NEW_CONVERSATION_SETTING.into(), old.to_string())].into(),
            };
            assert!(split_permission(&mut agent).unwrap());
            let expected = mode.map_or(AgentPermissionDefault::AgentDefault, |mode| {
                AgentPermissionDefault::Fixed { mode: mode.into() }
            });
            assert_eq!(agent.default_permission().unwrap(), expected);
            let saved: Value =
                serde_json::from_str(&agent.settings[NEW_CONVERSATION_SETTING]).unwrap();
            assert!(saved["choice"].get("permissionMode").is_none());
            assert_eq!(saved["choice"]["model"], old["choice"]["model"]);
            assert_eq!(saved["choice"]["effort"], "high");
            assert!(!split_permission(&mut agent).unwrap());
        }
    }
}
