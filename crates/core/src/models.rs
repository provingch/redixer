use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// State chosen by the owner. Expiry is separate and derived from the date.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkStatus {
    Active,
    Paused,
}

impl LinkStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
        }
    }

    /// Reads the stored text. A state added by a newer release is treated as
    /// paused after a rollback: not redirecting is the safe mistake.
    pub fn from_stored(value: &str) -> Self {
        match value {
            "active" => Self::Active,
            _ => Self::Paused,
        }
    }
}

/// A stored short link.
///
/// `deleted_at` is internal: links are soft-deleted so their codes stay
/// reserved and future analytics remain valid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub id: i64,
    pub code: String,
    pub target_url: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub name: Option<String>,
    pub status: LinkStatus,
    pub updated_at: DateTime<Utc>,
    /// `None` means no limit.
    pub max_scans: Option<i64>,
    /// Internal: orders cache writes.
    pub version: i64,
}
