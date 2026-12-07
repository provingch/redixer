//! Click events exchanged through Redis Streams.
//!
//! The API publishes one event per successful redirect. The worker consumes
//! events from a consumer group, so a Redis failure on the redirect path only
//! loses analytics, never the redirect itself.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub const DEFAULT_CLICK_STREAM_KEY: &str = "redixer:clicks";
pub const DEFAULT_CLICK_CONSUMER_GROUP: &str = "redixer-workers";

/// Stream field that carries the JSON-encoded event.
pub const CLICK_EVENT_FIELD: &str = "payload";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClickEvent {
    pub code: String,
    pub clicked_at: DateTime<Utc>,
}

impl ClickEvent {
    pub fn new(code: impl Into<String>, clicked_at: DateTime<Utc>) -> Self {
        Self {
            code: code.into(),
            clicked_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ClickEvent;
    use chrono::{TimeZone, Utc};

    #[test]
    fn round_trips_through_json() {
        let event = ClickEvent::new(
            "abc123",
            Utc.with_ymd_and_hms(2026, 12, 6, 20, 30, 0).unwrap(),
        );

        let json = serde_json::to_string(&event).expect("serialize click event");
        let decoded: ClickEvent = serde_json::from_str(&json).expect("deserialize click event");

        assert_eq!(decoded, event);
    }
}
