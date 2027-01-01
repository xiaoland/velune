use crate::{McpGatewayAuthorization, RemoteAccessService, RemoteError, Result};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct McpGatewayConfig {
    pub mcp_url: String,
    pub gateway_id: String,
}

#[derive(Debug, Clone, Serialize, uniffi::Record)]
pub struct McpGatewayState {
    pub config: Option<McpGatewayConfig>,
    pub revision: u64,
    pub identity_revision: u64,
    pub authorization: McpGatewayAuthorization,
}

pub fn validate_mcp_gateway_url(value: &str) -> Result<Url> {
    let value = value.trim();
    let (scheme, rest) = value.split_once("://").ok_or(RemoteError::Configuration)?;
    let (authority, _) = rest.split_once('/').ok_or(RemoteError::Configuration)?;
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
        || value.contains('\\')
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(RemoteError::Configuration);
    }
    let url = Url::parse(value).map_err(|_| RemoteError::Configuration)?;
    if url.host().is_none()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || url.path() == "/"
    {
        return Err(RemoteError::Configuration);
    }
    Ok(url)
}

impl McpGatewayConfig {
    pub fn validated(mut self, device_id: Option<&str>) -> Result<Self> {
        self.gateway_id = self.gateway_id.trim().to_ascii_lowercase();
        if self.gateway_id.len() != 64
            || !self.gateway_id.bytes().all(|byte| byte.is_ascii_hexdigit())
            || device_id == Some(self.gateway_id.as_str())
        {
            return Err(RemoteError::Configuration);
        }
        self.mcp_url = validate_mcp_gateway_url(&self.mcp_url)?.into();
        Ok(self)
    }
}

impl RemoteAccessService {
    pub fn mcp_gateway_state(&self) -> Result<McpGatewayState> {
        let _access = self.state.access()?;
        self.read_mcp_gateway_state()
    }

    pub(crate) fn read_mcp_gateway_state(&self) -> Result<McpGatewayState> {
        let (config, revision, identity_revision) = self.state.store.mcp_gateway()?;
        let grants = self
            .state
            .session_shares
            .0
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        let authorization = config
            .as_ref()
            .map_or_else(McpGatewayAuthorization::default, |config| {
                grants.authorization(&config.gateway_id)
            });
        Ok(McpGatewayState {
            config,
            revision,
            identity_revision,
            authorization,
        })
    }

    pub(crate) fn require_gateway_revision(
        &self,
        gateway_id: &str,
        expected: Option<u64>,
    ) -> Result<()> {
        if let Some(expected) = expected {
            let (config, current_revision, _) = self.state.store.mcp_gateway()?;
            if expected != current_revision
                || !config.is_some_and(|config| config.gateway_id == gateway_id)
            {
                return Err(RemoteError::McpGatewayConflict { current_revision });
            }
        }
        Ok(())
    }

