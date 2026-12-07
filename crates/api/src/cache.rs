use std::time::Duration;

use chrono::{DateTime, Utc};
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use serde::{Deserialize, Serialize};
use thiserror::Error;

const KEY_PREFIX: &str = "redixer:link:";
/// Deleted codes are never reused, so a short tombstone is enough to close the
/// race between a cache fill and a delete.
const TOMBSTONE_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Error)]
pub enum CacheError {
    #[error(transparent)]
    Redis(#[from] redis::RedisError),
    #[error("cached value is invalid: {0}")]
    Decode(#[from] serde_json::Error),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CachedEntry {
    Link {
        target_url: String,
        expires_at: Option<DateTime<Utc>>,
    },
    Deleted,
}

/// Cache-aside storage for redirect targets.
///
/// Cache failures are logged by callers and never fail the request: the API can
/// still serve redirects from PostgreSQL when Redis is unavailable.
#[derive(Clone)]
pub struct LinkCache {
    connection: ConnectionManager,
    ttl: Duration,
}

impl LinkCache {
    pub fn new(connection: ConnectionManager, ttl: Duration) -> Self {
        Self { connection, ttl }
    }

    /// Lightweight liveness probe for the health endpoint.
    pub async fn ping(&self) -> Result<(), redis::RedisError> {
        let mut connection = self.connection.clone();
        redis::cmd("PING")
            .query_async::<String>(&mut connection)
            .await?;
        Ok(())
    }

    pub async fn get(&self, code: &str) -> Result<Option<CachedEntry>, CacheError> {
        let mut connection = self.connection.clone();
        let value: Option<String> = connection.get(Self::key(code)).await?;

        value
            .map(|value| serde_json::from_str(&value).map_err(CacheError::from))
            .transpose()
    }

    /// Stores a link with `SET NX`, so a tombstone written by a concurrent
    /// delete cannot be overwritten by an older database read.
    pub async fn set(
        &self,
        code: &str,
        target_url: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<(), CacheError> {
        let Some(ttl) = self.ttl_for(expires_at) else {
            return Ok(());
        };
        let entry = CachedEntry::Link {
            target_url: target_url.to_owned(),
            expires_at,
        };
        let value = serde_json::to_string(&entry)?;

        let mut connection = self.connection.clone();
        redis::cmd("SET")
            .arg(Self::key(code))
            .arg(value)
            .arg("EX")
            .arg(ttl.as_secs().max(1))
            .arg("NX")
            .query_async::<()>(&mut connection)
            .await?;

        Ok(())
    }

    /// Replaces the cached redirect with a tombstone so deletes propagate
    /// immediately even if another request is populating the cache.
    pub async fn invalidate(&self, code: &str) -> Result<(), CacheError> {
        let value = serde_json::to_string(&CachedEntry::Deleted)?;

        let mut connection = self.connection.clone();
        redis::cmd("SET")
            .arg(Self::key(code))
            .arg(value)
            .arg("EX")
            .arg(TOMBSTONE_TTL.as_secs())
            .query_async::<()>(&mut connection)
            .await?;

        Ok(())
    }

    fn key(code: &str) -> String {
        format!("{KEY_PREFIX}{code}")
    }

    fn ttl_for(&self, expires_at: Option<DateTime<Utc>>) -> Option<Duration> {
        let Some(expires_at) = expires_at else {
            return Some(self.ttl);
        };

        let remaining = expires_at.signed_duration_since(Utc::now()).num_seconds();
        if remaining <= 0 {
            return None;
        }

        Some(self.ttl.min(Duration::from_secs(remaining as u64)))
    }
}

#[cfg(test)]
mod tests {
    use super::CachedEntry;
    use chrono::{TimeZone, Utc};

    #[test]
    fn serializes_and_deserializes_cached_entries() {
        let entry = CachedEntry::Link {
            target_url: "https://example.com".to_owned(),
            expires_at: Some(Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).unwrap()),
        };

        let json = serde_json::to_string(&entry).expect("serialize");
        let decoded: CachedEntry = serde_json::from_str(&json).expect("deserialize");

        assert!(matches!(
            decoded,
            CachedEntry::Link { target_url, .. } if target_url == "https://example.com"
        ));
    }
}
