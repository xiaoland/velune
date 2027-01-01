mod client;
mod controller;
mod endpoint;
mod error;
mod hello;
mod identity;
mod ledger;
mod lookup;
mod mcp;
mod mcp_gateway;
mod mesh;
#[cfg(test)]
mod mesh_acceptance;
mod network;
mod pairing;
mod paths;
mod port_forward;
pub use port_forward::{PortForward, PortForwardDirection};
#[cfg(feature = "diagnostics")]
mod probe;
pub use mcp_gateway::*;
mod protocol;
mod service;
mod session_share;
pub use mcp::{McpContext, McpEventStream, McpFuture};
mod settings;
mod store;
mod trust;
mod tunnel_tls;
mod wire;
pub(crate) use client::RemoteClient;
pub use wire::RetainedMessages;
pub fn ensure_debug_subscriber() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "velune_remote_debug=info".into()),
            )
            .try_init();
    });
}

pub use client::{CallError, CallFailure};
pub use controller::*;
pub use error::{RemoteError, Result};
pub use identity::{DeviceIdentity, validate_device_storage_paths};
#[cfg(target_os = "android")]
pub use iroh::dns::install_android_jni_context;
pub use network::{NetworkChangeReason, PlatformNetwork, PlatformNetworkSnapshot};
pub use pairing::{PairingOffer, PairingPermission, PairingPhase, PairingStatus};
#[cfg(feature = "diagnostics")]
pub use paths::{ConnectionDiagnostics, PathDiagnostic, monotonic_microseconds};
pub use paths::{
    ConnectionPath, ConnectionStatus, PathAddressFamily, PathKind, PathObservation, PathObserver,
    PathSource,
};
#[cfg(feature = "diagnostics")]
pub use probe::*;
pub use protocol::{
    ClientSession, DiscoveryConfig, EndpointConfig, EndpointDescriptor, MAX_FRAME_BYTES,
    PROTOCOL_VERSION, PathPolicy, RelayConfig, RequestContext, RequestId, RequestStatus,
};
pub use service::{Handler, HandlerFuture, RemoteAccessService};
pub use session_share::{
    DeviceGrant, McpGatewayAuthorization, SendTarget, SessionShareClient, SharedActions,
    SharedControlHandler, SharedError, SharedFuture, SharedGrant, SharedReply, SharedRequest,
    SharedSession, SharedSessionHandler, permits_session_control,
};
pub use settings::*;
pub use store::*;
pub use trust::{MembershipProof, MembershipStatement, TrustBundle, TrustContact, TrustStatement};

uniffi::setup_scaffolding!();

pub type SocketAddr = std::net::SocketAddr;
uniffi::custom_type!(SocketAddr, String, {
    remote,
    lower: |address| address.to_string(),
    try_lift: |text| Ok(text.parse()?),
});
#[cfg(feature = "diagnostics")]
pub type Ipv4Addr = std::net::Ipv4Addr;
#[cfg(feature = "diagnostics")]
uniffi::custom_type!(Ipv4Addr, String, {
    remote,
    lower: |address| address.to_string(),
    try_lift: |text| Ok(text.parse()?),
});
