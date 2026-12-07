use std::future::Future;
use std::time::Duration;

use anyhow::Context;
use chrono::{DateTime, Utc};
use redis::AsyncCommands;
use redis::aio::ConnectionManager;
use redis::streams::{
    StreamAutoClaimOptions, StreamAutoClaimReply, StreamId, StreamReadOptions, StreamReadReply,
};
use redixer_core::events::{CLICK_EVENT_FIELD, ClickEvent};
use sqlx::PgPool;

use crate::repository;

/// Operational settings for a worker instance.
#[derive(Debug, Clone)]
pub struct WorkerOptions {
    pub stream_key: String,
    pub consumer_group: String,
    pub consumer_name: String,
    pub batch_size: usize,
    pub block_ms: usize,
    pub claim_idle_ms: u64,
}

struct PendingClick {
    event_id: String,
    event: ClickEvent,
}

struct ClickBatch {
    valid: Vec<PendingClick>,
    invalid: Vec<String>,
}

impl ClickBatch {
    fn len(&self) -> usize {
        self.valid.len() + self.invalid.len()
    }

    fn is_empty(&self) -> bool {
        self.valid.is_empty() && self.invalid.is_empty()
    }

    fn empty() -> Self {
        Self {
            valid: Vec::new(),
            invalid: Vec::new(),
        }
    }
}

/// Consumes click events from a Redis Stream consumer group.
///
/// Delivery is at-least-once: events are acknowledged only after the
/// aggregation transaction commits, and the raw event table deduplicates
/// redeliveries by stream ID.
#[derive(Clone)]
pub struct Worker {
    connection: ConnectionManager,
    pool: PgPool,
    options: WorkerOptions,
}

impl Worker {
    pub fn new(connection: ConnectionManager, pool: PgPool, options: WorkerOptions) -> Self {
        Self {
            connection,
            pool,
            options,
        }
    }

    /// Runs until `shutdown` resolves.
    ///
    /// A batch is small and bounded, so shutdown only has to wait for the
    /// batch currently being processed; events read but not acknowledged are
    /// recovered by the consumer group on the next start.
    pub async fn run(self, shutdown: impl Future<Output = ()>) -> anyhow::Result<()> {
        tokio::pin!(shutdown);
        self.ensure_group().await?;
        tracing::info!(
            stream = %self.options.stream_key,
            group = %self.options.consumer_group,
            consumer = %self.options.consumer_name,
            "click worker started"
        );

        loop {
            tokio::select! {
                () = &mut shutdown => break,
                result = self.next_batch() => {
                    match result {
                        Ok(batch) if batch.is_empty() => {}
                        Ok(batch) => {
                            if let Err(error) = self.process(batch).await {
                                tracing::error!(error = %error, "failed to process click batch");
                                tokio::time::sleep(Duration::from_secs(1)).await;
                            }
                        }
                        Err(error) => {
                            tracing::error!(error = %error, "failed to read click batch");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                        }
                    }
                }
            }
        }

        tracing::info!("click worker stopped");
        Ok(())
    }

    /// Reads and processes one batch. Exposed for tests and one-off tooling.
    pub async fn poll_once(&self) -> anyhow::Result<usize> {
        let batch = self.next_batch().await?;
        let count = batch.len();
        if !batch.is_empty() {
            self.process(batch).await?;
        }
        Ok(count)
    }

    /// Creates the consumer group on first start. Safe to call repeatedly.
    pub async fn ensure_group(&self) -> anyhow::Result<()> {
        let mut connection = self.connection.clone();

        // `0` starts from the beginning of the retained stream, so events
        // published before the worker's first boot are still aggregated.
        let result: redis::RedisResult<()> = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg(&self.options.stream_key)
            .arg(&self.options.consumer_group)
            .arg("0")
            .arg("MKSTREAM")
            .query_async(&mut connection)
            .await;

        match result {
            Ok(()) => Ok(()),
            Err(error) if error.code() == Some("BUSYGROUP") => Ok(()),
            Err(error) => {
                Err(anyhow::Error::new(error)).context("failed to create click consumer group")
            }
        }
    }

