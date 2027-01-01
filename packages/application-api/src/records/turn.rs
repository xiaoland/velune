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
    pub reasoning_efforts: Vec<String>,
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

/// A runtime's models as the host last observed them.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModelCatalog {
    pub models: Vec<RuntimeModel>,
    /// Unix milliseconds of the read that produced `models`; absent when the host
    /// has not kept one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub observed_at_ms: Option<u64>,
    /// A newer read is under way; `DataTopic::RuntimeModels` announces its result.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub refreshing: bool,
    /// The latest refresh that failed; `models` is then the last list that was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub refresh_failure: Option<RuntimeModelRefreshFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeModelRefreshFailure {
    pub message: String,
    /// Unix milliseconds of the failed attempt.
    pub at_ms: u64,
}

impl std::ops::Deref for RuntimeModelCatalog {
    type Target = Vec<RuntimeModel>;
    fn deref(&self) -> &Vec<RuntimeModel> {
        &self.models
    }
}

impl RuntimeModel {
    pub fn managed(
        provider_name: &str,
        model: &ProviderModel,
        reasoning_efforts: Vec<String>,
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
