use crate::{
    AgentHarness, Failure, NewConversationChoice, RuntimeComposerChoices, RuntimeInstance,
    TurnChoice,
};

pub const DEFAULT_PERMISSION_SETTING: &str = "defaultPermissionMode";

/// Owned by the agent. Window and application history supply a mode only
/// when the agent explicitly follows the last choice.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, uniffi::Enum,
)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum AgentPermissionDefault {
    #[default]
    LastChosen,
    AgentDefault,
    Fixed {
        mode: String,
    },
}

impl AgentPermissionDefault {
    pub fn resolve(&self, last: Option<&TurnChoice>) -> Option<String> {
        match self {
            Self::LastChosen => last.and_then(|c| c.permission_mode.clone()),
            Self::AgentDefault => None,
            Self::Fixed { mode } => Some(mode.clone()),
        }
    }
}

fn read_permission(
    settings: &std::collections::BTreeMap<String, String>,
) -> Result<AgentPermissionDefault, Failure> {
    settings
        .get(DEFAULT_PERMISSION_SETTING)
        .map(|value| serde_json::from_str(value))
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|_| Failure::invalid("代理的默认权限格式无效"))
}

fn write_permission(
    settings: &mut std::collections::BTreeMap<String, String>,
    permission: AgentPermissionDefault,
) -> Result<(), Failure> {
    settings.insert(
        DEFAULT_PERMISSION_SETTING.into(),
        serde_json::to_string(&permission)?,
    );
    Ok(())
}

pub const NEW_CONVERSATION_SETTING: &str = "newConversation";

fn read_new_conversation_choice(
    settings: &std::collections::BTreeMap<String, String>,
) -> Result<NewConversationChoice, Failure> {
    settings
        .get(NEW_CONVERSATION_SETTING)
        .map(|value| serde_json::from_str(value))
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|_| Failure::invalid("运行时的新会话策略格式无效"))
}

fn write_new_conversation_choice(
    settings: &mut std::collections::BTreeMap<String, String>,
    choice: NewConversationChoice,
) -> Result<(), Failure> {
    if matches!(&choice, NewConversationChoice::Chosen { choice } if choice.permission_mode.is_some())
    {
        return Err(Failure::invalid("请在代理的默认权限中设置权限模式"));
    }
    // A TurnChoice can describe a full draft. Its permission is never part of
    // the agent's persisted model and reasoning preference.
    let mut model_policy = serde_json::to_value(choice)?;
    if let Some(fields) = model_policy
        .get_mut("choice")
        .and_then(serde_json::Value::as_object_mut)
    {
        fields.remove("permissionMode");
    }
    settings.insert(NEW_CONVERSATION_SETTING.into(), model_policy.to_string());
    Ok(())
}

impl AgentHarness {
    pub fn default_permission(&self) -> Result<AgentPermissionDefault, Failure> {
        read_permission(&self.settings)
    }

    pub fn set_default_permission(
        &mut self,
        permission: AgentPermissionDefault,
    ) -> Result<(), Failure> {
        write_permission(&mut self.settings, permission)
    }

    pub fn new_conversation_choice(&self) -> Result<NewConversationChoice, Failure> {
        read_new_conversation_choice(&self.settings)
    }

    pub fn set_new_conversation_choice(
        &mut self,
        choice: NewConversationChoice,
    ) -> Result<(), Failure> {
        write_new_conversation_choice(&mut self.settings, choice)
    }
}

impl RuntimeInstance {
    pub fn default_permission(&self) -> Result<AgentPermissionDefault, Failure> {
        read_permission(&self.settings)
    }
    pub fn set_default_permission(
        &mut self,
        permission: AgentPermissionDefault,
    ) -> Result<(), Failure> {
        write_permission(&mut self.settings, permission)
    }

    pub fn new_conversation_choice(&self) -> Result<NewConversationChoice, Failure> {
        read_new_conversation_choice(&self.settings)
    }

    pub fn set_new_conversation_choice(
        &mut self,
        choice: NewConversationChoice,
    ) -> Result<(), Failure> {
        write_new_conversation_choice(&mut self.settings, choice)
    }

    pub fn execution_configuration(&self) -> Self {
        let mut runtime = self.clone();
        runtime.settings.remove(NEW_CONVERSATION_SETTING);
        runtime.settings.remove(DEFAULT_PERMISSION_SETTING);
        runtime.settings.remove(crate::COHUB_RUNTIME_AGENTS_SETTING);
        if runtime.type_id.uses_acp_client() {
            runtime
                .settings
                .remove(crate::MODEL_AUTO_COMPACTION_SETTING);
        }
        runtime
    }
}

pub fn runtime_new_conversation_choice(
    runtime: RuntimeInstance,
) -> Result<NewConversationChoice, Failure> {
    runtime.new_conversation_choice()
}

pub fn runtime_with_new_conversation_choice(
    mut runtime: RuntimeInstance,
    choice: NewConversationChoice,
) -> Result<RuntimeInstance, Failure> {
    runtime.set_new_conversation_choice(choice)?;
    Ok(runtime)
}

