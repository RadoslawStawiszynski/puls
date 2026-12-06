use anyhow::Result;
use clap::Parser;
use puls_core::Config;
use std::path::PathBuf;

/// Puls agent: samples this machine every few seconds and sends the metrics
/// to a Puls server over HTTP/JSON, authenticated with a shared token.
#[derive(Parser)]
#[command(name = "puls-agent", version, about)]
struct Cli {
    /// Path to puls.toml (default: ./puls.toml, then ~/.config/puls/puls.toml)
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Server base URL, overrides [agent].server_url
    #[arg(short, long)]
    server: Option<String>,
    /// Report under this host name, overrides [agent].host_name
    #[arg(short = 'n', long)]
    name: Option<String>,
    /// Seconds between samples, overrides [agent].interval_secs
    #[arg(short, long)]
    interval: Option<u64>,
    /// Send this many samples and exit (useful for testing)
    #[arg(long)]
    count: Option<u64>,
    /// Send synthetic samples for three fictional hosts instead of this machine
    #[arg(long)]
    demo: bool,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "puls_agent=info".into()),
        )
        .init();
    let cli = Cli::parse();
    let mut cfg = Config::discover(cli.config.as_deref())?.agent;
    if let Some(s) = cli.server {
        cfg.server_url = s;
    }
    if let Some(n) = cli.name {
        cfg.host_name = Some(n);
    }
    if let Some(i) = cli.interval {
        cfg.interval_secs = i;
    }
    let stop = async {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        #[cfg(unix)]
        let term = async {
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(mut s) => {
                    s.recv().await;
                }
                Err(_) => std::future::pending::<()>().await,
            }
        };
        #[cfg(not(unix))]
        let term = std::future::pending::<()>();
        tokio::select! { _ = ctrl_c => {}, _ = term => {} }
    };
    let delivered = if cli.demo {
        puls_agent::run_demo(cfg, cli.count, stop).await?
    } else {
        puls_agent::run(cfg, cli.count, stop).await?
    };
    tracing::info!("stopped after {delivered} delivered samples");
    Ok(())
}
