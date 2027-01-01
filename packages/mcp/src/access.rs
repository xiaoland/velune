use super::{
    DiscoveryKind, FindKind, Object, Reference, RemoteSettingsSection, Request, Result, View,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The scope needed to route a request. Session access is checked separately
/// once the referenced conversation or task has been resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestAccess {
    Configuration,
    DeviceSessions,
    Discovery,
    Session,
}

impl Request {
    pub fn access(&self) -> RequestAccess {
        use RequestAccess::*;
        match self {
            Self::Library(request)
                if matches!(
                    request.operation,
                    crate::Library::LoadedResources { .. } | crate::Library::SetOverride { .. }
                ) =>
            {
                DeviceSessions
            }
            Self::Configure(_) | Self::Library(_) => Configuration,
            Self::Discover(discover) if discover.kind == DiscoveryKind::Schedule => DeviceSessions,
            Self::Discover(_) => Configuration,
            Self::Conversation(_) | Self::Schedule(_) => DeviceSessions,
            Self::Find(find) => match find.kind {
                FindKind::Routes | FindKind::Providers | FindKind::Config | FindKind::Settings => {
                    Configuration
                }
                FindKind::Schedules => DeviceSessions,
                FindKind::Devices | FindKind::Runtimes => Discovery,
                FindKind::Conversations | FindKind::BackgroundTasks => Session,
            },
            Self::Read(read) => match read.reference.parse::<Reference>() {
                Ok(Reference::Device { object, .. }) => match object {
                    Object::Route(_) | Object::Provider(_) | Object::Config(_) => Configuration,
                    Object::Runtime(_) if read.view == Some(View::Effective) => Configuration,
                    Object::Runtime(_) => Discovery,
                    Object::Schedule(_) | Object::ScheduleRun { .. } => DeviceSessions,
                    _ => Session,
                },
                _ => Session,
            },
            Self::Submit(_)
            | Self::Answer(_)
            | Self::Watch(_)
            | Self::Stop(_)
            | Self::Attach(_)
            | Self::AttachFile { .. }
            | Self::AttachmentReceipt(_) => Session,
        }
    }

    pub fn remote_access(&self) -> Result<RequestAccess> {
        if let Self::Configure(configure) = self
            && configure.remote_settings().is_some()
        {
            return Err(RemoteSettingsSection::forbidden());
        }
        Ok(self.access())
    }

    /// Check references that identify a conversation before dispatch. Opaque handles,
    /// inbox queries and device-local task IDs still require the scoped application lookup.
    pub fn check_session_share(
        &self,
        access_for: impl Fn(&str) -> Option<SessionAccess>,
    ) -> Result<()> {
        use super::{Code, Error, Target};
        let denied = || Error::new(Code::Unauthorized, "设备尚未授权此会话或动作");
        if self.requires_device_sessions() {
            return Err(denied());
        }
        let selected = match self {
            Request::Find(find) if find.kind == FindKind::Runtimes => return Err(denied()),
            Request::Find(_) => None,
            Request::Read(read) => match read.reference.parse::<Reference>() {
                Ok(Reference::Device {
                    object: Object::Attachment(_) | Object::BackgroundTask(_),
                    ..
                }) => None,
                _ => Some((read.reference.as_str(), SessionAction::Read)),
            },
            Request::Watch(watch) => Some((watch.turn_ref.as_str(), SessionAction::Read)),
            Request::Submit(submit) => match &submit.target {
                Target::Existing { conversation_ref } => {
                    Some((conversation_ref.as_str(), SessionAction::Send))
                }
                Target::New { .. } => return Err(denied()),
            },
            Request::Answer(answer) => Some((answer.interaction_ref.as_str(), SessionAction::Send)),
            Request::Stop(stop) => match stop.reference.parse::<Reference>()? {
                Reference::Device {
                    object: Object::BackgroundTask(_),
                    ..
                } => None,
                _ => Some((stop.reference.as_str(), SessionAction::Stop)),
            },
            Request::Attach(upload) | Request::AttachFile { upload, .. } => Some((
                upload.conversation_ref.as_deref().ok_or_else(denied)?,
                SessionAction::Send,
            )),
            Request::AttachmentReceipt(receipt) => Some((
                receipt.conversation_ref.as_deref().ok_or_else(denied)?,
                SessionAction::Send,
            )),
            Request::Conversation(_)
            | Request::Schedule(_)
            | Request::Discover(_)
            | Request::Library(_)
            | Request::Configure(_) => {
                return Err(denied());
            }
        };
        if let Some((raw, action)) = selected
            && !raw.starts_with("agents://")
        {
            match raw.parse::<Reference>()? {
                Reference::Inbox | Reference::Connection if action == SessionAction::Read => {}
                Reference::Device { object, .. } => {
                    let id = object.conversation().ok_or_else(denied)?;
                    let allowed = access_for(id).ok_or_else(denied)?;
                    if !allowed.permits(action) {
                        return Err(denied());
                    }
                    if action == SessionAction::Stop && !matches!(object, Object::Turn { .. }) {
                        return Err(Error::new(
                            Code::Unsupported,
                            "停止需要精确轮次或后台任务引用",
                        ));
                    }
                }
                _ => return Err(denied()),
            }
        }
        Ok(())
    }

