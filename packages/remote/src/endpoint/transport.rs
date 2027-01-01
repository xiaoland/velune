use crate::{DiscoveryConfig, EndpointConfig, PathPolicy, RemoteError, Result, protocol::ALPN};
use iroh::{
    Endpoint, RelayMode,
    endpoint::{QuicTransportConfig, presets},
};
use std::time::Duration;

pub(crate) fn validate_config(config: &EndpointConfig) -> Result<()> {
    if config.request_timeout.is_zero()
        || config.request_timeout > Duration::from_secs(300)
        || config.bind_addresses.len() > 16
    {
        return Err(RemoteError::Configuration);
    }
    if config.relay_credentials.len() > 64 {
        return Err(RemoteError::Configuration);
    }
    let mut credential_urls = std::collections::BTreeSet::new();
    for credential in &config.relay_credentials {
        let url = crate::settings::canonical_relay_url(&credential.url)?;
        let loopback = url
            .host_str()
            .and_then(|host| {
                host.trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .ok()
            })
            .is_some_and(|ip| ip.is_loopback());
        if url.scheme() != "https" && !loopback {
            return Err(RemoteError::Configuration);
        }
        if !credential_urls.insert(url)
            || credential.bearer_token.is_empty()
            || credential.bearer_token.len() > 8192
            || !credential
                .bearer_token
                .bytes()
                .all(|byte| byte.is_ascii_graphic())
        {
            return Err(RemoteError::Configuration);
        }
    }
    if config.relay.urls.len() > 16 {
        return Err(RemoteError::Configuration);
    }
    let mut relay_urls = std::collections::BTreeSet::new();
    if config.relay.built_in {
        relay_urls.extend(built_in_relay_urls());
    }
    for url in &config.relay.urls {
        let url = crate::settings::canonical_relay_url(url)?.to_string();
        if !relay_urls.insert(url) {
            return Err(RemoteError::Configuration);
        }
    }
    if let DiscoveryConfig::CustomPkarr { urls } = &config.discovery {
        if urls.is_empty() || urls.len() > 4 {
            return Err(RemoteError::Configuration);
        }
        for url in urls {
            validate_relay_url(url)?;
        }
    }
    if matches!(config.path_policy, PathPolicy::RelayOnly)
        && ((!config.relay.built_in && config.relay.urls.is_empty())
            || !config.bind_addresses.is_empty())
    {
        return Err(RemoteError::Configuration);
    }
    Ok(())
}
pub(crate) async fn bind_transport(
    key: iroh::SecretKey,
    config: EndpointConfig,
    alpn: &[u8],
) -> Result<Endpoint> {
    Ok(bind_transport_observed(
        key,
        config,
        alpn,
        crate::lookup::LookupObservations::default(),
        true,
    )
    .await?
    .endpoint)
}
pub(super) struct BoundTransport {
    pub(super) endpoint: Endpoint,
    pub(super) lookup_urls: Vec<String>,
}
pub(super) async fn bind_transport_observed(
    key: iroh::SecretKey,
    config: EndpointConfig,
    alpn: &[u8],
    observations: crate::lookup::LookupObservations,
    relay_address_discovery: bool,
) -> Result<BoundTransport> {
    validate_config(&config)?;
    let mut relay_urls = if config.relay.built_in {
        built_in_relay_urls()
    } else {
        Vec::new()
    };
    relay_urls.extend(config.relay.urls);
    let relay = if relay_urls.is_empty() {
        RelayMode::Disabled
    } else {
        let relays = relay_urls
            .into_iter()
            .map(|url| validate_relay_url(&url))
            .collect::<Result<Vec<_>>>()?;
        RelayMode::Custom(
            relays
                .into_iter()
                .map(|url| {
                    let mut relay = iroh::RelayConfig::from(url);
                    if !relay_address_discovery {
                        relay.quic = None;
                    }
                    relay
                })
                .collect(),
        )
    };
    let relay_enabled = !matches!(relay, RelayMode::Disabled);
    if matches!(config.path_policy, PathPolicy::RelayOnly)
        && (!relay_enabled || !config.bind_addresses.is_empty())
    {
        return Err(RemoteError::Configuration);
    }
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .transport_config(
            QuicTransportConfig::builder()
                .keep_alive_interval(Duration::from_secs(15))
                .build(),
        )
        .alpns(if alpn == ALPN {
            vec![
                crate::protocol::RETAINED_ALPN.to_vec(),
                crate::protocol::DEFLATE_ALPN.to_vec(),
                alpn.to_vec(),
                crate::mesh::ALPN.to_vec(),
                crate::mcp::ALPN.to_vec(),
                crate::session_share::ALPN.to_vec(),
                crate::port_forward::ALPN.to_vec(),
            ]
        } else {
            vec![alpn.to_vec()]
        })
        .relay_mode(relay)
        .relay_auth_tokens(
            config
                .relay_credentials
                .into_iter()
                .map(|credential| {
                    Ok((
                        crate::settings::canonical_relay_url(&credential.url)?,
                        credential.bearer_token,
                    ))
                })
                .collect::<Result<Vec<_>>>()?,
        );
    let mut lookup_urls = Vec::new();
    match config.discovery {
        DiscoveryConfig::None => {}
        DiscoveryConfig::DevelopmentPublic => {
            use iroh::address_lookup::{DnsAddressLookup, PkarrPublisher};
            let url = if iroh::endpoint::force_staging_infra() {
                iroh::address_lookup::pkarr::N0_DNS_PKARR_RELAY_STAGING
            } else {
                iroh::address_lookup::pkarr::N0_DNS_PKARR_RELAY_PROD
            };
            lookup_urls.push(url.into());
            builder = builder
                .address_lookup(PkarrPublisher::builder(
                    url.parse().expect("static lookup URL"),
                ))
                .address_lookup(crate::lookup::ObservedResolverBuilder {
                    url: url.into(),
                    observations: observations.clone(),
                })
                .address_lookup(DnsAddressLookup::n0_dns());
        }
        DiscoveryConfig::CustomPkarr { urls } => {
            use iroh::address_lookup::PkarrPublisher;
            for url in urls {
                let url = validate_relay_url(&url)?;
                lookup_urls.push(url.to_string());
                builder = builder
                    .address_lookup(PkarrPublisher::builder(url.clone().into()))
                    .address_lookup(crate::lookup::ObservedResolverBuilder {
                        url: url.to_string(),
                        observations: observations.clone(),
                    });
            }
        }
    }
    if matches!(config.path_policy, PathPolicy::RelayOnly) {
        builder = builder.clear_ip_transports();
    }
    if !config.bind_addresses.is_empty() {
        builder = builder.clear_ip_transports();
        for address in config.bind_addresses {
            builder = builder
                .bind_addr(address)
                .map_err(|_| RemoteError::Configuration)?;
        }
    }
    Ok(BoundTransport {
        endpoint: builder.bind().await.map_err(|_| RemoteError::Unavailable)?,
        lookup_urls,
    })
}

