use std::fmt;
use std::net::SocketAddr;

use figment::Figment;
use figment::providers::Env;
use serde::Deserialize;

use crate::error::ConfigError;

#[derive(Clone, Deserialize)]
pub struct Config {
    /// PostgreSQL connection string.
    #[serde(default)]
    pub database_url: String,
    /// Redis connection string used for the redirect cache and rate limiter.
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