    pub fn requires_configuration(&self) -> bool {
        self.access() == RequestAccess::Configuration
    }

    pub fn requires_device_sessions(&self) -> bool {
        self.access() == RequestAccess::DeviceSessions
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionAction {
    Read,
    Send,
    Stop,
}

#[derive(Debug, Clone)]
pub enum Scope {
    Device,
    SessionControl,
    DeviceConfiguration,
    Sessions(BTreeMap<String, SessionAccess>),
}

impl Scope {
    pub fn permits_request(&self, access: RequestAccess) -> bool {
        match access {
            RequestAccess::Configuration => self.permits_configuration(),
            RequestAccess::DeviceSessions => self.permits_device_sessions(),
            RequestAccess::Discovery => true,
            RequestAccess::Session => !matches!(self, Self::DeviceConfiguration),
        }
    }

    pub fn permits_session(&self, id: &str, action: SessionAction) -> bool {
        match self {
            Self::Device | Self::SessionControl => true,
            Self::DeviceConfiguration => false,
            Self::Sessions(sessions) => sessions
                .get(id)
                .is_some_and(|access| access.permits(action)),
        }
    }

    pub fn permits_configuration(&self) -> bool {
        matches!(self, Self::Device | Self::DeviceConfiguration)
    }

    pub fn permits_device_sessions(&self) -> bool {
        matches!(self, Self::Device | Self::SessionControl)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionAccess {
    pub read: bool,
    pub send: bool,
    pub stop: bool,
}

impl SessionAccess {
    pub fn permits(self, action: SessionAction) -> bool {
        match action {
            SessionAction::Read => self.read,
            SessionAction::Send => self.send,
            SessionAction::Stop => self.stop,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Code, Read, Stop};

    #[test]
    fn sharing_a_conversation_limits_both_the_action_and_the_target() {
        let grant = |id: &str| {
            (id == "one").then_some(SessionAccess {
                read: true,
                send: false,
                stop: true,
            })
        };
        let reference = "velune://devices/host/conversations/one";
        let read = |id| {
            Request::Read(Read::new(format!(
                "velune://devices/host/conversations/{id}"
            )))
        };
        let stop = |reference: &str| {
            Request::Stop(Stop {
                reference: reference.into(),
            })
        };
        read("one").check_session_share(grant).unwrap();
        assert_eq!(
            read("other").check_session_share(grant).unwrap_err().code,
            Code::Unauthorized
        );
        assert_eq!(
            stop(reference).check_session_share(grant).unwrap_err().code,
            Code::Unsupported
        );
        let turn = stop(&format!("{reference}/turns/active"));
        turn.check_session_share(grant).unwrap();
        let read_only = |id: &str| {
            grant(id).map(|access| SessionAccess {
                stop: false,
                ..access
            })
        };
        assert_eq!(
            turn.check_session_share(read_only).unwrap_err().code,
            Code::Unauthorized
        );
    }
}
