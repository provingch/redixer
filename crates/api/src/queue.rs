//! Read-only snapshots of the click stream for the metrics endpoint.
//!
//! The API owns the Redis connection, so exposing queue health here avoids a
//! second scrape target for the worker. The queries are only issued when
//! `/metrics` is scraped, never on the redirect path.

use chrono::Utc;
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use redis::streams::{StreamInfoGroupsReply, StreamPendingReply};

/// Point-in-time view of the consumer group that the worker drains.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct QueueSnapshot {
    pub length: usize,
    pub pending: usize,
    pub lag: usize,
    pub oldest_pending_age_seconds: f64,
}

#[derive(Clone)]
pub struct QueueMonitor {
    connection: ConnectionManager,
    stream_key: String,
    consumer_group: String,
}

impl QueueMonitor {
    pub fn new(connection: ConnectionManager, stream_key: String, consumer_group: String) -> Self {
        Self {
            connection,
            stream_key,
            consumer_group,
        }
    }

    pub async fn snapshot(&self) -> Result<QueueSnapshot, redis::RedisError> {
        let mut connection = self.connection.clone();

        let length: usize = connection.xlen(self.stream_key.as_str()).await?;
        // A brand-new deployment has no stream yet and Redis reports that as an
        // error. Treat it as an empty stream so the gauges still render zero.
        let groups: StreamInfoGroupsReply =
            match connection.xinfo_groups(self.stream_key.as_str()).await {
                Ok(groups) => groups,
                Err(error) if is_missing_group(&error) => StreamInfoGroupsReply::default(),
                Err(error) => return Err(error),
            };
        let group = groups
            .groups
            .iter()
            .find(|group| group.name == self.consumer_group);

        let (pending, lag) = match group {
            Some(group) => {
                let lag = group.lag.unwrap_or_else(|| match group.entries_read {
                    Some(read) => length.saturating_sub(read),
                    None => 0,
                });
                (group.pending, lag)
            }
            // No group yet means nothing has been delivered, so every entry is
            // still waiting.
            None => (0, length),
        };

        let oldest_pending_age_seconds = match connection
            .xpending(self.stream_key.as_str(), self.consumer_group.as_str())
            .await
        {
            Ok(StreamPendingReply::Data(data)) => pending_age_seconds(&data.start_id),
            Ok(StreamPendingReply::Empty) => 0.0,
            // A missing group is reported as an error by XPENDING but is not a
            // failure for the snapshot; it just means there are no pending
            // entries.
            Err(error) if is_missing_group(&error) => 0.0,
            Err(error) => return Err(error),
        };

        Ok(QueueSnapshot {
            length,
            pending,
            lag,
            oldest_pending_age_seconds,
        })
    }
}

/// Redis reports a missing stream or consumer group as an error rather than an
/// empty reply. Both simply mean nothing has been queued or delivered yet.
fn is_missing_group(error: &redis::RedisError) -> bool {
    error.code() == Some("NOGROUP") || error.to_string().contains("no such key")
}

/// Ages a pending entry from the millisecond timestamp embedded in its stream
/// ID. The timestamp is when the event was added, which is a good proxy for how
/// long it has waited.
fn pending_age_seconds(id: &str) -> f64 {
    let Some((millis, _)) = id.split_once('-') else {
        return 0.0;
    };
    let Ok(created_ms) = millis.parse::<i64>() else {
        return 0.0;
    };

    let now_ms = Utc::now().timestamp_millis();
    (now_ms.saturating_sub(created_ms) as f64) / 1000.0
}

#[cfg(test)]
mod tests {
    use super::pending_age_seconds;

    #[test]
    fn ignores_malformed_stream_ids() {
        assert_eq!(pending_age_seconds("not-an-id"), 0.0);
        assert_eq!(pending_age_seconds("abc-0"), 0.0);
    }

    #[test]
    fn computes_age_for_valid_stream_ids() {
        assert!(pending_age_seconds("0-0") > 0.0);
    }
}
