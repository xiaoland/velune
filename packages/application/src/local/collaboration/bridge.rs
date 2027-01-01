use super::*;
use velune_agent_runtime::{
    execution::LoopbackTunnel,
    management::{Canonical, Config, McpTransport},
};
use velune_application_api::VELUNE_MCP_RESOURCE_ID;

/// One resource binding owns the guest listener and its revocable credential.
/// Neither the address nor the credential belongs to the shared template.
pub(in crate::local) struct McpBridge {
    ticket: Ticket,
    tunnel: LoopbackTunnel,
    config: Config,
}

impl McpBridge {
    fn serves(&self, config: &Config) -> bool {
        self.config.execution == config.execution
            && self.config.runtime == config.runtime
            && self.config.agent_dir == config.agent_dir
            && !self.tunnel.is_closed()
    }

    pub(in crate::local) fn definition(&self) -> Canonical {
        Canonical::Mcp {
            transport: McpTransport::Http {
                url: self.tunnel.endpoint().into(),
                headers: [(
                    "Authorization".into(),
                    format!("Bearer {}", self.ticket.token),
                )]
                .into(),
            },
            timeout_seconds: None,
        }
    }
}

impl Broker {
    pub(super) fn bridge_caller(&self, ticket: &str) -> Option<McpCaller> {
        self.mcp_bridges.iter().find_map(|(id, bridge)| {
            (bridge.ticket.token == ticket && !bridge.tunnel.is_closed())
                .then(|| McpCaller::agent(id, bridge.config.execution.target_identity_key()))
        })
    }

    pub(in crate::local) fn mcp_bridge(&self, id: &str, config: &Config) -> Option<&McpBridge> {
        self.mcp_bridges.get(id).filter(|b| b.serves(config))
    }

    pub(in crate::local) fn publish_mcp_bridge(&mut self, id: &str, bridge: McpBridge) {
        self.mcp_bridges.insert(id.into(), bridge);
    }
}

impl CoreRuntime {
    /// Called only during an actual write. A failed plan or binding commit drops the
    /// candidate without ever granting a caller identity to its ticket.
    pub(in crate::local) fn prepare_mcp_bridge(
        &mut self,
        id: &str,
        config: &Config,
    ) -> Result<Option<McpBridge>, RuntimeError> {
        if config.execution.is_local()
            || !runtime_execution::allows_host_loopback(&config.execution)
            || self.collaboration.mcp_bridge(id, config).is_some()
        {
            return Ok(None);
        }
        self.resolve_runtime_address(id).require_available()?;
        let tunnel = LoopbackTunnel::open(&config.execution, self.collaboration_endpoint()?)
            .map_err(|e| RuntimeError::context("Velune MCP", e))?;
        Ok(Some(McpBridge {
            ticket: Ticket::issue(&self.collaboration.inbox)?,
            tunnel,
            config: config.clone(),
        }))
    }

    pub(in crate::local) fn reconcile_mcp_bridges(&mut self) {
        let mut bridges = std::mem::take(&mut self.collaboration.mcp_bridges);
        bridges.retain(|id, bridge| {
            self.resource_bindings.iter().any(|binding| {
                binding.runtime_id == *id && binding.template_id == VELUNE_MCP_RESOURCE_ID
            }) && self.resolve_runtime_address(id).require_available().is_ok()
                && self
                    .management_config(id)
                    .is_ok_and(|config| bridge.serves(&config))
        });
        self.collaboration.mcp_bridges = bridges;
    }
}
