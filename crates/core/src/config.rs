use std::fmt;
use std::net::SocketAddr;

use figment::Figment;
use figment::providers::Env;
use serde::Deserialize;

use crate::error::ConfigError;
use crate::events::{DEFAULT_CLICK_CONSUMER_GROUP, DEFAULT_CLICK_STREAM_KEY};

#[derive(Clone, Deserialize)]
pub struct Config {
    /// PostgreSQL connection string.
    #[serde(default)]
    pub database_url: String,
    /// Redis connection string used for the redirect cache, rate limiter, and
    /// click stream.
    #[serde(default = "default_redis_url")]
    pub redis_url: String,
    /// Address the HTTP server binds to.
    #[serde(default = "default_bind_addr")]
    pub bind_addr: SocketAddr,
    /// Public base URL used to build short links.
    #[serde(default = "default_public_base_url")]
    pub public_base_url: String,
    /// Maximum number of pooled Postgres connections.
    #[serde(default = "default_max_connections")]
    pub database_max_connections: u32,
    /// Upper bound for cached redirect entries.
    #[serde(default = "default_cache_ttl_seconds")]
    pub cache_ttl_seconds: u64,
    /// Token-bucket capacity for API rate limiting.
    #[serde(default = "default_rate_limit_capacity")]
    pub rate_limit_capacity: u32,
    /// Tokens added per second to the API rate-limit bucket.
    #[serde(default = "default_rate_limit_refill_per_second")]
    pub rate_limit_refill_per_second: f64,
    /// Redis Stream that receives click events from the API.
    #[serde(default = "default_click_stream_key")]
    pub click_stream_key: String,
    /// Consumer group shared by worker instances.
    #[serde(default = "default_click_consumer_group")]
    pub click_consumer_group: String,
    /// Approximate stream length before Redis trims old entries.
    #[serde(default = "default_click_stream_max_len")]
    pub click_stream_max_len: usize,
    /// Stable consumer name used by the worker.
    #[serde(default = "default_worker_consumer_name")]
    pub worker_consumer_name: String,
    /// Maximum number of events the worker processes per batch.
    #[serde(default = "default_worker_batch_size")]
    pub worker_batch_size: usize,
    /// How long `XREADGROUP` blocks waiting for new events.
    #[serde(default = "default_worker_block_ms")]
    pub worker_block_ms: u64,
    /// Minimum idle time before the worker reclaims a pending event.
    #[serde(default = "default_worker_claim_idle_ms")]
    pub worker_claim_idle_ms: u64,
    /// Lifetime of a login session, in seconds.
    #[serde(default = "default_session_ttl_seconds")]
    pub session_ttl_seconds: u64,
    /// Google OAuth client ID. Empty disables Google sign-in.
    #[serde(default)]
    pub google_client_id: String,
    /// Google OAuth client secret. Never logged.
    #[serde(default)]
    pub google_client_secret: String,
    /// Must match the redirect URI registered in Google Cloud Console.
    #[serde(default)]
    pub google_redirect_url: String,
}

impl Config {
    /// Loads configuration from `REDIXER_*` environment variables.
    pub fn load() -> Result<Self, ConfigError> {
        let config = Figment::new()
            .merge(Env::prefixed("REDIXER_"))
            .extract::<Self>()
            .map_err(|error| ConfigError::Figment(Box::new(error)))?;
        config.validate()?;
        Ok(config)
    }

    /// Builds the absolute short URL for a code.
    pub fn short_url(&self, code: &str) -> String {
        format!("{}/{}", self.public_base_url.trim_end_matches('/'), code)
    }

    /// Google sign-in is available only when the three OAuth values are set.
    pub fn google_oauth_enabled(&self) -> bool {
        !self.google_client_id.is_empty()
            && !self.google_client_secret.is_empty()
            && !self.google_redirect_url.is_empty()
    }