    pub fn update_mcp_gateway(
        &self,
        config: Option<McpGatewayConfig>,
        expected_revision: Option<u64>,
    ) -> Result<McpGatewayState> {
        let access = self.state.access()?;
        if access.closed {
            return Err(RemoteError::Closed);
        }
        let (previous, current_revision, _) = self.state.store.mcp_gateway()?;
        if expected_revision.is_some_and(|expected| expected != current_revision) {
            return Err(RemoteError::McpGatewayConflict { current_revision });
        }
        let config = config
            .map(|config| config.validated(Some(&self.state.identity.id())))
            .transpose()?;
        let mut grants = self
            .state
            .session_shares
            .0
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        let saved = self
            .state
            .store
            .save_mcp_gateway(config.clone(), expected_revision);
        if let Some(previous) = previous
            && config
                .as_ref()
                .is_none_or(|config| previous.gateway_id != config.gateway_id)
            && (saved.is_ok() || saved == Err(RemoteError::StateStorage))
        {
            grants.revoke_gateway(&previous.gateway_id);
        }
        let authorization = config
            .as_ref()
            .map_or_else(McpGatewayAuthorization::default, |config| {
                grants.authorization(&config.gateway_id)
            });
        let (revision, identity_revision) = saved?;
        Ok(McpGatewayState {
            config,
            revision,
            identity_revision,
            authorization,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        DeviceIdentity, DeviceStore, SharedActions, SharedControlHandler, SharedFuture,
        SharedSession, SharedSessionHandler,
    };
    use std::{sync::Arc, time::Duration};

    struct Handler;
    impl SharedSessionHandler for Handler {
        fn read(&self, _: SharedSession) -> SharedFuture<'_> {
            unreachable!()
        }
        fn send(&self, _: SharedSession, _: String) -> SharedFuture<'_> {
            unreachable!()
        }
        fn stop(&self, _: SharedSession, _: String) -> SharedFuture<'_> {
            unreachable!()
        }
    }
    impl SharedControlHandler for Handler {
        fn execute(
            &self,
            _: velune_application_api::Command,
            _: crate::SendTarget,
        ) -> SharedFuture<'_> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn legacy_state_cas_observation_and_old_gateway_revocation() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("remote-state.json");
        let identity_path = root.path().join("identity");
        let identity =
            || DeviceIdentity::load_or_create(&identity_path, "Fixture Mac".into()).unwrap();
        drop(DeviceStore::open(&path).unwrap());
        let legacy = std::fs::read_to_string(&path).unwrap();
        assert!(!legacy.contains("mcp_gateway"));

        let service = Arc::new(
            RemoteAccessService::new(
                identity(),
                Arc::new(DeviceStore::open(&path).unwrap()),
                None,
            )
            .unwrap(),
        );
        let mut observer = service.observe_state();
        let initial = observer
            .next(Duration::from_secs(1))
            .await
            .unwrap()
            .unwrap()
            .mcp_gateway;
        assert!(initial.config.is_none());
        assert_eq!(initial.revision, 0);

        let gateway = |key: String, path: &str| McpGatewayConfig {
            mcp_url: format!("https://relay.example{path}"),
            gateway_id: key,
        };
        let old_id = iroh::SecretKey::generate().public().to_string();
        let new_id = iroh::SecretKey::generate().public().to_string();
        assert!(matches!(
            service.update_mcp_gateway(Some(gateway(identity().id(), "/mcp")), Some(0)),
            Err(RemoteError::Configuration)
        ));
        let saved = service
            .update_mcp_gateway(Some(gateway(old_id.to_uppercase(), "/mcp")), Some(0))
            .unwrap();
        assert_eq!(saved.config.unwrap().gateway_id, old_id);
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.authorization, McpGatewayAuthorization::default());
        assert_eq!(
            observer
                .next(Duration::from_secs(1))
                .await
                .unwrap()
                .unwrap()
                .mcp_gateway
                .revision,
            1
        );
        assert!(matches!(
            service.update_mcp_gateway(None, Some(0)),
            Err(RemoteError::McpGatewayConflict {
                current_revision: 1
            })
        ));

        service
            .grant_sessions(
                &old_id,
                vec![(
                    SharedSession {
                        conversation_id: "c".into(),
                        runtime_id: "r".into(),
                    },
                    SharedActions {
                        read: true,
                        send: false,
                        stop: false,
                    },
                )],
                Arc::new(Handler),
            )
            .unwrap();
        service
            .grant_session_control(&old_id, Arc::new(Handler))
            .unwrap();
        service
            .grant_device_configuration(&old_id, Arc::new(Handler))
            .unwrap();
        for section in ["remote_relay", "mcp_gateway"] {
            let request = velune_mcp::Request::Configure(velune_mcp::Configure::Validate {
                reference: format!("velune://devices/{}/settings/{section}", identity().id()),
            });
            assert!(matches!(
                service.state.session_shares.prepare_mcp(&old_id, &request, None),
                Err(error) if error.code == velune_mcp::Code::Forbidden
            ));
        }
        let expected = McpGatewayAuthorization {
            session_share: true,
            session_control: true,
            device_configuration: true,
        };
        assert_eq!(service.mcp_gateway_state().unwrap().authorization, expected);
        let same_key = service
            .update_mcp_gateway(Some(gateway(old_id.clone(), "/other")), Some(1))
            .unwrap();
        assert_eq!(same_key.authorization, expected);
        assert_eq!(same_key.identity_revision, 1);
        let changed = service
            .update_mcp_gateway(Some(gateway(new_id.clone(), "/mcp")), Some(2))
            .unwrap();
        assert_eq!(changed.revision, 3);
        assert_eq!(changed.identity_revision, 3);
        assert_eq!(changed.authorization, McpGatewayAuthorization::default());
        assert_eq!(
            service.mcp_gateway_authorization(&old_id).unwrap(),
            McpGatewayAuthorization::default()
        );
        assert!(matches!(
            service.grant_device_expected(
                &old_id,
                Arc::new(Handler),
                crate::DeviceGrant::DeviceConfiguration,
                Some(2)
            ),
            Err(RemoteError::McpGatewayConflict {
                current_revision: 3
            })
        ));
        drop(service);

        let reopen = RemoteAccessService::new(
            identity(),
            Arc::new(DeviceStore::open(&path).unwrap()),
            None,
        )
        .unwrap();
        assert_eq!(
            reopen.mcp_gateway_state().unwrap().config,
            Some(gateway(new_id.clone(), "/mcp"))
        );
        reopen
            .grant_device_configuration(&new_id, Arc::new(Handler))
            .unwrap();
        assert_eq!(
            reopen.update_mcp_gateway(None, Some(3)).unwrap().revision,
            4
        );
        assert_eq!(
            reopen.mcp_gateway_authorization(&new_id).unwrap(),
            McpGatewayAuthorization::default()
        );
        drop(reopen);
        assert_eq!(
            DeviceStore::open(&path).unwrap().mcp_gateway().unwrap(),
            (None, 4, 4)
        );

        let mut corrupt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        corrupt["mcp_gateway"] =
            serde_json::json!({"mcp_url":"http://relay.example/mcp","gateway_id":new_id});
        let bytes = serde_json::to_vec(&corrupt).unwrap();
        crate::identity::atomic_write(&path, &bytes).unwrap();
        assert!(matches!(
            DeviceStore::open(&path),
            Err(RemoteError::StateStorage)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn gateway_resource_requires_a_strict_https_url() {
        for invalid in [
            "https://relay.example",
            "https://relay.example/",
            "https://relay.example/a/..",
            "https:///mcp",
            "https://@relay.example/mcp",
            "https://user:pw@relay.example/mcp",
            "https://relay.example:0/mcp",
            "https://relay.example:65536/mcp",
            "https://relay.example:/mcp",
            "https://relay.example/mcp?",
            "https://relay.example/mcp#",
            "https://relay.example/a b",
            "https://relay.example/a\\b",
            "http://relay.example/mcp",
        ] {
            assert!(validate_mcp_gateway_url(invalid).is_err(), "{invalid}");
        }
        assert_eq!(
            validate_mcp_gateway_url(" HTTPS://Relay.EXAMPLE:443/mcp ")
                .unwrap()
                .as_str(),
            "https://relay.example/mcp"
        );
        assert!(validate_mcp_gateway_url("https://[::1]:8443/custom/mcp").is_ok());
    }
}
