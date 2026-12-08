use chrono::{DateTime, NaiveDate, Utc};
use redixer_core::Link;
use redixer_core::short_code::{encode_base62, is_reserved_alias};
use sqlx::PgPool;
use sqlx::Row;

use crate::error::ApiError;

const GENERATED_CODE_ATTEMPTS: usize = 5;

pub async fn create_link(
    pool: &PgPool,
    target_url: &str,
    alias: Option<&str>,
    expires_at: Option<DateTime<Utc>>,
) -> Result<Link, ApiError> {
    if let Some(alias) = alias {
        return sqlx::query_as!(
            Link,
            r#"
            INSERT INTO links (code, target_url, expires_at)
            VALUES ($1, $2, $3)
            RETURNING id, code, target_url, created_at, expires_at, deleted_at
            "#,
            alias,
            target_url,
            expires_at,
        )
        .fetch_one(pool)
        .await
        .map_err(map_insert_error);
    }

    create_with_generated_code(pool, target_url, expires_at).await
}

async fn create_with_generated_code(
    pool: &PgPool,
    target_url: &str,
    expires_at: Option<DateTime<Utc>>,
) -> Result<Link, ApiError> {
    for _ in 0..GENERATED_CODE_ATTEMPTS {
        // `nextval` is inferred as nullable by sqlx; `!` documents the invariant.
        let id: i64 = sqlx::query_scalar!(r#"SELECT nextval('links_id_seq') AS "id!""#)
            .fetch_one(pool)
            .await?;

        // Sequence values are always positive.
        let code = encode_base62(id as u64);
        if is_reserved_alias(&code) {
            continue;
        }

        let result = sqlx::query_as!(
            Link,
            r#"
            INSERT INTO links (id, code, target_url, expires_at)
            VALUES ($1, $2, $3, $4)
            RETURNING id, code, target_url, created_at, expires_at, deleted_at
            "#,
            id,
            code,
            target_url,
            expires_at,
        )
        .fetch_one(pool)
        .await;

        match result {
            Ok(link) => return Ok(link),
            // A custom alias may already own this generated code.
            Err(error) if is_code_conflict(&error) => continue,
            Err(error) => return Err(error.into()),
        }
    }

    // Extremely unlikely, but do not spin forever if the sequence is in a bad state.
    Err(ApiError::Internal)
}

pub async fn find_link(pool: &PgPool, code: &str) -> Result<Option<Link>, sqlx::Error> {
    sqlx::query_as!(
        Link,
        r#"
        SELECT id, code, target_url, created_at, expires_at, deleted_at
        FROM links
        WHERE code = $1 AND deleted_at IS NULL
        "#,
        code,
    )
    .fetch_optional(pool)
    .await
}

#[derive(Debug)]
pub struct RedirectTarget {
    pub target_url: String,
    pub expires_at: Option<DateTime<Utc>>,
}

pub async fn find_redirect(
    pool: &PgPool,
    code: &str,
) -> Result<Option<RedirectTarget>, sqlx::Error> {
    sqlx::query_as!(
        RedirectTarget,
        r#"
        SELECT target_url, expires_at
        FROM links
        WHERE code = $1 AND deleted_at IS NULL
        "#,
        code,
    )
    .fetch_optional(pool)
    .await
}

/// Returns `true` when an active link was deleted.
pub async fn soft_delete(pool: &PgPool, code: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        r#"
        UPDATE links
        SET deleted_at = now()
        WHERE code = $1 AND deleted_at IS NULL
        "#,
        code,
    )
    .execute(pool)
    .await?;

    Ok(result.rows_affected() == 1)
}

#[derive(Debug)]
pub struct LinkStats {
    pub total_clicks: i64,
    pub last_clicked_at: Option<DateTime<Utc>>,
}

/// Returns zeroed stats when the worker has not aggregated a click yet.
pub async fn find_stats(pool: &PgPool, code: &str) -> Result<LinkStats, sqlx::Error> {
    struct StatsRow {
        total_clicks: i64,
        last_clicked_at: DateTime<Utc>,
    }

    let row = sqlx::query_as!(
        StatsRow,
        r#"
        SELECT total_clicks, last_clicked_at
        FROM link_stats
        WHERE code = $1
        "#,
        code,
    )
    .fetch_optional(pool)
    .await?;

    Ok(match row {
        Some(row) => LinkStats {
            total_clicks: row.total_clicks,
            last_clicked_at: Some(row.last_clicked_at),
        },
        None => LinkStats {
            total_clicks: 0,
            last_clicked_at: None,
        },
    })
}

#[derive(Debug)]
pub struct DailyClicks {
    pub day: NaiveDate,
    pub clicks: i64,
}

pub async fn daily_clicks(
    pool: &PgPool,
    code: &str,
    start: NaiveDate,
    end: NaiveDate,
) -> Result<Vec<DailyClicks>, sqlx::Error> {
    sqlx::query_as!(
        DailyClicks,
        r#"
        SELECT day, clicks
        FROM link_daily_stats
        WHERE code = $1 AND day BETWEEN $2 AND $3
        ORDER BY day
        "#,
        code,
        start,
        end,
    )
    .fetch_all(pool)
    .await
}

fn map_insert_error(error: sqlx::Error) -> ApiError {
    if is_code_conflict(&error) {
        ApiError::Conflict("alias is already in use".to_owned())
    } else {
        ApiError::Database(error)
    }
}

fn is_code_conflict(error: &sqlx::Error) -> bool {
    matches!(
        error,
        sqlx::Error::Database(database_error)
            if database_error.constraint() == Some("links_code_unique")
    )
}

/// Lists all active (non-deleted) links, newest first.
/// A link together with its aggregated click counters.
///
/// The list endpoint joins `link_stats` so the UI can show real click counts
/// without issuing one stats request per link.
pub struct LinkListItem {
    pub link: Link,
    pub total_clicks: i64,
    pub last_clicked_at: Option<DateTime<Utc>>,
}

pub async fn list_links(pool: &PgPool) -> Result<Vec<LinkListItem>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT l.id, l.code, l.target_url, l.created_at, l.expires_at, l.deleted_at,
               COALESCE(s.total_clicks, 0) AS total_clicks,
               s.last_clicked_at
        FROM links l
        LEFT JOIN link_stats s ON s.code = l.code
        WHERE l.deleted_at IS NULL
        ORDER BY l.created_at DESC
        "#,
    )
    .fetch_all(pool)
    .await?;

    let mut links = Vec::with_capacity(rows.len());
    for row in rows {
        links.push(LinkListItem {
            link: Link {
                id: row.get("id"),
                code: row.get("code"),
                target_url: row.get("target_url"),
                created_at: row.get("created_at"),
                expires_at: row.get("expires_at"),
                deleted_at: row.get("deleted_at"),
            },
            total_clicks: row.get("total_clicks"),
            last_clicked_at: row.get("last_clicked_at"),
        });
    }
    Ok(links)
}
