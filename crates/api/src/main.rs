use std::net::SocketAddr;
use std::time::Duration;

use anyhow::Context;
use redixer_api::{MIGRATOR, build_router, connect_redis, metrics};
use redixer_core::Config;
use sqlx::postgres::PgPoolOptions;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // Missing .env is fine; production should provide real environment variables.
    let _ = dotenvy::dotenv();
    init_tracing()?;

    let config = Config::load().context("failed to load configuration")?;
    tracing::info!(config = ?config, "starting redixer-api");

    let pool = PgPoolOptions::new()
        .max_connections(config.database_max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&config.database_url)
        .await
        .context("failed to connect to postgres")?;

    MIGRATOR
        .run(&pool)
        .await
        .context("failed to run database migrations")?;

    // Install Prometheus recorder for /metrics endpoint
    let metrics_handle = metrics::install().context("failed to install metrics")?;

    // Redis is optional at startup: losing the cache and rate limiter degrades
    // performance, but redirects and the management API keep working.
    let redis = match connect_redis(&config.redis_url).await {
        Ok(connection) => {
            tracing::info!("connected to redis");
            Some(connection)
        }
        Err(error) => {
            tracing::warn!(
                error = %error,
                "redis unavailable; cache and rate limiting are disabled"
            );
            None
        }
    };

    let app = build_router(
        pool.clone(),
        config.clone(),
        redis,
        Some(metrics_handle),
    );
    let listener = TcpListener::bind(config.bind_addr)
        .await
        .context("failed to bind HTTP listener")?;
    let address = listener
        .local_addr()
        .context("failed to read listener address")?;
    tracing::info!(%address, "listening");

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await
    .context("HTTP server failed")?;

    pool.close().await;
    tracing::info!("shutdown complete");

    Ok(())
}

fn init_tracing() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,redixer_api=debug"));

    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer())
        .try_init()
        .context("failed to initialize tracing")?;

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %error, "failed to listen for ctrl-c");
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                tracing::error!(error = %error, "failed to install SIGTERM handler");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }

    tracing::info!("shutdown signal received");
}
