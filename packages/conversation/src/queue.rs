use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessage {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub submission_id: Option<String>,
    pub text: String,
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub edit_context: Option<QueuedMessageEditContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub steer_availability: Option<QueueSteerAvailability>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[uniffi(default = false)]
    pub pending_steer: bool,
    #[serde(default)]
    #[uniffi(default = false)]
    pub delivery_locked: bool,
    // The C# generator cannot emit default values for nested records.
    // C# reads them from the wire and supplies them explicitly on construction.
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), uniffi(default))]
    pub actions: QueuedMessageActions,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessageActions {
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), uniffi(default))]
    pub edit: QueuedMessageActionReview,
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), uniffi(default))]
    pub withdraw: QueuedMessageActionReview,
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), uniffi(default))]
    pub remove: QueuedMessageActionReview,
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), uniffi(default))]
    pub steer: QueuedMessageActionReview,
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), uniffi(default))]
    pub retry_unknown: QueuedMessageActionReview,
    #[serde(default)]
    #[cfg_attr(not(target_os = "windows"), uniffi(default))]
    pub discard_unknown: QueuedMessageActionReview,
    #[serde(default)]
    #[uniffi(default = [])]
    pub moves: Vec<QueuedMessageMoveReview>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessageActionReview {
    #[serde(default)]
    #[uniffi(default = false)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub disabled_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub expected_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub operation_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessageMoveReview {
    #[serde(default)]
    #[uniffi(default = 0)]
    pub row_index: u32,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub operation_index: u32,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub expected_revision: u64,
    #[serde(default)]
    #[uniffi(default = false)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub disabled_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QueueSteerAvailability {
    Available,
    NoActiveTurn,
    PreparingContext,
    InputUnavailable,
    DifferentRuntime,
    NativeUnsupported,
    PermissionUnavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct QueuedMessageEditContext {
    pub revision: u64,
    pub runtime_id: String,
    pub selection: Option<ModelSelection>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QueueWait {
    ContextPreparation,
    SubAgents,
    Control,
    DeliveryConfirmation,
    ExternalController,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ContextPreparation {
    pub queued_message_id: String,
    pub work_id: String,
    pub target_runtime_id: String,
    pub is_preparing: bool,
    pub is_dispatching: bool,
    pub can_edit_message: bool,
    pub can_retry_summary: bool,
    /// Why the last preparation attempt failed; absent while running or after a cancellation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub failure: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum QueuePause {
    TurnStopped,
    TurnFailed,
    SendFailed,
    DeliveryUnknown,
}
