pub mod error;
pub mod repository;
pub mod routes;
pub mod state;

use axum::Router;
use redixer_core::Config;
use sqlx::PgPool;

use crate::state::AppState;

/// Migrations are embedded in the binary so deployments do not need sqlx-cli.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");

/// Builds the HTTP application. Kept separate from `main` so tests can
/// exercise the router without binding a TCP port.
pub fn build_router(pool: PgPool, config: Config) -> Router {
    routes::router().with_state(AppState::new(pool, config))
}
