use crate::{RemoteError, Result, identity::random_id};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, time::Duration};
pub use velune_application_api::RequestId;
use velune_application_api::{ApplicationReply, ClientViewId, Command, ExecutionContext, Failure};

pub const PROTOCOL_VERSION: u16 = 3;
pub(crate) const APPLICATION_WIRE_VERSION: u16 = 53;
pub(crate) const MAX_SUBMIT_WAIT_MS: u16 = 3_000;
pub(crate) const MAX_QUERY_WAIT_MS: u16 = 10_000;
pub const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const ALPN: &[u8] = b"velune/remote/3";
// Same requests and application version. Large replies may have a DEFLATE envelope.
pub(crate) const RETAINED_ALPN: &[u8] = b"velune/remote/3+deflate+messages";
pub(crate) const DEFLATE_ALPN: &[u8] = b"velune/remote/3+deflate";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct RelayConfig {
    pub built_in: bool,
    pub urls: Vec<String>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum DiscoveryConfig {
    #[default]
    None,
    CustomPkarr {
        urls: Vec<String>,
    },
    DevelopmentPublic,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
pub enum PathPolicy {
    #[default]
    Automatic,
    RelayOnly,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointConfig {
    pub relay: RelayConfig,
    pub relay_credentials: Vec<crate::RelayCredential>,
    pub local_discovery: bool,
    pub path_policy: PathPolicy,
    pub discovery: DiscoveryConfig,
    pub bind_addresses: Vec<SocketAddr>,
    pub request_timeout: Duration,
}
impl Default for EndpointConfig {
    fn default() -> Self {
        Self {
            relay: RelayConfig {
                built_in: true,
                urls: Vec::new(),
            },
            relay_credentials: Vec::new(),
            local_discovery: true,
            path_policy: PathPolicy::Automatic,
            discovery: DiscoveryConfig::DevelopmentPublic,
            bind_addresses: Vec::new(),
            request_timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct EndpointDescriptor {
    pub version: u16,
    pub endpoint_id: String,
    pub name: String,
    pub incarnation: String,
    pub relay_urls: Vec<String>,
    pub direct_addresses: Vec<SocketAddr>,
    pub lookup_urls: Vec<String>,
}
impl EndpointDescriptor {
    pub(crate) fn validate(&self, peer: &str) -> Result<()> {
        if self.version != PROTOCOL_VERSION {
            return Err(RemoteError::IncompatibleVersion);
        }
        if self.endpoint_id != peer {
            return Err(RemoteError::Protocol);
        }
        crate::identity::validate_name(&self.name)?;
        validate_id(&self.incarnation)?;
        crate::DeviceLocator {
            relay_urls: self.relay_urls.clone(),
            direct_addresses: self.direct_addresses.clone(),
            lookup_urls: self.lookup_urls.clone(),
        }
        .validate()
    }
}

pub(crate) fn validate_request_id(id: &RequestId, incarnation: &str) -> Result<()> {
    validate_id(&id.incarnation)?;
    validate_id(&id.client)?;
    if id.incarnation != incarnation {
        return Err(RemoteError::ServerRestarted);
    }
    if id.sequence == 0 {
        return Err(RemoteError::InvalidRequestId);
    }
    Ok(())
}
#[derive(Clone)]
pub struct ClientSession {
    pub(crate) id: String,
    pub(crate) next: std::sync::Arc<std::sync::atomic::AtomicU64>,
}
impl ClientSession {
    pub fn new() -> Result<Self> {
        Ok(Self {
            id: random_id()?,
            next: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)),
        })
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "state", content = "result", rename_all = "camelCase")]
pub enum RequestStatus {
    Running,
    Completed(std::result::Result<Box<ApplicationReply>, Failure>),
    Unknown,
    ResultExpired,
    Failed(RemoteError),
}

pub struct RequestContext {
    pub peer_id: String,
    pub view: ClientViewId,
    pub execution: ExecutionContext,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Envelope<T> {
    pub version: u16,
    pub body: T,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Request {
    Hello,
    PairBegin {
        invite_id: String,
        token: [u8; 32],
        name: String,
        permission: crate::PairingPermission,
    },
    PairReady {
        attempt_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        contact: Option<crate::TrustContact>,
    },
    PairStatus {
        attempt_id: String,
    },
    PairCancel {
        attempt_id: String,
    },
    Submit {
        id: RequestId,
        view: ClientViewId,
        execution: ExecutionContext,
        command: Box<Command>,
        trace_context: Option<velune_telemetry::TraceCarrier>,
        // The field started as an observation hint. Older hosts ignore it
        // on effects and return Running, so the original ID can be queried.
        #[serde(
            rename = "observation_wait_ms",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        completion_wait_ms: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retained: Option<crate::RetainedMessages>,
    },
    Query {
        id: RequestId,
        trace_context: Option<velune_telemetry::TraceCarrier>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wait_ms: Option<u16>,
    },
    /// Originating Velune device invokes its agent's operation on the owning device.
    AgentMcp {
        caller: String,
        #[serde(rename = "call")]
        operation: serde_json::Value,
    },
    ReadTelemetrySettings,
    UpdateTelemetrySettings {
        expected_revision: u64,
        preference: velune_telemetry::TelemetryPreference,
        profile: Option<velune_telemetry::TelemetryProfile>,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "reply", content = "value", rename_all = "camelCase")]
pub(crate) enum Reply {
    Hello(EndpointDescriptor),
    Pairing(crate::pairing::PairingWireState),
    Status(RequestStatus),
    AgentMcp(velune_mcp::Envelope),
    TelemetrySettings(velune_telemetry::TelemetrySettings),
    Error(RemoteError),
}

impl Reply {
    pub(crate) fn measured_observation(&self) -> Option<&'static str> {
        use velune_application_api::Response;
        let Self::Status(RequestStatus::Completed(Ok(result))) = self else {
            return None;
        };
        match &result.response {
            Response::ReadConversationHistoryPage(_) => Some("history_page"),
            Response::ReadConversation(_) => Some("full_history"),
            Response::ReadComposerTargetBasis(_) => Some("composer_basis"),
            Response::ResolveAgentUri(_) => Some("agent_uri"),
            _ => None,
        }
    }
}

pub(crate) fn read_application<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
    local: u16,
) -> Result<T> {
    let envelope: Envelope<&serde_json::value::RawValue> =
        serde_json::from_slice(bytes).map_err(|_| RemoteError::Protocol)?;
    if envelope.version != local {
        return Err(RemoteError::ApplicationWireMismatch {
            local,
            peer: envelope.version,
        });
    }
    serde_json::from_str(envelope.body.get()).map_err(|_| RemoteError::Protocol)
}

pub(crate) fn read_application_reply(bytes: &[u8], local: u16) -> Result<Reply> {
    match read_application(bytes, local) {
        Ok(Reply::Error(error)) => Err(error),
        // Earlier peers reported only the transport version when rejecting a request.
        Err(RemoteError::ApplicationWireMismatch {
            peer: PROTOCOL_VERSION,
            ..
        }) if matches!(
            serde_json::from_slice::<Envelope<Reply>>(bytes),
            Ok(Envelope {
                body: Reply::Error(RemoteError::IncompatibleVersion),
                ..
            })
        ) =>
        {
            Err(RemoteError::ApplicationWireUnreported { local })
        }
        result => result,
    }
}

pub(crate) fn validate_id(id: &str) -> Result<()> {
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(RemoteError::InvalidRequestId);
    }
    Ok(())
}

impl std::fmt::Debug for EndpointConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EndpointConfig")
            .field("relay", &self.relay)
            .field("discovery", &self.discovery)
            .field("local_discovery", &self.local_discovery)
            .field("credential_count", &self.relay_credentials.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_transport_only_rejection_leaves_the_peer_wire_unknown() {
        let local = APPLICATION_WIRE_VERSION;
        let peer = PROTOCOL_VERSION;
        let receive = |error| {
            let bytes = serde_json::to_vec(&Envelope {
                version: peer,
                body: Reply::Error(error),
            })
            .unwrap();
            read_application_reply(&bytes, local).err().unwrap()
        };
        assert_eq!(
            receive(RemoteError::IncompatibleVersion),
            RemoteError::ApplicationWireUnreported { local }
        );
        assert_eq!(
            receive(RemoteError::ApplicationWireMismatch {
                local: peer,
                peer: local,
            }),
            RemoteError::ApplicationWireMismatch { local, peer }
        );
    }
}
