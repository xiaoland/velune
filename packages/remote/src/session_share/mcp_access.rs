use super::*;

pub(crate) enum PreparedMcp {
    Device(crate::McpContext, Arc<dyn SharedControlHandler>),
    Sessions(crate::McpContext, Arc<dyn SharedSessionHandler>),
}

impl PreparedMcp {
    pub(crate) async fn execute(&self, request: velune_mcp::Request) -> velune_mcp::Result {
        match self {
            Self::Device(context, handler) => handler.mcp(context.clone(), request).await,
            Self::Sessions(context, handler) => handler.mcp(context.clone(), request).await,
        }
    }

    pub(crate) fn event_changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        match self {
            Self::Device(_, handler) => handler.mcp_event_changes(),
            Self::Sessions(_, handler) => handler.mcp_event_changes(),
        }
    }
}

impl SessionShares {
    pub(crate) fn prepare_mcp(
        &self,
        peer: &str,
        request: &velune_mcp::Request,
        delegation: Option<&str>,
    ) -> velune_mcp::Result<(PreparedMcp, tokio::sync::watch::Receiver<bool>)> {
        use velune_mcp::{Code, Error, RequestAccess, Scope};

        let access = request.remote_access()?;
        let denied = || Error::new(Code::Unauthorized, "设备尚未授权此会话或动作");
        let principal = |grant: &Grant| match delegation {
            Some(delegation) => format!("gateway:{peer}:{}:delegation:{delegation}", grant.id),
            None => format!("gateway:{peer}:{}", grant.id),
        };
        let grants = self.0.lock().map_err(|_| crate::mcp::unavailable())?;
        let device = |grant: &Grant, scope: Scope| {
            let GrantMode::Control(handler) = &grant.mode else {
                return Err(denied());
            };
            let caller = crate::McpContext {
                principal: principal(grant),
                scope,
            };
            Ok((
                PreparedMcp::Device(caller, handler.clone()),
                grant.revoked.subscribe(),
            ))
        };
        if access == RequestAccess::Configuration {
            let grant = grants.configurations.get(peer).ok_or_else(denied)?;
            return device(grant, Scope::DeviceConfiguration);
        }
        if let Some(grant) = grants.controls.get(peer) {
            return device(grant, Scope::SessionControl);
        }
        if let Some(grant) = grants.configurations.get(peer)
            && access == RequestAccess::Discovery
        {
            return device(grant, Scope::DeviceConfiguration);
        }
        let grant = grants.sessions.get(peer).ok_or_else(denied)?;
        let GrantMode::Sessions { sessions, handler } = &grant.mode else {
            return Err(denied());
        };
        request.check_session_share(|id| sessions.get(id).map(|(_, access)| *access))?;
        let scope = Scope::Sessions(
            sessions
                .iter()
                .map(|(id, (_, actions))| (id.clone(), *actions))
                .collect(),
        );
        Ok((
            PreparedMcp::Sessions(
                crate::McpContext {
                    principal: principal(grant),
                    scope,
                },
                handler.clone(),
            ),
            grant.revoked.subscribe(),
        ))
    }
}
