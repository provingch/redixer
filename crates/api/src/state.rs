use std::sync::Arc;

use redixer_core::Config;
use sqlx::PgPool;

/// Shared application state.
///
/// `PgPool` is internally reference-counted, so cloning `AppState` is cheap.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config) -> Self {
        Self {
            pool,
            config: Arc::new(config),
        }
    }
}
