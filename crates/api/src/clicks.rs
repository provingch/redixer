//! Publishes click events to a Redis Stream.
//!
//! Publishing happens after a redirect has been resolved, so a failure here
//! only loses analytics. The redirect path never writes to PostgreSQL.

use chrono::Utc;
use redis::aio::ConnectionManager;
use redixer_core::events::{CLICK_EVENT_FIELD, ClickEvent};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PublishError {
    #[error(transparent)]
    Redis(#[from] redis::RedisError),
    #[error("failed to encode click event: {0}")]
    Encode(#[from] serde_json::Error),
}

/// Stream writer shared by all requests through a multiplexed connection.
#[derive(Clone)]
pub struct ClickPublisher {
    connection: ConnectionManager,
    stream_key: String,
    max_len: usize,
}

impl ClickPublisher {
    pub fn new(connection: ConnectionManager, stream_key: String, max_len: usize) -> Self {
        Self {
            connection,
            stream_key,
            max_len,
        }
    }

    /// Appends one event with an approximate `MAXLEN` trim.
    ///
    /// `~` lets Redis trim in whole macro-nodes, which is cheaper than an exact
    /// trim and acceptable for analytics. Under extreme backlog this can drop
    /// the oldest unread events.
    pub async fn publish(&self, code: &str) -> Result<(), PublishError> {
        let event = ClickEvent::new(code, Utc::now());
        let payload = serde_json::to_string(&event)?;
        let mut connection = self.connection.clone();

        redis::cmd("XADD")
            .arg(&self.stream_key)
            .arg("MAXLEN")
            .arg("~")
            .arg(self.max_len)
            .arg("*")
            .arg(CLICK_EVENT_FIELD)
            .arg(payload)
            .query_async::<String>(&mut connection)
            .await?;

        Ok(())
    }
}
