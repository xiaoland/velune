use super::*;

pub struct SessionShareClient {
    endpoint: iroh::Endpoint,
    timeout: Duration,
}

fn mcp_address(peer: &str, relay_url: &str) -> velune_mcp::Result<iroh::EndpointAddr> {
    Ok(
        iroh::EndpointAddr::new(parse_peer(peer).map_err(|_| crate::mcp::unavailable())?)
            .with_relay_url(
                crate::endpoint::validate_relay_url(relay_url)
                    .map_err(|_| crate::mcp::unavailable())?,
            ),
    )
}

impl SessionShareClient {
    pub fn load_identity(identity_path: &Path) -> Result<DeviceIdentity> {
        DeviceIdentity::load_or_create(identity_path, "Session share gateway".into())
    }

    pub async fn open(identity_path: &Path, config: EndpointConfig) -> Result<Self> {
        let identity = Self::load_identity(identity_path)?;
        let timeout = config.request_timeout;
        let endpoint = bind_transport(identity.key, config, ALPN).await?;
        Ok(Self { endpoint, timeout })
    }

    /// Close the gateway transport after its listener has drained.
    pub async fn close(&self) {
        self.endpoint.close().await;
    }

    pub fn gateway_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    pub async fn call_mcp(
        &self,
        peer: &str,
        relay_url: &str,
        request: velune_mcp::Request,
    ) -> velune_mcp::Result {
        self.call_mcp_as(peer, relay_url, None, request).await
    }

    pub async fn call_mcp_as(
        &self,
        peer: &str,
        relay_url: &str,
        delegation: Option<&str>,
        request: velune_mcp::Request,
    ) -> velune_mcp::Result {
        let address = mcp_address(peer, relay_url)?;
        crate::mcp::call_as(&self.endpoint, address, self.timeout, delegation, request).await
    }

    pub async fn subscribe_mcp(
        &self,
        peer: &str,
        relay_url: &str,
        delegation: Option<&str>,
        after_sequence: u64,
    ) -> velune_mcp::Result<crate::McpEventStream> {
        crate::mcp::subscribe(
            &self.endpoint,
            mcp_address(peer, relay_url)?,
            self.timeout,
            delegation,
            after_sequence,
        )
        .await
    }

    pub async fn call(&self, peer: &str, relay_url: &str, request: SharedRequest) -> Result<Reply> {
        let response_limit = if matches!(
            request,
            SharedRequest::Control { .. } | SharedRequest::ControlReceipt { .. }
        ) {
            MAX_FRAME_BYTES
        } else {
            RESPONSE_LIMIT
        };
        let address = iroh::EndpointAddr::new(parse_peer(peer)?)
            .with_relay_url(crate::endpoint::validate_relay_url(relay_url)?);
        tokio::time::timeout(self.timeout, async {
            let connection = self
                .endpoint
                .connect(address, ALPN)
                .await
                .map_err(|_| RemoteError::Unavailable)?;
            let (mut send, mut receive) = connection
                .open_bi()
                .await
                .map_err(|_| RemoteError::Unavailable)?;
            write_frame(&mut send, request).await?;
            read_frame(&mut receive, response_limit).await
        })
        .await
        .map_err(|_| RemoteError::Timeout)?
    }
}
