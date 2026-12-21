use std::time::Duration;

use anyhow::Context;
use redixer_core::{Config, migrations};
use redixer_worker::{Worker, WorkerOptions};
use sqlx::postgres::PgPoolOptions;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    init_tracing()?;

    let config = Config::load().context("failed to load configuration")?;
    tracing::info!(config = ?config, "starting redixer-worker");

    let pool = PgPoolOptions::new()
        .max_connections(config.database_max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&config.database_url)
        .await
        .context("failed to connect to postgres")?;

    // The worker can start before the API has migrated a fresh database.
    migrations::migrate(&pool)
        .await
        .context("failed to run database migrations")?;

    let client =
        redis::Client::open(config.redis_url.as_str()).context("invalid REDIXER_REDIS_URL")?;
    let connection = redis::aio::ConnectionManager::new(client)
        .await
        .context("failed to connect to redis")?;

    let worker = Worker::new(
        connection,
        pool.clone(),
        WorkerOptions {
            stream_key: config.click_stream_key.clone(),
            consumer_group: config.click_consumer_group.clone(),
            consumer_name: config.worker_consumer_name.clone(),
            batch_size: config.worker_batch_size,
            block_ms: config.worker_block_ms as usize,
            claim_idle_ms: config.worker_claim_idle_ms,
        },
    );

    worker
        .run(shutdown_signal())
        .await
        .context("worker failed")?;

    pool.close().await;
    tracing::info!("shutdown complete");

    Ok(())
}

fn init_tracing() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,redixer_worker=debug"));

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
