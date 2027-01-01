use std::net::SocketAddr;

use clap::Parser;
use hoops_server::{build_router, build_state, ServerConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "hoops_server=info,tower_http=info".into()),
        )
        .init();

    let mut cfg = ServerConfig::parse();
    cfg.apply_env_overrides();
    let addr: SocketAddr = cfg.bind.parse()?;
    let state = build_state(cfg.clone()).await?;
    {
        let prune_state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(
                hoops_server::config::ARCHIVE_PRUNE_INTERVAL_SECS,
            ));
            interval.tick().await; // startup already ran prune_storage()
            loop {
                interval.tick().await;
                prune_state.prune_storage().await;
            }
        });
    }
    #[cfg(unix)]
    if cfg.dev_reload {
        use tokio::signal::unix::{signal, SignalKind};
        let mut hup = signal(SignalKind::hangup())?;
        let reload_state = state.clone();
        tokio::spawn(async move {
            while hup.recv().await.is_some() {
                match reload_state.reload_dev_config().await {
                    Ok(()) => tracing::info!("development configuration reloaded"),
                    Err(error) => tracing::warn!(%error, "development configuration unchanged"),
                }
            }
        });
    }
    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(
        "hoops-server listening on http://{} (viewer served at /)",
        listener.local_addr()?
    );
    axum::serve(listener, app).await?;
    Ok(())
}