    /// Session cookies are marked `Secure` whenever the public URL is HTTPS.
    pub fn cookie_secure(&self) -> bool {
        self.public_base_url.starts_with("https://")
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.database_url.trim().is_empty() {
            return Err(ConfigError::Missing("REDIXER_DATABASE_URL"));
        }
        if self.database_max_connections == 0 {
            return Err(ConfigError::Invalid(
                "REDIXER_DATABASE_MAX_CONNECTIONS must be greater than zero",
            ));
        }

        let redis_url = url::Url::parse(&self.redis_url)
            .map_err(|_| ConfigError::Invalid("REDIXER_REDIS_URL must be a valid URL"))?;
        if !matches!(redis_url.scheme(), "redis" | "rediss") {
            return Err(ConfigError::Invalid(
                "REDIXER_REDIS_URL must use redis or rediss",
            ));
        }
        if redis_url.host_str().is_none() {
            return Err(ConfigError::Invalid(
                "REDIXER_REDIS_URL must include a host",
            ));
        }
        if self.cache_ttl_seconds == 0 {
            return Err(ConfigError::Invalid(
                "REDIXER_CACHE_TTL_SECONDS must be greater than zero",
            ));
        }
        if self.rate_limit_capacity == 0 {
            return Err(ConfigError::Invalid(
                "REDIXER_RATE_LIMIT_CAPACITY must be greater than zero",
            ));
        }
        if !self.rate_limit_refill_per_second.is_finite()
            || self.rate_limit_refill_per_second <= 0.0
        {
            return Err(ConfigError::Invalid(
                "REDIXER_RATE_LIMIT_REFILL_PER_SECOND must be a positive number",
            ));
        }
        if self.click_stream_key.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "REDIXER_CLICK_STREAM_KEY must not be empty",
            ));
        }
        if self.click_consumer_group.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "REDIXER_CLICK_CONSUMER_GROUP must not be empty",
            ));
        }
        if self.click_stream_max_len == 0 {
            return Err(ConfigError::Invalid(
                "REDIXER_CLICK_STREAM_MAX_LEN must be greater than zero",
            ));
        }
        if self.worker_consumer_name.trim().is_empty() {
            return Err(ConfigError::Invalid(
                "REDIXER_WORKER_CONSUMER_NAME must not be empty",
            ));
        }
        if self.worker_batch_size == 0 {
            return Err(ConfigError::Invalid(
                "REDIXER_WORKER_BATCH_SIZE must be greater than zero",
            ));
        }
        if self.worker_block_ms == 0 {
            return Err(ConfigError::Invalid(
                "REDIXER_WORKER_BLOCK_MS must be greater than zero",
            ));
        }
        if self.worker_claim_idle_ms == 0 {
            return Err(ConfigError::Invalid(
                "REDIXER_WORKER_CLAIM_IDLE_MS must be greater than zero",
            ));
        }
        if self.session_ttl_seconds == 0 {
            return Err(ConfigError::Invalid(
                "REDIXER_SESSION_TTL_SECONDS must be greater than zero",
            ));
        }

        // Google is optional, but a partial configuration is a deployment error.
        let google_values = [
            !self.google_client_id.is_empty(),
            !self.google_client_secret.is_empty(),
            !self.google_redirect_url.is_empty(),
        ];
        if google_values.iter().any(|set| *set) && !google_values.iter().all(|set| *set) {
            return Err(ConfigError::Invalid(
                "REDIXER_GOOGLE_CLIENT_ID, REDIXER_GOOGLE_CLIENT_SECRET and REDIXER_GOOGLE_REDIRECT_URL must be set together",
            ));
        }
        if !self.google_redirect_url.is_empty() {
            let redirect = url::Url::parse(&self.google_redirect_url).map_err(|_| {
                ConfigError::Invalid("REDIXER_GOOGLE_REDIRECT_URL must be a valid absolute URL")
            })?;
            if !matches!(redirect.scheme(), "http" | "https") {
                return Err(ConfigError::Invalid(
                    "REDIXER_GOOGLE_REDIRECT_URL must use http or https",
                ));
            }
        }

        let public_url = url::Url::parse(&self.public_base_url).map_err(|_| {
            ConfigError::Invalid("REDIXER_PUBLIC_BASE_URL must be a valid absolute URL")
        })?;
        if !matches!(public_url.scheme(), "http" | "https") {
            return Err(ConfigError::Invalid(
                "REDIXER_PUBLIC_BASE_URL must use http or https",
            ));
        }
        if public_url.host_str().is_none() {
            return Err(ConfigError::Invalid(
                "REDIXER_PUBLIC_BASE_URL must include a host",
            ));
        }

        Ok(())
    }
}

// The database URL contains credentials, so a derived Debug would be risky in logs.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("database_url", &"<redacted>")
            .field("redis_url", &"<redacted>")
            .field("bind_addr", &self.bind_addr)
            .field("public_base_url", &self.public_base_url)
            .field("database_max_connections", &self.database_max_connections)
            .field("cache_ttl_seconds", &self.cache_ttl_seconds)
            .field("rate_limit_capacity", &self.rate_limit_capacity)
            .field(
                "rate_limit_refill_per_second",
                &self.rate_limit_refill_per_second,
            )
            .field("click_stream_key", &self.click_stream_key)
            .field("click_consumer_group", &self.click_consumer_group)
            .field("click_stream_max_len", &self.click_stream_max_len)
            .field("worker_consumer_name", &self.worker_consumer_name)
            .field("worker_batch_size", &self.worker_batch_size)
            .field("worker_block_ms", &self.worker_block_ms)
            .field("worker_claim_idle_ms", &self.worker_claim_idle_ms)
            .field("session_ttl_seconds", &self.session_ttl_seconds)
            .field("google_client_id", &self.google_client_id)
            .field("google_client_secret", &"<redacted>")
            .field("google_redirect_url", &self.google_redirect_url)
            .finish()
    }
}

fn default_redis_url() -> String {
    "redis://127.0.0.1:6379".to_owned()
}

fn default_bind_addr() -> SocketAddr {
    SocketAddr::from(([0, 0, 0, 0], 8080))
}

fn default_public_base_url() -> String {
    "http://localhost:8080".to_owned()
}

fn default_max_connections() -> u32 {
    10
}

fn default_cache_ttl_seconds() -> u64 {
    3600
}

fn default_rate_limit_capacity() -> u32 {
    30
}

fn default_rate_limit_refill_per_second() -> f64 {
    0.5
}

fn default_click_stream_key() -> String {
    DEFAULT_CLICK_STREAM_KEY.to_owned()
}

fn default_click_consumer_group() -> String {
    DEFAULT_CLICK_CONSUMER_GROUP.to_owned()
}

fn default_click_stream_max_len() -> usize {
    100_000
}

fn default_worker_consumer_name() -> String {
    "worker-1".to_owned()
}

fn default_worker_batch_size() -> usize {
    100
}

fn default_worker_block_ms() -> u64 {
    5_000
}

fn default_worker_claim_idle_ms() -> u64 {
    60_000
}

fn default_session_ttl_seconds() -> u64 {
    60 * 60 * 24 * 30
}
