use serde::{Deserialize, Serialize};

use crate::{Code, Error, Result};

pub const INBOX_REF: &str = "velune://me/inbox";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Watch {
    pub turn_ref: String,
    pub enabled: bool,
    #[serde(default = "auto_wake_default")]
    pub auto_wake: bool,
}

fn auto_wake_default() -> bool {
    true
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Pull,
    LocalWake,
    Webhook,
}

#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchResult {
    pub turn_ref: String,
    pub watching: bool,
    pub auto_wake: bool,
    pub delivery: Delivery,
    pub cursor: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub event_id: String,
    pub sequence: u64,
    pub turn_ref: String,
    pub conversation_ref: String,
    pub revision: u64,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum EventKind {
    #[serde(rename = "turn.input_required")]
    InputRequired {
        interaction_ref: String,
        recipient: Recipient,
    },
    #[serde(rename = "turn.finished")]
    Finished { terminal_state: TerminalState },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recipient {
    Initiator,
    Human,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalState {
    Completed,
    Failed,
    Cancelled,
}

impl TerminalState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxPage {
    #[serde(rename = "ref")]
    pub reference: String,
    pub events: Vec<Event>,
    pub next_cursor: String,
    pub has_more: bool,
    pub gap: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earliest_cursor: Option<String>,
}

pub fn inbox_sequence(cursor: Option<&str>) -> Result<u64> {
    let Some(cursor) = cursor else { return Ok(0) };
    cursor
        .parse::<u64>()
        .ok()
        .filter(|sequence| *sequence <= i64::MAX as u64)
        .ok_or_else(|| Error::new(Code::InvalidArgument, "无效收件箱游标"))
}
