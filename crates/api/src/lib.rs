pub mod auth;
pub mod cache;
pub mod clicks;
pub mod error;
pub mod extract;
pub mod listing;
pub mod metrics;
pub mod openapi;
pub mod queue;
pub mod rate_limit;
pub mod repository;
pub mod request_id;
pub mod routes;
pub mod state;

use axum::Router;
use metrics_exporter_prometheus::PrometheusHandle;
use redis::aio::ConnectionManager;
use redixer_core::Config;
use sqlx::PgPool;

use crate::state::AppState;

/// Migrations are embedded in the binary so deployments do not need sqlx-cli.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

/// Builds the HTTP application. Kept separate from `main` so tests can
/// exercise the router without binding a TCP port.
pub fn build_router(
    pool: PgPool,
    config: Config,
    redis: Option<ConnectionManager>,
    metrics: Option<PrometheusHandle>,
) -> Router {
    let state = match redis {
        Some(connection) => AppState::new(pool, config).with_redis(connection),
        None => AppState::new(pool, config),
    };
    let state = match metrics {
        Some(handle) => state.with_metrics(handle),
        None => state,
    };

    routes::router(state)
}

/// Opens the multiplexed Redis connection used by the cache and rate limiter.
pub async fn connect_redis(url: &str) -> redis::RedisResult<ConnectionManager> {
    let client = redis::Client::open(url)?;
    ConnectionManager::new(client).await
}
