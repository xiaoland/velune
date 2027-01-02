use super::*;

pub use velune_conversation::ModelSelection;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ManagedModelUnavailableReason {
    Missing,
    ProviderDisabled,
    RouteDisabled,
    NoAvailableMembers,
}

impl ManagedModelUnavailableReason {
    pub const fn message(self) -> &'static str {
        match self {
            Self::Missing => "所选会话模型已不存在，请重新选择",
            Self::ProviderDisabled => "所选模型所属的提供商已停用，请启用提供商或重新选择",
            Self::RouteDisabled => "所选模型路由已停用，请启用路由或重新选择",
            Self::NoAvailableMembers => "所选模型路由没有可用成员，请检查成员模型",
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::Missing => "managed_model_missing",
            Self::ProviderDisabled => "managed_model_provider_disabled",
            Self::RouteDisabled => "managed_model_route_disabled",
            Self::NoAvailableMembers => "managed_model_no_available_members",
        }
    }

    #[track_caller]
    pub fn failure(self) -> crate::Failure {
        let mut failure =
            crate::Failure::rejected_input("模型", self.message()).with_code(self.code());
        failure.phase = "managed_model_selection".into();
        failure
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ComposedTurn {
    pub text: String,
    pub effort: Option<String>,
    #[uniffi(default = None)]
    pub permission_mode: Option<String>,
    pub attachments: Vec<String>,
    /// A delivery option, never part of the remembered model or session.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub ignore_daily_limit: bool,
}

/// One entry in a composed turn. Upload keys retain their prefix for lookup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnAttachment<'a> {
    Composer { id: &'a str },
    Uploaded { reference: &'a str },
    LocalPath(&'a str),
}

impl<'a> TurnAttachment<'a> {
    pub fn parse(value: &'a str) -> Self {
        if let Some(id) = value.strip_prefix("composer:") {
            Self::Composer { id }
        } else if value.starts_with("attachment:") {
            Self::Uploaded { reference: value }
        } else {
            Self::LocalPath(value)
        }
    }

    pub fn upload_reference(id: &str) -> String {
        format!("attachment:{id}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModel {
    pub selection: ModelSelection,
    pub name: String,
    #[serde(default)]
    pub reasoning_efforts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub provider_model_id: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub is_default: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub managed_unavailable: Option<ManagedModelUnavailableReason>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeModelReadMode {
    #[default]
    Automatic,
    Observe,
    Refresh,
}

impl RuntimeModelReadMode {
    pub fn is_automatic(&self) -> bool {
        *self == Self::Automatic
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModelKnown {
    pub models: Vec<RuntimeModel>,
    pub observed_at_ms: i64,
    pub fresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModelReadFailure {
    pub cause: crate::Failure,
    pub at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModelScope {
    pub runtime_id: String,
    pub space: Option<String>,
    pub catalog_model: Option<String>,
}

/// A runtime's models as the host last observed them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModelCatalog {
    #[serde(default)]
    #[uniffi(default = None)]
    pub scope: Option<RuntimeModelScope>,
    #[uniffi(default = "")]
    pub observation_epoch: String,
    #[uniffi(default = 0)]
    pub generation: u64,
    #[uniffi(default = 0)]
    pub version: u64,
    #[uniffi(default = None)]
    pub attempt: Option<u64>,
    #[uniffi(default = None)]
    pub last_good: Option<RuntimeModelKnown>,
    #[uniffi(default = None)]
    pub failure: Option<RuntimeModelReadFailure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RuntimeModelStatus {
    Unread,
    Reading,
    Failed,
    Retained,
    Empty,
    Ready,
}

#[uniffi::export]
pub fn runtime_model_status(observation: Option<RuntimeModelCatalog>) -> RuntimeModelStatus {
    use RuntimeModelStatus::*;
    let Some(observation) = observation else {
        return Unread;
    };
    if observation.attempt.is_some() {
        Reading
    } else if observation.failure.is_some() {
        Failed
    } else if let Some(models) = observation.fresh_models() {
        if models.is_empty() { Empty } else { Ready }
    } else if observation.last_good.is_some() {
        Retained
    } else {
        Unread
    }
}

impl RuntimeModelCatalog {
    pub fn from_models(models: Vec<RuntimeModel>) -> Self {
        Self {
            last_good: Some(RuntimeModelKnown {
                models,
                observed_at_ms: 0,
                fresh: true,
            }),
            ..Self::default()
        }
    }

    pub fn retained_models(&self) -> Option<&[RuntimeModel]> {
        self.last_good.as_ref().map(|known| known.models.as_slice())
    }

    pub fn fresh_models(&self) -> Option<&[RuntimeModel]> {
        let known = self.last_good.as_ref()?;
        (known.fresh && self.attempt.is_none() && self.failure.is_none())
            .then_some(known.models.as_slice())
    }
}

impl RuntimeModel {
    pub fn managed(
        provider_name: &str,
        model: &ProviderModel,
        reasoning_efforts: Option<Vec<String>>,
    ) -> Self {
        Self {
            selection: ModelSelection::Managed {
                model_record_key: model.record_key.clone(),
            },
            name: format!("{}（{provider_name}）", model.display_name()),
            provider_model_id: Some(model.provider_model_id.clone()),
            reasoning_efforts,
            is_default: false,
            managed_unavailable: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FailureClass;

    #[test]
    fn managed_model_unavailable_failure_keeps_reason_specific_class_and_message() {
        let cases = [
            (
                ManagedModelUnavailableReason::Missing,
                "所选会话模型已不存在，请重新选择",
            ),
            (
                ManagedModelUnavailableReason::ProviderDisabled,
                "所选模型所属的提供商已停用，请启用提供商或重新选择",
            ),
            (
                ManagedModelUnavailableReason::RouteDisabled,
                "所选模型路由已停用，请启用路由或重新选择",
            ),
            (
                ManagedModelUnavailableReason::NoAvailableMembers,
                "所选模型路由没有可用成员，请检查成员模型",
            ),
        ];
        for (reason, message) in cases {
            let failure = reason.failure();
            assert_eq!(failure.class(), FailureClass::RejectedInput, "{reason:?}");
            assert_eq!(failure.message, message, "{reason:?}");
            assert_eq!(
                failure.rejected_field.as_deref(),
                Some("模型"),
                "{reason:?}"
            );
        }
    }

    use super::TurnAttachment::{self, *};

    #[test]
    fn only_composer_references_are_unwrapped() {
        let reference = TurnAttachment::upload_reference("a:b");
        assert_eq!(
            TurnAttachment::parse(&reference),
            Uploaded {
                reference: "attachment:a:b"
            }
        );
        assert_eq!(
            TurnAttachment::parse("composer:a:b"),
            Composer { id: "a:b" }
        );
        let path = "/tmp/composer:example";
        assert_eq!(TurnAttachment::parse(path), LocalPath(path));
    }
}