    /// Returns pending events for this consumer first, then new events.
    ///
    /// Re-reading ID `0` retries messages left in this consumer's PEL by a
    /// previous crash. `XAUTOCLAIM` recovers messages abandoned by consumers
    /// that have been idle for longer than `claim_idle_ms`.
    async fn next_batch(&self) -> anyhow::Result<ClickBatch> {
        let claimed = self.claim_stale().await?;
        if !claimed.is_empty() {
            return Ok(claimed);
        }

        let pending = self.read_pending().await?;
        if !pending.is_empty() {
            return Ok(pending);
        }

        self.read_new().await
    }

    async fn claim_stale(&self) -> anyhow::Result<ClickBatch> {
        let mut connection = self.connection.clone();
        let reply: StreamAutoClaimReply = match connection
            .xautoclaim_options(
                self.options.stream_key.as_str(),
                self.options.consumer_group.as_str(),
                self.options.consumer_name.as_str(),
                self.options.claim_idle_ms,
                "0-0",
                StreamAutoClaimOptions::default().count(self.options.batch_size),
            )
            .await
        {
            Ok(reply) => reply,
            Err(error) => {
                if self.recover_missing_group(&error).await? {
                    return Ok(ClickBatch::empty());
                }
                return Err(error).context("failed to reclaim pending click events");
            }
        };

        Ok(parse_entries(reply.claimed))
    }

    async fn read_pending(&self) -> anyhow::Result<ClickBatch> {
        let mut connection = self.connection.clone();
        let options = StreamReadOptions::default()
            .group(
                self.options.consumer_group.as_str(),
                self.options.consumer_name.as_str(),
            )
            .count(self.options.batch_size);
        let reply = match connection
            .xread_options(&[self.options.stream_key.as_str()], &["0"], &options)
            .await
        {
            Ok(reply) => reply,
            Err(error) => {
                if self.recover_missing_group(&error).await? {
                    return Ok(ClickBatch::empty());
                }
                return Err(error).context("failed to read pending click events");
            }
        };

        Ok(parse_reply(reply))
    }

    async fn read_new(&self) -> anyhow::Result<ClickBatch> {
        let mut connection = self.connection.clone();
        let options = StreamReadOptions::default()
            .group(
                self.options.consumer_group.as_str(),
                self.options.consumer_name.as_str(),
            )
            .count(self.options.batch_size)
            .block(self.options.block_ms);
        let reply = match connection
            .xread_options(&[self.options.stream_key.as_str()], &[">"], &options)
            .await
        {
            Ok(reply) => reply,
            Err(error) => {
                if self.recover_missing_group(&error).await? {
                    return Ok(ClickBatch::empty());
                }
                return Err(error).context("failed to read new click events");
            }
        };

        Ok(parse_reply(reply))
    }

    /// Recreates the consumer group if Redis was flushed or restarted without
    /// persistence. Returns `true` when the group was missing.
    async fn recover_missing_group(&self, error: &redis::RedisError) -> anyhow::Result<bool> {
        if error.code() != Some("NOGROUP") {
            return Ok(false);
        }

        tracing::warn!(
            stream = %self.options.stream_key,
            group = %self.options.consumer_group,
            "consumer group missing; recreating"
        );
        self.ensure_group().await?;
        Ok(true)
    }

