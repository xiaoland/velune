use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInteraction {
    pub id: String,
    pub kind: InteractionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub tool_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub source: Option<InteractionSource>,
}

/// Attribution for display and activity tracking. Replies always use the
/// enclosing interaction ID, even when several callbacks share one tool.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct InteractionSource {
    pub conversation_id: String,
    pub turn_id: Option<String>,
    pub sub_agent: bool,
    pub approval: Option<ApprovalContext>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalContext {
    pub action: ApprovalAction,
    pub approval_id: Option<String>,
    pub environment_id: Option<String>,
    pub network_host: Option<String>,
    pub network_protocol: Option<String>,
    pub grant_root: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalAction {
    Command,
    WriteStdin,
    FileChange,
}

/// Which surfaces can present a decision. A compact remote, notification or
/// digit shortcut cannot provide a deliberate review of the request.
#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalMode {
    #[default]
    Standard,
    /// Show the full request. Never focus the grant or take a digit shortcut.
    Explicit,
    /// Only the native client has the required interaction or disclosure.
    /// There are no local decisions. Cancellation is still available.
    NativeOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum InteractionKind {
    Approval {
        title: String,
        detail: String,
        options: Vec<InteractionOption>,
        #[serde(default)]
        mode: ApprovalMode,
    },
    UserInput {
        questions: Vec<InteractionQuestion>,
    },
    AsyncUserInput {
        questions: Vec<InteractionQuestion>,
        delivery: AsyncQuestionDelivery,
    },
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum AsyncQuestionDelivery {
    NativeReply,
    ConversationInput,
}

impl RuntimeInteraction {
    pub fn requires_live_reply(&self) -> bool {
        !matches!(
            self.kind,
            InteractionKind::AsyncUserInput {
                delivery: AsyncQuestionDelivery::ConversationInput,
                ..
            }
        )
    }
    pub fn blocks_turn(&self) -> bool {
        !matches!(self.kind, InteractionKind::AsyncUserInput { .. })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct InteractionOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub approval_kind: Option<ApprovalOptionKind>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ApprovalOptionKind {
    AllowOnce,
    RejectOnce,
    AllowAlways,
    RejectAlways,
    Cancel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct InteractionQuestion {
    pub id: String,
    pub text: String,
    pub options: Vec<InteractionOption>,
    pub secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub default_text: Option<String>,
    #[serde(default)]
    #[uniffi(default = false)]
    pub multiline: bool,
    #[serde(default = "question_allows_other")]
    #[uniffi(default = true)]
    pub allow_other: bool,
    #[serde(default)]
    #[uniffi(default = false)]
    pub multiple: bool,
}
fn question_allows_other() -> bool {
    true
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum RuntimeInteractionReply {
    Decision {
        #[serde(rename = "optionId")]
        option_id: String,
    },
    Answers {
        answers: Vec<InteractionAnswer>,
    },
    Cancel,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct InteractionAnswer {
    pub question_id: String,
    pub values: Vec<String>,
}
