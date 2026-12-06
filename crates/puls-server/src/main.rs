use anyhow::{bail, Context, Result};
use clap::Parser;
use puls_core::Config;
use puls_server::{app, is_loopback_addr, store::Store, AppState};
use std::path::PathBuf;
use std::sync::Arc;

/// Puls server: receives metrics from agents, keeps recent history,
/// evaluates alert rules and serves the web dashboard.
#[derive(Parser)]
#[command(name = "puls-server", version, about)]
struct Cli {
    /// Path to puls.toml (default: ./puls.toml, then ~/.config/puls/puls.toml)
    #[arg(short, long)]
    config: Option<PathBuf>,
    /// Listen address, overrides [server].bind (default 127.0.0.1:8787)
    #[arg(short, long)]
    bind: Option<String>,
    /// SQLite file for persistent history, overrides [server].sqlite_path
    #[arg(long)]
    sqlite: Option<PathBuf>,
    /// Serve synthetic data for three fictional hosts (screenshots, demos);
    /// nothing from this machine is collected or stored
    #[arg(long)]
    demo: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "puls_server=info".into()),
        )
        .init();
    let cli = Cli::parse();
    let mut cfg = Config::discover(cli.config.as_deref())?;
    if let Some(b) = cli.bind {
        cfg.server.bind = b;
    }
    if let Some(p) = cli.sqlite {
        cfg.server.sqlite_path = Some(p);
    }
    if cli.demo {
        // Demo data must never be persisted next to real history.
        cfg.server.sqlite_path = None;
    }

    let loopback = is_loopback_addr(&cfg.server.bind);
    if cfg.server.token.is_empty() {
        if !loopback {
            bail!(
                "refusing to listen on {} without a token: set [server].token or PULS_TOKEN",
                cfg.server.bind
            );
        }
        tracing::warn!("no token configured: any local process can push metrics");
    }
    if !loopback {
        tracing::warn!(
            "listening on a non-loopback address over plain HTTP; put a TLS reverse proxy in front"
        );
    }

    let store = Arc::new(Store::new(cfg.server.clone(), cfg.alerts.clone())?);
    if cli.demo {
        if !loopback {
            bail!("--demo is only allowed on a loopback address");
        }
        let interval = std::time::Duration::from_secs(2);
        let backfill = cfg.server.history_len.min(900);
        tokio::spawn(puls_server::run_demo_feed(
            store.clone(),
            interval,
            backfill,
        ));
        tracing::info!("demo mode: serving synthetic data for fictional hosts");
    }
    let state = AppState {
        store,
        token: Arc::new(cfg.server.token.clone()),
    };
    let listener = tokio::net::TcpListener::bind(&cfg.server.bind)
        .await
        .with_context(|| format!("cannot bind {}", cfg.server.bind))?;
    tracing::info!("dashboard on http://{}", listener.local_addr()?);
    axum::serve(listener, app(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

/// Resolves on Ctrl-C or SIGTERM (what `docker stop` and systemd send).
async fn shutdown_signal() {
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
}
