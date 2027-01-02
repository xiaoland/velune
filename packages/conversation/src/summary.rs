use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "source", content = "text", rename_all = "camelCase")]
pub enum ConversationTitle {
    Native(String),
    Generated(String),
    FirstMessage(String),
    Untitled,
}
#[uniffi::export]
impl ConversationTitle {
    #[uniffi::method(name = "displayText")]
    pub fn display(&self) -> String {
        self.display_text().into()
    }
}
impl ConversationTitle {
    pub fn display_text(&self) -> &str {
        self.display_text_if_named().unwrap_or("未命名会话")
    }

    pub fn display_text_if_named(&self) -> Option<&str> {
        match self {
            Self::Native(text) | Self::Generated(text) | Self::FirstMessage(text) => {
                let text = agent_message::strip(attachment_list::strip(text));
                (!text.trim().is_empty()).then_some(text)
            }
            Self::Untitled => None,
        }
    }
    pub fn refresh(&mut self, first_user_text: Option<&str>) {
        if !matches!(self, Self::Native(_) | Self::Generated(_)) {
            *self = conversation_title(None, first_user_text);
        }
    }
}

#[derive(
    Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, uniffi::Enum,
)]
#[serde(rename_all = "lowercase")]
pub enum ConversationInitiator {
    #[default]
    Human,
    Agent,
    Automation,
}

impl ConversationInitiator {
    pub fn from_first_user_text(text: &str) -> Option<Self> {
        agent_message::split(text).map(|_| Self::Agent)
    }

    pub fn from_history_start(messages: &[Message]) -> Option<Self> {
        messages
            .iter()
            .find(|message| message.role == MessageRole::User)?
            .blocks
            .iter()
            .find_map(|block| match block {
                MessageBlock::Text { text } => Self::from_first_user_text(text),
                _ => None,
            })
    }
}

impl ConversationSummary {
    pub fn legacy_content_activity(&self) -> Option<i64> {
        self.native_activity
            .as_ref()
            .map_or(self.updated_at_unix_ms, |activity| {
                activity.content_at_unix_ms.max(
                    activity
                        .failure
                        .as_ref()
                        .and_then(|failure| failure.occurred_at_unix_ms),
                )
            })
    }

    pub fn origin(&self) -> ConversationOrigin {
        ConversationOrigin::from_initiator(self.initiator)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct NativeReadState {
    pub conversation_id: String,
    pub revision: String,
    pub unread: bool,
}

/// The last attention-worthy entry of a native journal. Journal positions are
/// scoped to a conversation; the timestamp is only for migrating old read marks.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ContentVersion {
    pub message_id: String,
    #[serde(default)]
    #[uniffi(default = 0)]
    pub segment: u32,
    pub sequence: u64,
    pub legacy_unix_ms: Option<i64>,
}

impl ContentVersion {
    pub fn order(&self) -> (u32, u64) {
        (self.segment, self.sequence)
    }
}

/// Activity with a native transcript source. Directory writes alone do not
/// advance this watermark. The latest failure remains until the branch progresses.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct NativeConversationActivity {
    pub content_at_unix_ms: Option<i64>,
    pub failure: Option<NativeFailureActivity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct NativeFailureActivity {
    pub event_id: String,
    pub occurred_at_unix_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ConversationSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub native_activity: Option<NativeConversationActivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub content_version: Option<ContentVersion>,
    pub title: ConversationTitle,
    pub updated_at_unix_ms: Option<i64>,
    pub created_at_unix_ms: Option<i64>,
    pub runtime_id: String,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub can_rename: bool,
    #[serde(default)]
    pub can_delete: bool,
    #[serde(default)]
    pub parent_conversation_id: Option<String>,
    #[serde(default)]
    pub native_read_state: Option<NativeReadState>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub fork_parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub initiator: Option<ConversationInitiator>,
}

pub fn conversation_title(
    native_name: Option<&str>,
    first_user_text: Option<&str>,
) -> ConversationTitle {
    fn readable(text: &str) -> Option<String> {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!text.is_empty()).then(|| text.chars().take(80).collect())
    }
    let native_name = native_name.map(attachment_list::strip);
    let first_user_text = first_user_text.map(attachment_list::strip);
    if let Some(text) = native_name.filter(|text| !text.trim().is_empty()) {
        ConversationTitle::Native(text.trim().into())
    } else if let Some(text) = first_user_text.and_then(readable) {
        ConversationTitle::FirstMessage(text)
    } else {
        ConversationTitle::Untitled
    }
}

pub fn first_user_text(messages: &[Message]) -> Option<&str> {
    messages
        .iter()
        .filter(|m| m.role == MessageRole::User)
        .flat_map(|m| &m.blocks)
        .find_map(|block| match block {
            MessageBlock::Text { text } if !text.trim().is_empty() => Some(text.as_str()),
            _ => None,
        })
}

#[cfg(test)]
mod initiator_tests {
    use super::*;

    #[test]
    fn collaboration_trailer_only_attributes_the_first_user_message() {
        let sender = agent_message::Sender {
            runtime_name: "Pi".into(),
            title: "Synthetic caller".into(),
            conversation_id: "pi:caller".into(),
        };
        let context = |role, blocks| Message {
            delivery: Default::default(),
            completed: true,
            id: "fixture".into(),
            role,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks,
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
        };
        let collaboration = context(
            MessageRole::User,
            vec![MessageBlock::Text {
                text: agent_message::compose("Check a file", &sender),
            }],
        );
        assert_eq!(
            ConversationInitiator::from_history_start(std::slice::from_ref(&collaboration)),
            Some(ConversationInitiator::Agent)
        );
        assert_eq!(
            ConversationInitiator::from_history_start(&[
                context(MessageRole::User, Vec::new()),
                collaboration,
            ]),
            None
        );
    }
}
