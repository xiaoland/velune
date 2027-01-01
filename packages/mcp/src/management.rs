use serde::{Deserialize, Serialize};

use crate::Input;

/// Replacing a past message does not accept options reserved for a new submission.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct EditOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Conversation {
    CreateDraft {
        runtime_ref: String,
        cwd: Option<String>,
        project_ref: Option<String>,
        model: Option<String>,
        idempotency_key: Option<String>,
        submission_token: Option<String>,
    },
    Rename {
        conversation_ref: String,
        title: String,
        if_revision: Option<String>,
    },
    Archive {
        conversation_ref: String,
        if_revision: Option<String>,
    },
    Restore {
        conversation_ref: String,
        if_revision: Option<String>,
    },
    Move {
        conversation_ref: String,
        project_id: Option<String>,
        if_revision: Option<String>,
    },
    Fork {
        conversation_ref: String,
        message_id: String,
        idempotency_key: Option<String>,
        submission_token: Option<String>,
    },
    EditMessage {
        conversation_ref: String,
        message_id: String,
        placement: EditPlacement,
        expected_revision: String,
        input: Input,
        options: Option<EditOptions>,
        idempotency_key: Option<String>,
        submission_token: Option<String>,
    },
}

impl Conversation {
    pub fn reference(&self) -> &str {
        match self {
            Self::CreateDraft { runtime_ref, .. } => runtime_ref,
            Self::Rename {
                conversation_ref, ..
            }
            | Self::Archive {
                conversation_ref, ..
            }
            | Self::Restore {
                conversation_ref, ..
            }
            | Self::Move {
                conversation_ref, ..
            }
            | Self::Fork {
                conversation_ref, ..
            }
            | Self::EditMessage {
                conversation_ref, ..
            } => conversation_ref,
        }
    }

    pub fn reference_mut(&mut self) -> &mut String {
        match self {
            Self::CreateDraft { runtime_ref, .. } => runtime_ref,
            Self::Rename {
                conversation_ref, ..
            }
            | Self::Archive {
                conversation_ref, ..
            }
            | Self::Restore {
                conversation_ref, ..
            }
            | Self::Move {
                conversation_ref, ..
            }
            | Self::Fork {
                conversation_ref, ..
            }
            | Self::EditMessage {
                conversation_ref, ..
            } => conversation_ref,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum EditPlacement {
    InPlace,
    Fork,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Schedule {
    Create {
        definition: ScheduleDefinition,
        target: Option<ScheduleTarget>,
    },
    Update {
        schedule_ref: String,
        if_revision: String,
        definition: ScheduleDefinition,
        target: Option<ScheduleTarget>,
    },
    Pause {
        schedule_ref: String,
        if_revision: String,
    },
    Enable {
        schedule_ref: String,
        if_revision: String,
    },
    RunOnce {
        schedule_ref: String,
        if_revision: String,
        idempotency_key: Option<String>,
        submission_token: Option<String>,
    },
    Delete {
        schedule_ref: String,
        if_revision: String,
    },
}

impl Schedule {
    pub fn reference(&self) -> Option<&str> {
        match self {
            Self::Create { target, .. } => target.as_ref()?.reference(),
            Self::Update { schedule_ref, .. }
            | Self::Pause { schedule_ref, .. }
            | Self::Enable { schedule_ref, .. }
            | Self::RunOnce { schedule_ref, .. }
            | Self::Delete { schedule_ref, .. } => Some(schedule_ref),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ScheduleDefinition {
    pub name: String,
    pub prompt: String,
    pub rrule: String,
    pub time_zone: String,
    pub enabled: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub notify_only_failures: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleTarget {
    CurrentConversation {},
    ExistingConversation {
        conversation_ref: String,
    },
    NewConversation {
        runtime_ref: String,
        #[serde(default)]
        working_directories: Vec<String>,
        #[serde(default)]
        worktree: bool,
    },
}

impl ScheduleTarget {
    fn reference(&self) -> Option<&str> {
        match self {
            Self::CurrentConversation {} => None,
            Self::ExistingConversation { conversation_ref } => Some(conversation_ref),
            Self::NewConversation { runtime_ref, .. } => Some(runtime_ref),
        }
    }
}

pub const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_ATTACHMENT_BASE64: usize = MAX_ATTACHMENT_BYTES.div_ceil(3) * 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "server", schemars(inline))]
pub struct Attach {
    pub device: Option<String>,
    pub conversation_ref: Option<String>,
    pub name: String,
    #[cfg_attr(feature = "server", schemars(length(max = 27962028)))]
    pub bytes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "server", schemars(inline))]
pub struct ChatGptAttach {
    pub device: Option<String>,
    pub conversation_ref: Option<String>,
    pub file: ChatGptFile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "server", schemars(inline))]
pub struct ChatGptFile {
    pub download_url: String,
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentReceipt {
    pub device: Option<String>,
    pub conversation_ref: Option<String>,
    pub file_id: String,
}
