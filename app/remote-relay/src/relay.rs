use std::{
    fmt,
    net::SocketAddr,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use iroh_relay::server::{
    Access, AccessControl, ClientRateLimit, ClientRequest, QuicConfig, RelayConfig, ServerConfig,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use subtle::{Choice, ConstantTimeEq};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    http_bind_addr: SocketAddr,
    access: AccessSettings,
    #[serde(default)]
    enable_quic_addr_discovery: bool,
    tls: Option<TlsSettings>,
    #[serde(default = "default_true")]
    enable_metrics: bool,
    metrics_bind_addr: Option<SocketAddr>,
    #[serde(default)]
    limits: Limits,
    key_cache_capacity: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccessSettings {
    shared_token: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TlsSettings {
    cert_mode: CertificateMode,
    manual_cert_path: PathBuf,
    manual_key_path: PathBuf,
    quic_bind_addr: SocketAddr,
}

#[derive(Deserialize)]
enum CertificateMode {
    Manual,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    accept_conn_limit: Option<f64>,
    accept_conn_burst: Option<usize>,
    client: Option<ClientLimits>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientLimits {
    rx: Option<ReceiveLimit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiveLimit {
    bytes_per_second: NonZeroU32,
    max_burst_bytes: Option<NonZeroU32>,
}

fn default_true() -> bool {
    true
}

struct SharedTokens(Vec<[u8; 32]>);

impl fmt::Debug for SharedTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedTokens").finish_non_exhaustive()
    }
}

impl SharedTokens {
    fn new(tokens: Vec<String>) -> Result<Self> {
        ensure!(
            !tokens.is_empty() && tokens.iter().all(|token| !token.is_empty()),
            "relay requires at least one nonempty access token"
        );
        Ok(Self(
            tokens
                .iter()
                .map(|token| Sha256::digest(token).into())
                .collect(),
        ))
    }

    fn accepts(&self, token: &str) -> bool {
        let candidate: [u8; 32] = Sha256::digest(token).into();
        let matched = self.0.iter().fold(Choice::from(0), |matched, expected| {
            matched | expected.ct_eq(&candidate)
        });
        bool::from(matched)
    }
}

impl AccessControl for SharedTokens {
    async fn on_connect(&self, request: &ClientRequest) -> Access {
        if request
            .auth_token()
            .is_some_and(|token| self.accepts(&token))
        {
            Access::Allow
        } else {
            Access::Deny { reason: None }
        }
    }
}

pub(crate) async fn load(path: &Path) -> Result<ServerConfig> {
    let config = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("reading relay configuration {}", path.display()))?;
    let config: Settings = toml::from_str(&config).map_err(|error| {
        anyhow::anyhow!(
            "invalid relay TOML at byte {:?}",
            error.span().map(|s| s.start)
        )
    })?;
    assemble(config)
}

fn assemble(config: Settings) -> Result<ServerConfig> {
    ensure!(
        config.http_bind_addr.ip().is_loopback(),
        "relay HTTP must listen on loopback"
    );
    let metrics_addr = if config.enable_metrics {
        let address = config
            .metrics_bind_addr
            .unwrap_or_else(|| SocketAddr::new(config.http_bind_addr.ip(), 9090));
        ensure!(
            address.ip().is_loopback(),
            "relay metrics must listen on loopback"
        );
        Some(address)
    } else {
        None
    };
    let mut relay = RelayConfig::new(config.http_bind_addr);
    relay.access = Arc::new(SharedTokens::new(config.access.shared_token)?);
    relay.key_cache_capacity = config.key_cache_capacity;
    relay.limits.accept_conn_limit = config.limits.accept_conn_limit;
    relay.limits.accept_conn_burst = config.limits.accept_conn_burst;
    relay.limits.client_rx = config.limits.client.and_then(|client| client.rx).map(|rx| {
        let mut limit = ClientRateLimit::new(rx.bytes_per_second);
        limit.max_burst_bytes = rx.max_burst_bytes;
        limit
    });

    let mut server = ServerConfig::default();
    server.relay = Some(relay);
    server.metrics_addr = metrics_addr;
    if config.enable_quic_addr_discovery {
        let tls = config
            .tls
            .context("QAD requires its manual TLS configuration")?;
        let CertificateMode::Manual = tls.cert_mode;
        let certificates = CertificateDer::pem_file_iter(&tls.manual_cert_path)
            .context("opening QAD certificate chain")?
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("reading QAD certificate chain")?;
        let private_key = PrivateKeyDer::from_pem_file(&tls.manual_key_path)
            .context("reading QAD private key")?;
        let mut quic = QuicConfig::new(tls.quic_bind_addr);
        quic.server_config = Some(
            rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(certificates, private_key)
                .context("assembling QAD TLS")?,
        );
        server.quic = Some(quic);
    }
    Ok(server)
}
