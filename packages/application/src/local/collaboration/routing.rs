use super::*;
use operations::Tracking;
use velune_mcp::{Code, Error, Reference, Request};

pub(crate) enum LocalCall {
    Core(Box<Request>),
    EnvironmentPaths(Box<dyn FnOnce() -> velune_mcp::Result + Send>),
}

impl Operation {
    fn device(&self) -> velune_mcp::Result<Option<String>> {
        fn device_of(raw: &str) -> velune_mcp::Result<Option<String>> {
            Ok(raw.parse::<Reference>()?.device().map(str::to_owned))
        }
        match self {
            Self::Core(request) => request.device(),
            Self::EnvironmentPaths { device } => Ok(Some(device.clone())),
            Self::Turns(query) => Ok(query.device.clone()),
            Self::FollowUp(f) => device_of(&f.turn_ref),
            Self::Tracking(op) => match op {
                Tracking::Create(reference) | Tracking::Form(reference) => device_of(reference),
                Tracking::Get { id, .. } | Tracking::Cancel(id) | Tracking::Answer { id, .. } => id
                    .split_once(':')
                    .map(|(device, _)| Some(device.into()))
                    .ok_or_else(|| Error::new(Code::InvalidArgument, "无效的跟踪任务引用")),
            },
            Self::Track(target) => match target.as_ref() {
                TrackTarget::Key { device, .. } => Ok(device.clone()),
                TrackTarget::Turns(turns) => {
                    Ok(turns.first().and_then(Reference::device).map(str::to_owned))
                }
            },
        }
    }
}

impl CoreRuntime {
    /// Resolve a reference at its ingress exactly once. The executing device
    /// owns turn history, idempotency, native settings and task observations.
    pub(crate) fn route_mcp(
        &mut self,
        caller: McpCaller,
        operation: Operation,
        reply: Reply,
        bridge: Option<&dyn crate::RemoteConfigBridge>,
    ) -> Option<(McpCaller, LocalCall, Reply)> {
        let destination = operation.device().and_then(|target| match target {
            Some(id) if id != self.mcp_device()? => Ok(Some(id)),
            _ => Ok(None),
        });
        match destination {
            Err(e) => {
                let _ = reply.send(Err(e));
                return None;
            }
            Ok(Some(device)) => {
                if let Some(bridge) = bridge.filter(|_| caller.can_route()) {
                    match serde_json::to_value(operation) {
                        Ok(payload) => bridge.route_mcp(device, caller.principal, payload, reply),
                        Err(_) => {
                            let _ = reply
                                .send(Err(Error::new(Code::InvalidArgument, "无法编码设备请求")));
                        }
                    }
                } else {
                    let _ = reply.send(Err(Error::new(Code::NotFound, "该引用属于其他设备")));
                }
                return None;
            }
            Ok(None) => {}
        }
        let result = match operation {
            Operation::Core(request) => return Some((caller, LocalCall::Core(request), reply)),
            Operation::EnvironmentPaths { device } => {
                match self.prepare_environment_paths(&caller, &device) {
                    Ok(work) => return Some((caller, work, reply)),
                    Err(e) => Err(e),
                }
            }
            Operation::FollowUp(request) => {
                self.mcp_follow_up(caller, request, reply);
                return None;
            }
            Operation::Turns(query) => self.mcp_find_turns(&caller, query),
            Operation::Tracking(operation) => self.mcp_tracking(&caller, operation),
            Operation::Track(turns) => self.mcp_track(&caller, &turns),
        };
        let _ = reply.send(result);
        None
    }
}
