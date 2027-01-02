use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    Idle,
    Running,
    Stopping,
    Failed,
    Elsewhere,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct FailureNotice {
    pub id: String,
    pub message_id: Option<String>,
    pub failure: RuntimeFailureKind,
    pub detail: Option<String>,
    pub retry: Option<RuntimeRetry>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationActions {
    #[serde(default)]
    pub input_access: InputAccess,
    pub can_send: bool,
    pub can_cancel: bool,
    pub can_switch: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum InputAccess {
    #[default]
    Editable,
    CheckingControl,
    ExternalController,
    /// Input is queued by the external controller using its own model, effort and permissions.
    ExternalQueue,
    ControlUnavailable,
    ExternalExecution,
    ReadOnly,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct FollowUp {
    /// Admission for each question or approval, including locally queued answers whose draft can return.
    #[serde(default)]
    #[uniffi(default = [])]
    pub interaction_replies: Vec<InteractionReplyAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub failure_notice: Option<FailureNotice>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub context_preparation: Option<ContextPreparation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub control_handoff: Option<ControlHandoff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub external_controller: Option<ExternalController>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub guest_connection_lost: bool,
    pub queue: Vec<QueuedMessage>,
    pub paused: Option<QueuePause>,
    #[serde(default)]
    pub waiting: Option<QueueWait>,
    #[serde(default)]
    pub can_stop_sub_agents: bool,
    #[serde(default)]
    pub can_queue: bool,
    pub can_steer: bool,
    #[serde(default)]
    pub can_resume: bool,
    #[serde(default)]
    pub can_compact: bool,
    #[serde(default)]
    pub is_compacting: bool,
    #[serde(default)]
    pub editable: Vec<EditableMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub edit_unavailable_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub edit_in_place_unavailable_reason: Option<String>,
    #[serde(default)]
    pub can_fork: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct InteractionReplyAccess {
    pub interaction_id: String,
    pub allowed: bool,
    pub answer_in_parent: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ControlHandoff {
    CanRelease,
    Releasing,
    Released,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EditableMessage {
    pub message_id: String,
    pub in_place: bool,
    #[serde(default)]
    #[uniffi(default = false)]
    pub delete_only: bool,
    #[serde(default)]
    #[uniffi(default = false)]
    pub delete_following: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub following_turns: Option<u32>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum EditPlacement {
    InPlace,
    Fork,
}

/// Facts about input admitted by another process, supplied by the host core.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ExternalController {
    pub name: String,
    pub uses_owner_settings: bool,
    pub takeover: TakeoverAvailability,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum TakeoverMethod {
    Session,
    ProcessConfirmed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TakeoverAvailability {
    pub owner_token: String,
    pub method: Option<TakeoverMethod>,
    pub unavailable_reason: Option<String>,
    pub confirmation: Option<TakeoverConfirmation>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct TakeoverConfirmation {
    pub title: crate::LocalizedText,
    pub paragraphs: Vec<crate::LocalizedText>,
    pub action: crate::LocalizedText,
}
