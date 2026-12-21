//! Counts the scans of links that have a limit.
//!
//! Redis decides because the click worker updates PostgreSQL with a delay. Links
//! without a limit never reach this module.

use std::sync::LazyLock;

use redis::aio::ConnectionManager;
use redis::{AsyncCommands, Script};

/// Not under the prefix of the redirect cache, which can be cleared at any time.
const KEY_PREFIX: &str = "redixer:scans:";

/// Compares and counts in one step, so simultaneous scans cannot exceed the
/// limit. The counter starts at, and never falls behind, the total already known
/// by PostgreSQL: that covers a counter that does not exist yet, one lost with
/// Redis, and one that stopped while the link had no limit.
static SCAN: LazyLock<Script> = LazyLock::new(|| {
    Script::new(
        r#"
local count = tonumber(redis.call('GET', KEYS[1])) or 0
local known = tonumber(ARGV[2])
if count < known then count = known end
if count >= tonumber(ARGV[1]) then return 0 end
if ARGV[3] == '1' then redis.call('SET', KEYS[1], string.format('%.0f', count + 1)) end
return 1
"#,
    )
});

#[derive(Clone)]
pub struct ScanCounter {
    connection: ConnectionManager,
}

impl ScanCounter {
    pub fn new(connection: ConnectionManager) -> Self {
        Self { connection }
    }

    /// Returns whether one more scan is allowed, and counts it if `consume`.
    pub async fn scan(
        &self,
        code: &str,
        max_scans: i64,
        known_scans: i64,
        consume: bool,
    ) -> Result<bool, redis::RedisError> {
        let mut connection = self.connection.clone();
        SCAN.key(Self::key(code))
            .arg(max_scans)
            .arg(known_scans)
            .arg(i32::from(consume))
            .invoke_async(&mut connection)
            .await
    }

    /// Codes are never reused, so the counter of a deleted link is useless.
    pub async fn forget(&self, code: &str) -> Result<(), redis::RedisError> {
        self.connection.clone().del(Self::key(code)).await
    }

    fn key(code: &str) -> String {
        format!("{KEY_PREFIX}{code}")
    }
}
