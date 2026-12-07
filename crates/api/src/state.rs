use std::sync::Arc;
use std::time::Duration;

use redis::aio::ConnectionManager;
use redixer_core::Config;
use sqlx::PgPool;

use crate::cache::LinkCache;
use crate::clicks::ClickPublisher;
use crate::rate_limit::RateLimiter;

/// Shared application state.
///
/// `PgPool` and `ConnectionManager` are internally reference-counted, so cloning
/// `AppState` is cheap.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    /// `None` when Redis is unreachable at startup; the API then degrades to
    /// PostgreSQL for redirects and skips rate limiting.
    pub cache: Option<LinkCache>,
    pub rate_limiter: Option<RateLimiter>,
    /// `None` when Redis is unavailable; redirects simply stop publishing
    /// click events.
    pub clicks: Option<ClickPublisher>,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config) -> Self {
        Self {
            pool,
            config: Arc::new(config),
            cache: None,
            rate_limiter: None,
            clicks: None,
        }
    }

    /// Enables Redis-backed features. The cache, limiter, and click publisher
    /// share the same multiplexed connection, which is safe to clone per request.
    pub fn with_redis(mut self, connection: ConnectionManager) -> Self {
        self.cache = Some(LinkCache::new(
            connection.clone(),
            Duration::from_secs(self.config.cache_ttl_seconds),
        ));
        self.clicks = Some(ClickPublisher::new(
            connection.clone(),
            self.config.click_stream_key.clone(),
            self.config.click_stream_max_len,
        ));
        self.rate_limiter = Some(RateLimiter::new(
            connection,
            self.config.rate_limit_capacity,
            self.config.rate_limit_refill_per_second,
        ));
        self
    }
}
