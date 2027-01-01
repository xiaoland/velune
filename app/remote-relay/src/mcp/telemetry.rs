use super::*;
use tokio::io::AsyncReadExt;
use velune_mcp::recording::{LocalJournal, McpEntrypoint, Recorder};
use velune_telemetry::{ClientTelemetry, TelemetryIdentity, TelemetryProfile};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    profile_file: PathBuf,
}

pub(super) async fn profile(config: Option<&Config>) -> Result<Option<TelemetryProfile>> {
    let Some(config) = config else {
        return Ok(None);
    };
    ensure!(
        tokio::fs::metadata(&config.profile_file).await?.is_file(),
        "expected a regular MCP telemetry profile file"
    );
    let file = tokio::fs::File::open(&config.profile_file)
        .await
        .context("cannot open MCP telemetry profile")?;
    let mut bytes = Vec::new();
    file.take(32769).read_to_end(&mut bytes).await?;
    ensure!(bytes.len() <= 32768, "MCP telemetry profile too large");
    let profile: TelemetryProfile = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("invalid MCP telemetry profile"))?;
    profile
        .validate()
        .map_err(|_| anyhow::anyhow!("invalid MCP telemetry profile"))?;
    ensure!(
        profile.is_loopback()
            || reqwest::Url::parse(&profile.endpoint).is_ok_and(|u| u.scheme() == "https"),
        "non-loopback MCP telemetry requires HTTPS"
    );
    Ok(Some(profile))
}

pub(super) struct Observations {
    pub recorder: Recorder,
    pub calls: tokio::sync::watch::Sender<Phase>,
    owner: Option<Arc<ClientTelemetry>>,
}
impl Observations {
    pub fn open(root: &Path, profile: Option<TelemetryProfile>) -> Self {
        let open = |profile| {
            let mut id = TelemetryIdentity::new("host", env!("CARGO_PKG_VERSION"))?;
            id.service_name = "velune.remote-relay".into();
            ClientTelemetry::open_service(root, id, profile)
        };
        let external = profile.is_some();
        let owner = match open(profile) {
            Ok(owner) => Some(owner),
            Err(_) if external => {
                tracing::warn!("MCP export unavailable, using local telemetry");
                open(None).ok()
            }
            Err(_) => None,
        };
        if owner.is_none() {
            tracing::warn!("MCP telemetry unavailable");
        }
        let journal = LocalJournal::recovering(&root.join("mcp-logs"))
            .inspect_err(|_| tracing::warn!("MCP journal unavailable"))
            .ok();
        Self {
            calls: tokio::sync::watch::channel(Phase::Serving).0,
            recorder: Recorder::new(McpEntrypoint::RemoteRelay, journal, owner.clone()),
            owner,
        }
    }

    pub async fn shutdown(self) {
        // A blocked filesystem must not hold Tokio's blocking pool open at exit.
        let (done, wait) = tokio::sync::oneshot::channel();
        let _ = std::thread::Builder::new()
            .name("mcp-drain".into())
            .spawn(move || {
                if self.recorder.shutdown().is_err() {
                    tracing::warn!("MCP journal drain not confirmed");
                }
                if let Some(owner) = self.owner
                    && owner.shutdown().is_err()
                {
                    tracing::warn!("MCP telemetry drain not confirmed");
                }
                let _ = done.send(());
            });
        if wait.await.is_err() {
            tracing::warn!("MCP drain worker unavailable");
        }
    }
}
