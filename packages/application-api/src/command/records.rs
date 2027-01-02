use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentIdentityChange {
    pub expected: String,
    /// None assigns a fresh ID to a cloned target.
    pub replacement: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClientViewId(pub String);
uniffi::custom_newtype!(ClientViewId, String);

/// A view keeps its presentation policy until it is released.
/// Isolated windows and remote clients never replace the primary view's preferences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientView {
    Primary(ClientViewId),
    Isolated(ClientViewId),
}

impl ClientView {
    pub fn id(&self) -> &ClientViewId {
        match self {
            Self::Primary(id) | Self::Isolated(id) => id,
        }
    }

    pub fn into_id(self) -> ClientViewId {
        match self {
            Self::Primary(id) | Self::Isolated(id) => id,
        }
    }

    pub fn is_isolated(&self) -> bool {
        matches!(self, Self::Isolated(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct ObservedConversation {
    pub runtime_id: String,
    pub conversation_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision(pub u64);
uniffi::custom_newtype!(Revision, u64);

#[derive(Debug, Clone, Default, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct ExecutionContext {
    pub expected_revision: Option<Revision>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ApplicationReply {
    pub revision: Revision,
    pub response: Response,
    /// Sampled when a remote host returns a reply, outside transcript revisioning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_clock_unix_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
pub struct AttachmentReference {
    pub reference: String,
    pub name: String,
    pub bytes: u64,
}
#[derive(Clone, Serialize, Deserialize, uniffi::Record)]
pub struct AttachmentContent {
    pub media_type: Option<String>,
    #[serde(with = "crate::bytes")]
    pub bytes: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentRange {
    pub offset: u64,
    pub length: u32,
}

pub const MAX_ATTACHMENT_RANGE_BYTES: u32 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TranscriptFileSource {
    Attachment { block_index: u32 },
    Link { href: String },
}

#[derive(Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TranscriptFile {
    Path {
        path: String,
    },
    Content {
        name: String,
        content: AttachmentContent,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryClass {
    Observation,
    Effect,
}
