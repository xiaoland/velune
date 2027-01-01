use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceGrant {
    DeviceConfiguration,
    SessionControl,
}

impl RemoteAccessService {
    pub fn grant_sessions(
        &self,
        gateway_id: &str,
        sessions: Vec<(SharedSession, SharedActions)>,
        handler: Arc<dyn SharedSessionHandler>,
    ) -> Result<String> {
        self.grant_sessions_expected(gateway_id, sessions, handler, None)
    }

    pub fn grant_sessions_expected(
        &self,
        gateway_id: &str,
        sessions: Vec<(SharedSession, SharedActions)>,
        handler: Arc<dyn SharedSessionHandler>,
        expected_gateway_revision: Option<u64>,
    ) -> Result<String> {
        let gateway_id = parse_peer(gateway_id)?.to_string();
        if gateway_id == self.state.identity.id() || !(1..=16).contains(&sessions.len()) {
            return Err(RemoteError::Configuration);
        }
        let mut selected = BTreeMap::new();
        for (session, actions) in sessions {
            if !identifier(&session.conversation_id, 512)
                || !identifier(&session.runtime_id, 512)
                || !(actions.read || actions.send || actions.stop)
                || selected
                    .insert(session.conversation_id.clone(), (session, actions))
                    .is_some()
            {
                return Err(RemoteError::Configuration);
            }
        }
        let access = self.state.access()?;
        if access.closed {
            return Err(RemoteError::Closed);
        }
        self.require_gateway_revision(&gateway_id, expected_gateway_revision)?;
        let grant = Arc::new(Grant {
            id: random_id()?,
            mode: GrantMode::Sessions {
                sessions: selected,
                handler,
            },
            receipts: Mutex::new(BTreeMap::new()),
            revoked: tokio::sync::watch::channel(false).0,
        });
        let id = grant.id.clone();
        if let Some(old) = self
            .state
            .session_shares
            .0
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .sessions
            .insert(gateway_id, grant)
        {
            old.revoke();
        }
        self.state.store.touch();
        Ok(id)
    }

    pub fn revoke_session_grant(&self, gateway_id: &str) -> Result<()> {
        self.revoke_grant(gateway_id, |grants| &mut grants.sessions)
    }

    pub fn grant_session_control(
        &self,
        gateway_id: &str,
        handler: Arc<dyn SharedControlHandler>,
    ) -> Result<String> {
        self.grant_device_expected(gateway_id, handler, DeviceGrant::SessionControl, None)
    }

    pub fn grant_device_configuration(
        &self,
        gateway_id: &str,
        handler: Arc<dyn SharedControlHandler>,
    ) -> Result<String> {
        self.grant_device_expected(gateway_id, handler, DeviceGrant::DeviceConfiguration, None)
    }

    pub fn grant_device_expected(
        &self,
        gateway_id: &str,
        handler: Arc<dyn SharedControlHandler>,
        permission: DeviceGrant,
        expected_gateway_revision: Option<u64>,
    ) -> Result<String> {
        let gateway_id = parse_peer(gateway_id)?.to_string();
        if gateway_id == self.state.identity.id() {
            return Err(RemoteError::Configuration);
        }
        let access = self.state.access()?;
        if access.closed {
            return Err(RemoteError::Closed);
        }
        self.require_gateway_revision(&gateway_id, expected_gateway_revision)?;
        let id = random_id()?;
        let mut grants = self
            .state
            .session_shares
            .0
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        let entries = match permission {
            DeviceGrant::DeviceConfiguration => &mut grants.configurations,
            DeviceGrant::SessionControl => &mut grants.controls,
        };
        if let Some(old) = entries.insert(
            gateway_id,
            Arc::new(Grant {
                id: id.clone(),
                mode: GrantMode::Control(handler),
                receipts: Mutex::default(),
                revoked: tokio::sync::watch::channel(false).0,
            }),
        ) {
            old.revoke();
        }
        self.state.store.touch();
        Ok(id)
    }

    pub fn revoke_gateway_access(&self, gateway_id: &str) -> Result<()> {
        let gateway_id = parse_peer(gateway_id)?.to_string();
        let mut grants = self
            .state
            .session_shares
            .0
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        grants.revoke_gateway(&gateway_id);
        self.state.store.touch();
        Ok(())
    }

    pub fn mcp_gateway_authorization(&self, gateway_id: &str) -> Result<McpGatewayAuthorization> {
        let gateway_id = parse_peer(gateway_id)?.to_string();
        let grants = self
            .state
            .session_shares
            .0
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        Ok(grants.authorization(&gateway_id))
    }

    pub fn revoke_device_configuration(&self, gateway_id: &str) -> Result<()> {
        self.revoke_grant(gateway_id, |grants| &mut grants.configurations)
    }

    pub fn revoke_session_control(&self, gateway_id: &str) -> Result<()> {
        self.revoke_grant(gateway_id, |grants| &mut grants.controls)
    }

    fn revoke_grant(
        &self,
        gateway_id: &str,
        entries: impl FnOnce(&mut GatewayGrants) -> &mut BTreeMap<String, Arc<Grant>>,
    ) -> Result<()> {
        let gateway_id = parse_peer(gateway_id)?.to_string();
        let mut grants = self
            .state
            .session_shares
            .0
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        if let Some(old) = entries(&mut grants).remove(&gateway_id) {
            old.revoke();
            self.state.store.touch();
        }
        Ok(())
    }
}
