use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tracing_subscriber::{Layer, layer::SubscriberExt, util::SubscriberInitExt};

mod mcp;
mod relay;

#[derive(Parser)]
#[command(
    version,
    about,
    subcommand_negates_reqs = true,
    args_conflicts_with_subcommands = true
)]
struct Options {
    #[arg(
        long,
        required = true,
        help = "Read relay settings from TOML; keep the HTTP listener behind the TLS reverse proxy."
    )]
    config_path: Option<PathBuf>,
    #[arg(
        long,
        help = "Validate relay and optional MCP settings without starting listeners."
    )]
    check: bool,
    #[arg(
        long,
        help = "Optional configuration for the separately authenticated MCP listener."
    )]
    mcp_config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "Print the persistent MCP gateway public key, initializing it if necessary.")]
    PrintGatewayId {
        #[arg(long)]
        mcp_config: PathBuf,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(
            tracing_subscriber::fmt::layer().with_filter(tracing_subscriber::filter::filter_fn(
                |metadata| !metadata.target().starts_with("rmcp::"),
            )),
        )
        .try_init();
    let options = Options::parse();
    if let Some(Command::PrintGatewayId { mcp_config }) = options.command {
        println!("{}", mcp::gateway_id(&mcp_config).await?);
        return Ok(());
    }
    rustls::crypto::ring::default_provider()
        .install_default()
        .map_err(|_| anyhow::anyhow!("TLS provider already configured"))?;
    let settings = relay::load(&options.config_path.context("--config-path is required")?).await?;
    if options.check {
        if let Some(path) = options.mcp_config {
            mcp::check(&path).await?;
        }
        return Ok(());
    }

    let mut relay = iroh_relay::server::Server::spawn(settings)
        .await
        .context("starting the native relay")?;
    let (request_stop, stop) = tokio::sync::oneshot::channel();
    let mcp = options.mcp_config.map(|config| {
        tokio::spawn(async move {
            if mcp::serve(&config, stop).await.is_err() {
                tracing::error!("MCP listener unavailable");
            }
        })
    });
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "native iroh relay ready"
    );
    let stopped = tokio::select! {
        result = relay.join() => Some(result),
        result = shutdown_signal() => {
            result?;
            None
        }
    };
    let _ = request_stop.send(());
    if let Some(mut mcp) = mcp {
        match tokio::time::timeout(std::time::Duration::from_secs(15), &mut mcp).await {
            Ok(Ok(())) => (),
            Ok(Err(_)) => tracing::warn!("MCP task stopped unexpectedly"),
            Err(_) => {
                tracing::warn!("MCP shutdown deadline exceeded");
                mcp.abort();
                let _ = mcp.await;
            }
        }
    }
    match stopped {
        Some(result) => result?.context("native relay stopped"),
        None => relay
            .shutdown()
            .await
            .context("shutting down the native relay"),
    }
}

async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}
