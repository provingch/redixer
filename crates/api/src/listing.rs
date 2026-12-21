//! Query parameters of `GET /api/links`.
//!
//! Parsing and bounds live here, away from SQL and HTTP, so the rules can be
//! unit tested without a database.

use serde::Deserialize;
use utoipa::ToSchema;

use crate::error::ApiError;
use crate::extract::reject_nul;

pub const DEFAULT_LIMIT: i64 = 20;
pub const MAX_LIMIT: i64 = 100;
/// Counted in characters, not bytes.
pub const MAX_SEARCH_LENGTH: usize = 200;

/// Status filter. `expired` is derived from `expires_at`; it is never stored.
/// The three values do not overlap: an expired link is neither of the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum StatusFilter {
    Active,
    Paused,
    Expired,
}

impl StatusFilter {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Expired => "expired",
        }
    }
}

/// Raw query string. Signed integers let `limit=-1` reach the bounds check and
/// report `invalid_pagination` instead of a generic parse error.
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    limit: Option<i64>,
    offset: Option<i64>,
    q: Option<String>,
    status: Option<StatusFilter>,
}

/// Validated listing parameters.
#[derive(Debug, PartialEq, Eq)]
pub struct Listing {
    pub limit: i64,
    pub offset: i64,
    /// Ready-to-bind `ILIKE` pattern; the query must use `ESCAPE '\'`.
    pub search_pattern: Option<String>,
    pub status: Option<StatusFilter>,
}

impl TryFrom<ListQuery> for Listing {
    type Error = ApiError;

    fn try_from(query: ListQuery) -> Result<Self, Self::Error> {
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err(ApiError::InvalidPagination(format!(
                "limit must be between 1 and {MAX_LIMIT}"
            )));
        }

        let offset = query.offset.unwrap_or(0);
        if offset < 0 {
            return Err(ApiError::InvalidPagination(
                "offset must be 0 or greater".to_owned(),
            ));
        }

        let search_pattern = match query.q.as_deref() {
            None | Some("") => None,
            Some(q) => Some(search_pattern(q)?),
        };

        Ok(Self {
            limit,
            offset,
            search_pattern,
            status: query.status,
        })
    }
}

fn search_pattern(q: &str) -> Result<String, ApiError> {
    if q.chars().count() > MAX_SEARCH_LENGTH {
        return Err(ApiError::BadRequest(format!(
            "q must be at most {MAX_SEARCH_LENGTH} characters"
        )));
    }
    reject_nul("q", q)?;

    let mut pattern = String::with_capacity(q.len() + 2);
    pattern.push('%');
    for character in q.chars() {
        if matches!(character, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(character);
    }
    pattern.push('%');
    Ok(pattern)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paginate(limit: Option<i64>, offset: Option<i64>) -> Result<Listing, ApiError> {
        Listing::try_from(ListQuery {
            limit,
            offset,
            ..ListQuery::default()
        })
    }

    fn search(q: &str) -> Result<Option<String>, ApiError> {
        Listing::try_from(ListQuery {
            q: Some(q.to_owned()),
            ..ListQuery::default()
        })
        .map(|listing| listing.search_pattern)
    }

    #[test]
    fn missing_parameters_use_the_defaults() {
        assert_eq!(
            Listing::try_from(ListQuery::default()).unwrap(),
            Listing {
                limit: 20,
                offset: 0,
                search_pattern: None,
                status: None,
            }
        );
    }

    #[test]
    fn pagination_bounds_are_enforced_and_never_clamped() {
        for limit in [1, 100] {
            assert_eq!(paginate(Some(limit), None).unwrap().limit, limit);
        }
        for limit in [i64::MIN, -1, 0, 101, i64::MAX] {
            assert!(matches!(
                paginate(Some(limit), None),
                Err(ApiError::InvalidPagination(_))
            ));
        }
        assert_eq!(paginate(None, Some(i64::MAX)).unwrap().offset, i64::MAX);
        assert!(matches!(
            paginate(None, Some(-1)),
            Err(ApiError::InvalidPagination(_))
        ));
    }

    #[test]
    fn like_metacharacters_are_escaped() {
        assert_eq!(search("promo").unwrap().unwrap(), "%promo%");
        assert_eq!(search(r"50%_a\b").unwrap().unwrap(), r"%50\%\_a\\b%");
    }

    #[test]
    fn empty_search_means_no_filter() {
        assert_eq!(search("").unwrap(), None);
    }

    #[test]
    fn search_length_counts_characters() {
        assert!(search(&"ñ".repeat(200)).is_ok());
        assert!(matches!(
            search(&"ñ".repeat(201)),
            Err(ApiError::BadRequest(_))
        ));
    }

    #[test]
    fn nul_characters_are_rejected_before_reaching_postgres() {
        assert!(matches!(search("a\0b"), Err(ApiError::BadRequest(_))));
    }
}
