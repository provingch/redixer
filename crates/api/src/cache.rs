use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, Utc};
use redis::aio::ConnectionManager;
use redis::{AsyncCommands, Script};
use redixer_core::{Link, LinkStatus};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The prefix changes with the format of the value, so releases never read
/// each other's entries. Old ones expire on their own.
const KEY_PREFIX: &str = "redixer:link:v3:";
/// Shortest life of an entry. A link about to expire must not leave the cache
/// before a slower reader has finished writing an older version of it.
const MIN_TTL: Duration = Duration::from_secs(60);
/// Deleted codes are never reused, so a short tombstone is enough to close the
/// race between a cache fill and a delete.
const TOMBSTONE_TTL: Duration = Duration::from_secs(300);

/// Writes a link unless the cache already knows the same version, a newer one,
/// or that the link was deleted. Reading and writing in one script means a slow
/// reader cannot bring back a destination that was just edited.
static STORE: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r#"
local current = redis.call('GET', KEYS[1])
if current then
    local ok, entry = pcall(cjson.decode, current)
    if ok and type(entry) == 'table' and (entry.state == 'deleted'
            or (tonumber(entry.version) or 0) >= tonumber(ARGV[2])) then
        return 0
    end
end
redis.call('SET', KEYS[1], ARGV[1], 'EX', ARGV[3])
return 1
"#,
    )
});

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
    Link(CachedLink),
    Deleted,
}

/// Everything the redirect needs to know about a link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedLink {
    pub version: i64,
    pub target_url: String,
    pub status: LinkStatus,
    pub expires_at: Option<DateTime<Utc>>,
    pub max_scans: Option<i64>,
    /// Scans in PostgreSQL when the entry was written; 0 if there is no limit.
    pub known_scans: i64,
}

impl CachedLink {
    pub fn new(link: &Link, total_clicks: i64) -> Self {
        Self {
            version: link.version,
            target_url: link.target_url.clone(),
            status: link.status,
            expires_at: link.expires_at,
            max_scans: link.max_scans,
            known_scans: link.max_scans.map_or(0, |_| total_clicks),
        }
    }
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

    /// Stores a link, both after a cache miss and after an edit. See [`STORE`]
    /// for the entries it refuses to replace.
    pub async fn store(&self, code: &str, link: &CachedLink) -> Result<(), CacheError> {
        let value = serde_json::to_string(&CachedEntry::Link(link.clone()))?;

        let mut connection = self.connection.clone();
        STORE
            .key(Self::key(code))
            .arg(value)
            .arg(link.version)
            .arg(self.ttl_for(link.expires_at).as_secs().max(1))
            .invoke_async::<()>(&mut connection)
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

    /// Entries carry their expiry date and the redirect checks it, so an entry
    /// may outlive its link. The cap only avoids keeping it for nothing.
    fn ttl_for(&self, expires_at: Option<DateTime<Utc>>) -> Duration {
        let Some(expires_at) = expires_at else {
            return self.ttl;
        };
        let remaining = (expires_at - Utc::now()).to_std().unwrap_or_default();
        self.ttl.min(remaining.max(MIN_TTL))
    }
}

#[cfg(test)]
mod tests {
    use super::{CachedEntry, CachedLink};
    use chrono::{TimeZone, Utc};
    use redixer_core::LinkStatus;

    /// The script reads `state` and `version` from this JSON.
    #[test]
    fn cached_entries_have_a_stable_format() {
        let entry = CachedEntry::Link(CachedLink {
            version: 7,
            target_url: "https://example.com".to_owned(),
            status: LinkStatus::Paused,
            expires_at: Some(Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).unwrap()),
            max_scans: Some(10),
            known_scans: 3,
        });

        let json = serde_json::to_value(&entry).expect("serialize");
        assert_eq!(
            json,
            serde_json::json!({
                "state": "link",
                "version": 7,
                "target_url": "https://example.com",
                "status": "paused",
                "expires_at": "2030-01-01T00:00:00Z",
                "max_scans": 10,
                "known_scans": 3,
            })
        );
        let decoded: CachedEntry = serde_json::from_value(json).expect("deserialize");
        assert!(matches!(decoded, CachedEntry::Link(link) if link.version == 7));
        assert_eq!(
            serde_json::to_value(CachedEntry::Deleted).unwrap(),
            serde_json::json!({ "state": "deleted" })
        );
    }
}