pub(crate) fn built_in_relay_urls() -> Vec<String> {
    iroh::endpoint::default_relay_mode()
        .relay_map()
        .relays::<Vec<_>>()
        .into_iter()
        .map(|relay| relay.url.to_string())
        .collect()
}

pub(crate) fn validate_relay_url(value: &str) -> Result<iroh::RelayUrl> {
    let url: iroh::RelayUrl = value.parse().map_err(|_| RemoteError::Configuration)?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(RemoteError::Configuration);
    }
    Ok(url)
}

pub(crate) fn classify_connect_error(error: iroh::endpoint::ConnectError) -> RemoteError {
    use iroh::endpoint::{ConnectError, ConnectingError, ConnectionError};
    fn connection(error: &ConnectionError) -> RemoteError {
        let code = match error {
            ConnectionError::VersionMismatch => return RemoteError::IncompatibleVersion,
            ConnectionError::TransportError(error) => Some(u64::from(error.code)),
            ConnectionError::ConnectionClosed(error) => Some(u64::from(error.error_code)),
            _ => None,
        };
        match code {
            Some(0x178) => RemoteError::IncompatibleVersion,
            Some(0x100..=0x1ff) => RemoteError::PeerMismatch,
            _ => RemoteError::Unavailable,
        }
    }
    match error {
        ConnectError::Connection { source, .. } => connection(&source),
        ConnectError::Connecting { source, .. } => match source {
            ConnectingError::ConnectionError { source, .. } => connection(&source),
            ConnectingError::HandshakeFailure { .. } => RemoteError::PeerMismatch,
            _ => RemoteError::Unavailable,
        },
        _ => RemoteError::Unavailable,
    }
}