    async fn process(&self, batch: ClickBatch) -> anyhow::Result<()> {
        // Poison messages are acknowledged immediately so they cannot block
        // the consumer forever.
        if !batch.invalid.is_empty() {
            tracing::warn!(
                count = batch.invalid.len(),
                "acknowledging malformed click events"
            );
            self.ack(&batch.invalid)
                .await
                .context("failed to acknowledge malformed click events")?;
        }

        if batch.valid.is_empty() {
            return Ok(());
        }

        let mut event_ids = Vec::with_capacity(batch.valid.len());
        let mut codes = Vec::with_capacity(batch.valid.len());
        let mut clicked_at: Vec<DateTime<Utc>> = Vec::with_capacity(batch.valid.len());
        for pending in batch.valid {
            event_ids.push(pending.event_id);
            codes.push(pending.event.code);
            clicked_at.push(pending.event.clicked_at);
        }

        let processed = repository::aggregate_clicks(&self.pool, &event_ids, &codes, &clicked_at)
            .await
            .context("failed to aggregate click events")?;

        // Acknowledging every delivered ID is safe: events committed by an
        // earlier attempt are ignored by the raw-event primary key.
        self.ack(&event_ids)
            .await
            .context("failed to acknowledge click events")?;

        tracing::info!(
            delivered = event_ids.len(),
            processed,
            "aggregated click events"
        );
        Ok(())
    }

    async fn ack(&self, event_ids: &[String]) -> anyhow::Result<()> {
        if event_ids.is_empty() {
            return Ok(());
        }

        let mut connection = self.connection.clone();
        let _: usize = connection
            .xack(
                self.options.stream_key.as_str(),
                self.options.consumer_group.as_str(),
                event_ids,
            )
            .await
            .context("failed to acknowledge click events")?;

        Ok(())
    }
}

fn parse_reply(reply: Option<StreamReadReply>) -> ClickBatch {
    let entries = reply
        .unwrap_or_default()
        .keys
        .into_iter()
        .flat_map(|key| key.ids)
        .collect();

    parse_entries(entries)
}

fn parse_entries(entries: Vec<StreamId>) -> ClickBatch {
    let mut valid = Vec::with_capacity(entries.len());
    let mut invalid = Vec::with_capacity(entries.len());

    for entry in entries {
        let Some(payload) = entry.get::<String>(CLICK_EVENT_FIELD) else {
            tracing::warn!(event_id = %entry.id, "click event is missing its payload");
            invalid.push(entry.id);
            continue;
        };

        match serde_json::from_str::<ClickEvent>(&payload) {
            Ok(event) => valid.push(PendingClick {
                event_id: entry.id,
                event,
            }),
            Err(error) => {
                tracing::warn!(error = %error, event_id = %entry.id, "click event is invalid");
                invalid.push(entry.id);
            }
        }
    }

    ClickBatch { valid, invalid }
}

#[cfg(test)]
mod tests {
    use super::{ClickBatch, parse_entries};
    use redis::Value;
    use redis::streams::StreamId;
    use redixer_core::events::{CLICK_EVENT_FIELD, ClickEvent};
    use std::collections::HashMap;

    fn entry(id: &str, payload: Option<String>) -> StreamId {
        let mut map = HashMap::new();
        if let Some(payload) = payload {
            map.insert(
                CLICK_EVENT_FIELD.to_owned(),
                Value::BulkString(payload.into_bytes()),
            );
        }
        StreamId {
            id: id.to_owned(),
            map,
        }
    }

    #[test]
    fn separates_valid_and_malformed_events() {
        let valid = serde_json::to_string(&ClickEvent::new("abc", chrono::Utc::now())).unwrap();
        let batch = parse_entries(vec![
            entry("1-0", Some(valid)),
            entry("2-0", Some("not json".to_owned())),
            entry("3-0", None),
        ]);

        assert_eq!(batch.valid.len(), 1);
        assert_eq!(batch.valid[0].event_id, "1-0");
        assert_eq!(batch.valid[0].event.code, "abc");
        assert_eq!(batch.invalid, vec!["2-0".to_owned(), "3-0".to_owned()]);
    }

    #[test]
    fn empty_batch_is_empty() {
        let batch = ClickBatch {
            valid: Vec::new(),
            invalid: Vec::new(),
        };
        assert!(batch.is_empty());
        assert_eq!(batch.len(), 0);
    }
}