pub fn runtime_start_choice(
    runtime: RuntimeInstance,
    last: Option<RuntimeComposerChoices>,
) -> Result<TurnChoice, Failure> {
    let last = last
        .filter(|last| last.runtime_id == runtime.id && last.runtime_type == runtime.type_id)
        .map(|last| last.last_chosen);
    let permission = runtime.default_permission()?.resolve(last.as_ref());
    let mut choice = match runtime.new_conversation_choice()? {
        NewConversationChoice::Chosen { choice } => choice,
        NewConversationChoice::LastChosen => last.unwrap_or_default(),
    };
    choice.permission_mode = permission;
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AcpConfigValue, AcpLaunch, AutoCompactionSetting, ModelAutoCompaction, RuntimeExecution,
        RuntimeKind,
    };
    use std::collections::BTreeMap;
    use velune_conversation::ModelSelection;

    fn instance() -> RuntimeInstance {
        RuntimeInstance {
            enabled: false,
            id: "synthetic".into(),
            name: "Synthetic".into(),
            type_id: RuntimeKind::Acp,
            gateway_id: "default".into(),
            settings: BTreeMap::new(),
        }
    }

    #[test]
    fn policy_shares_instance_storage_without_changing_execution_configuration() {
        let mut runtime = instance();
        runtime.set_execution(RuntimeExecution::default()).unwrap();
        runtime
            .set_acp_launch(AcpLaunch {
                args: vec!["synthetic".into()],
                environment: BTreeMap::new(),
            })
            .unwrap();
        let execution = runtime.execution().unwrap();
        let launch = runtime.acp_launch().unwrap();
        let choice = NewConversationChoice::Chosen {
            choice: TurnChoice::default(),
        };
        runtime.set_new_conversation_choice(choice.clone()).unwrap();
        let encoded = serde_json::to_vec(&runtime).unwrap();
        let decoded: RuntimeInstance = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.new_conversation_choice().unwrap(), choice);
        assert_eq!(decoded.execution().unwrap(), execution);
        assert_eq!(decoded.acp_launch().unwrap(), launch);
        assert_eq!(decoded.acp_launch().unwrap().args, ["synthetic"]);
        runtime
            .settings
            .insert(NEW_CONVERSATION_SETTING.into(), "broken".into());
        assert!(runtime.new_conversation_choice().is_err());
    }

    #[test]
    fn acp_model_auto_compaction_changes_without_replacing_the_live_execution() {
        let mut runtime = instance();
        let execution = runtime.execution_configuration();
        let model = ModelSelection::Native {
            provider_id: None,
            model_id: "opaque-model".into(),
        };
        let setting = AutoCompactionSetting::Acp {
            option_id: "auto_compaction".into(),
            value: AcpConfigValue::Boolean(true),
        };
        runtime
            .set_model_auto_compactions(vec![ModelAutoCompaction {
                model: model.clone(),
                setting: setting.clone(),
            }])
            .unwrap();
        assert_eq!(
            runtime.model_auto_compaction(&model).unwrap(),
            Some(setting)
        );
        assert_eq!(runtime.execution_configuration(), execution);
    }

    #[test]
    fn remembered_defaults_require_the_current_instance_and_adapter_type() {
        let runtime = instance();
        let remembered = RuntimeComposerChoices {
            runtime_id: runtime.id.clone(),
            runtime_type: RuntimeKind::Codex166,
            last_chosen: TurnChoice {
                effort: Some("high".into()),
                ..TurnChoice::default()
            },
        };
        assert_eq!(
            runtime_start_choice(runtime.clone(), Some(remembered.clone())).unwrap(),
            TurnChoice::default()
        );
        let mut same_type = remembered;
        same_type.runtime_type = RuntimeKind::Acp;
        assert_eq!(
            runtime_start_choice(runtime.clone(), Some(same_type.clone())).unwrap(),
            same_type.last_chosen
        );
        same_type.runtime_id = "other".into();
        assert_eq!(
            runtime_start_choice(runtime, Some(same_type)).unwrap(),
            TurnChoice::default()
        );
    }
}

#[cfg(test)]
mod permission_tests {
    use super::*;

    #[test]
    fn permission_changes_leave_models_and_history_independent() {
        let mut runtime = RuntimeInstance {
            id: "agent".into(),
            name: "Agent".into(),
            enabled: true,
            type_id: crate::RuntimeKind::Codex166,
            gateway_id: "default".into(),
            settings: Default::default(),
        };
        let original = runtime.execution_configuration();
        runtime
            .set_default_permission(AgentPermissionDefault::Fixed {
                mode: "full-access".into(),
            })
            .unwrap();
        assert!(!runtime.settings.contains_key(NEW_CONVERSATION_SETTING));
        assert_eq!(original, runtime.execution_configuration());
        let last = |id: &str, level: &str| RuntimeComposerChoices {
            runtime_id: "agent".into(),
            runtime_type: crate::RuntimeKind::Codex166,
            last_chosen: TurnChoice {
                model: Some(crate::ModelSelection::Managed {
                    model_record_key: id.into(),
                }),
                effort: Some(level.into()),
                permission_mode: Some("read-only".into()),
            },
        };
        for remembered in [last("a", "high"), last("b", "low")] {
            let start = runtime_start_choice(runtime.clone(), Some(remembered.clone())).unwrap();
            assert_eq!(start.model, remembered.last_chosen.model);
            assert_eq!(start.effort, remembered.last_chosen.effort);
            assert_eq!(start.permission_mode.as_deref(), Some("full-access"));
        }
        let model = TurnChoice {
            permission_mode: None,
            ..last("pinned", "high").last_chosen
        };
        runtime
            .set_new_conversation_choice(NewConversationChoice::Chosen {
                choice: model.clone(),
            })
            .unwrap();
        for (policy, expected) in [
            (AgentPermissionDefault::LastChosen, Some("read-only")),
            (AgentPermissionDefault::AgentDefault, None),
        ] {
            runtime.set_default_permission(policy).unwrap();
            let start =
                runtime_start_choice(runtime.clone(), Some(last("different", "low"))).unwrap();
            assert_eq!(start.model, model.model);
            assert_eq!(start.effort, model.effort);
            assert_eq!(start.permission_mode.as_deref(), expected);
        }
    }
}
