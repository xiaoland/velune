use super::*;
use velune_mcp::{Code, Envelope, Error};

fn rejection(error: RemoteError, sent: bool) -> Error {
    let code = match error {
        RemoteError::Unauthorized | RemoteError::IngressDisabled => Code::Unauthorized,
        RemoteError::NoHandler
        | RemoteError::IncompatibleVersion
        | RemoteError::ApplicationWireMismatch { .. } => Code::Unsupported,
        _ if sent => Code::OutcomeUnknown,
        _ => Code::Unavailable,
    };
    Error::new(code, error.to_string())
}

impl RemoteAccessService {
    /// Use the existing paired device path, including mesh routing, without
    /// selecting the device in the UI or creating a second gateway grant.
    pub async fn call_agent_mcp(
        &self,
        peer: &str,
        caller: String,
        operation: serde_json::Value,
    ) -> velune_mcp::Result {
        let client = self
            .agent_mcp_client(peer)
            .await
            .map_err(|e| rejection(e, false))?;
        let response = client
            .rpc(Request::AgentMcp { caller, operation })
            .await
            .map_err(|e| rejection(e, true))?;
        match response {
            Reply::AgentMcp(Envelope::Success { result }) => Ok(result),
            Reply::AgentMcp(Envelope::Failure { error }) => Err(error),
            _ => Err(rejection(RemoteError::Protocol, true)),
        }
    }

    async fn agent_mcp_client(&self, peer: &str) -> Result<Arc<RemoteClient>> {
        let contact = self.state.store.contact(peer)?;
        if contact.paused
            || !contact.hosts_sessions
            || !matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
        {
            return Err(RemoteError::Unauthorized);
        }
        let active = self
            .controllers
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .get(peer)
            .and_then(|c| c.client().ok());
        match active {
            Some(client) => Ok(client),
            None => self
                .connect_client(peer, ClientSession::new()?)
                .await
                .map(Arc::new),
        }
    }
}
