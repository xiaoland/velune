use std::{fmt, str::FromStr};

use percent_encoding::percent_decode_str;

use crate::{Code, Error};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    Inbox,
    Connection,
    Device { device: String, object: Object },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Object {
    Runtime(String),
    Conversation(String),
    Message {
        conversation: String,
        message: String,
    },
    Turn {
        conversation: String,
        turn: String,
    },
    Interaction {
        conversation: String,
        turn: String,
        interaction: String,
    },
    Attachment(String),
    Schedule(String),
    ScheduleRun {
        schedule: String,
        run: String,
    },
    BackgroundTask(String),
    Provider(String),
    Route(String),
    Config(String),
    HarnessCandidate(String),
    ProviderCandidate(String),
}

impl serde::Serialize for Reference {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}
impl<'de> serde::Deserialize<'de> for Reference {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <String as serde::Deserialize>::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

impl Reference {
    pub fn new(device: impl Into<String>, object: Object) -> Self {
        Self::Device {
            device: device.into(),
            object,
        }
    }

    pub fn device(&self) -> Option<&str> {
        match self {
            Self::Inbox | Self::Connection => None,
            Self::Device { device, .. } => Some(device),
        }
    }
}

impl Object {
    pub fn conversation(&self) -> Option<&str> {
        match self {
            Self::Conversation(id) => Some(id),
            Self::Message { conversation, .. }
            | Self::Turn { conversation, .. }
            | Self::Interaction { conversation, .. } => Some(conversation),
            _ => None,
        }
    }
}

fn invalid() -> Error {
    Error::new(Code::InvalidArgument, "无效的 Velune 引用")
}

fn segment(raw: &str) -> Result<String, Error> {
    let mut bytes = raw.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' if bytes.next().is_some_and(|b| b.is_ascii_hexdigit())
                && bytes.next().is_some_and(|b| b.is_ascii_hexdigit()) => {}
            b if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b':') => {}
            _ => return Err(invalid()),
        }
    }
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .map_err(|_| invalid())?;
    if decoded.is_empty() || decoded.len() > 4096 || decoded.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(decoded.into_owned())
}

fn encode(f: &mut fmt::Formatter<'_>, id: &str) -> fmt::Result {
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'~')
            || (byte == b'.' && !matches!(id, "." | ".."))
        {
            write!(f, "{}", char::from(byte))?;
        } else {
            write!(f, "%{byte:02X}")?;
        }
    }
    Ok(())
}

impl FromStr for Reference {
    type Err = Error;

    fn from_str(value: &str) -> Result<Self, Error> {
        if value == crate::INBOX_REF {
            return Ok(Self::Inbox);
        }
        if value == crate::CONNECTION_REF {
            return Ok(Self::Connection);
        }
        let parts = value
            .strip_prefix("velune://devices/")
            .ok_or_else(invalid)?;
        if parts.len() > 50_000 {
            return Err(invalid());
        }
        let segments: Vec<_> = parts.splitn(8, '/').collect();
        let [device, path @ ..] = segments.as_slice() else {
            return Err(invalid());
        };
        let object = match path {
            ["runtimes", r] => Object::Runtime(segment(r)?),
            ["conversations", c] => Object::Conversation(segment(c)?),
            ["conversations", c, "messages", m] => Object::Message {
                conversation: segment(c)?,
                message: segment(m)?,
            },
            ["conversations", c, "turns", t] => Object::Turn {
                conversation: segment(c)?,
                turn: segment(t)?,
            },
            ["conversations", c, "turns", t, "interactions", i] => Object::Interaction {
                conversation: segment(c)?,
                turn: segment(t)?,
                interaction: segment(i)?,
            },
            ["attachments", a] => Object::Attachment(segment(a)?),
            ["schedules", s] => Object::Schedule(segment(s)?),
            ["schedules", s, "runs", r] => Object::ScheduleRun {
                schedule: segment(s)?,
                run: segment(r)?,
            },
            ["background-tasks", b] => Object::BackgroundTask(segment(b)?),
            ["routes", r] => Object::Route(segment(r)?),
            ["providers", p] => Object::Provider(segment(p)?),
            ["config" | "settings", s] => Object::Config(segment(s)?),
            ["harness-candidates", c] => Object::HarnessCandidate(segment(c)?),
            ["provider-candidates", c] => Object::ProviderCandidate(segment(c)?),
            _ => return Err(invalid()),
        };
        Ok(Self::new(segment(device)?, object))
    }
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (device, object) = match self {
            Self::Inbox => return f.write_str(crate::INBOX_REF),
            Self::Connection => return f.write_str(crate::CONNECTION_REF),
            Self::Device { device, object } => (device, object),
        };
        f.write_str("velune://devices/")?;
        encode(f, device)?;
        let segments: &[&str] = match object {
            Object::Runtime(r) => &["runtimes", r],
            Object::Conversation(c) => &["conversations", c],
            Object::Message {
                conversation,
                message,
            } => &["conversations", conversation, "messages", message],
            Object::Turn { conversation, turn } => &["conversations", conversation, "turns", turn],
            Object::Interaction {
                conversation,
                turn,
                interaction,
            } => &[
                "conversations",
                conversation,
                "turns",
                turn,
                "interactions",
                interaction,
            ],
            Object::Attachment(a) => &["attachments", a],
            Object::Schedule(s) => &["schedules", s],
            Object::ScheduleRun { schedule, run } => &["schedules", schedule, "runs", run],
            Object::BackgroundTask(b) => &["background-tasks", b],
            Object::Route(r) => &["routes", r],
            Object::Provider(p) => &["providers", p],
            Object::Config(s) if crate::RemoteSettingsSection::parse(s).is_some() => {
                &["settings", s]
            }
            Object::Config(s) => &["config", s],
            Object::HarnessCandidate(c) => &["harness-candidates", c],
            Object::ProviderCandidate(c) => &["provider-candidates", c],
        };
        for segment in segments {
            f.write_str("/")?;
            encode(f, segment)?;
        }
        Ok(())
    }
}
