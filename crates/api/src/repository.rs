use chrono::{DateTime, NaiveDate, Utc};
use redixer_core::short_code::{encode_base62, is_reserved_alias};
use redixer_core::{Link, LinkStatus};
use sqlx::PgPool;
use sqlx::Row;

use crate::cache::CachedLink;
use crate::error::ApiError;
use crate::listing::{Listing, StatusFilter};

const GENERATED_CODE_ATTEMPTS: usize = 5;

pub async fn create_link(
    pool: &PgPool,
    owner_id: i64,
    target_url: &str,
    alias: Option<&str>,
    name: Option<&str>,
    expires_at: Option<DateTime<Utc>>,
    max_scans: Option<i64>,
) -> Result<Link, ApiError> {
    if let Some(alias) = alias {
        let row = sqlx::query(
            r#"
            INSERT INTO links (code, target_url, expires_at, owner_id, name, max_scans)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id, code, target_url, created_at, expires_at, deleted_at,
                      name, status, updated_at, version, max_scans
            "#,
        )
        .bind(alias)
        .bind(target_url)
        .bind(expires_at)
        .bind(owner_id)
        .bind(name)
        .bind(max_scans)
        .fetch_one(pool)
        .await
        .map_err(map_insert_error)?;

        return Ok(link_from_row(&row));
    }

    create_with_generated_code(pool, owner_id, target_url, name, expires_at, max_scans).await
}

async fn create_with_generated_code(
    pool: &PgPool,
    owner_id: i64,
    target_url: &str,
    name: Option<&str>,
    expires_at: Option<DateTime<Utc>>,
    max_scans: Option<i64>,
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

        let result = sqlx::query(
            r#"
            INSERT INTO links (id, code, target_url, expires_at, owner_id, name, max_scans)
            VALUES ($1, $2, $3, $4, $5, $6, $7)
            RETURNING id, code, target_url, created_at, expires_at, deleted_at,
                      name, status, updated_at, version, max_scans
            "#,
        )
        .bind(id)
        .bind(&code)
        .bind(target_url)
        .bind(expires_at)
        .bind(owner_id)
        .bind(name)
        .bind(max_scans)
        .fetch_one(pool)
        .await;

        match result {
            Ok(row) => return Ok(link_from_row(&row)),
            // A custom alias may already own this generated code.
            Err(error) if is_code_conflict(&error) => continue,
            Err(error) => return Err(error.into()),
        }
    }

    // Extremely unlikely, but do not spin forever if the sequence is in a bad state.
    Err(ApiError::Internal)
}

fn link_from_row(row: &sqlx::postgres::PgRow) -> Link {
    Link {
        id: row.get("id"),
        code: row.get("code"),
        target_url: row.get("target_url"),
        created_at: row.get("created_at"),
        expires_at: row.get("expires_at"),
        deleted_at: row.get("deleted_at"),
        name: row.get("name"),
        status: LinkStatus::from_stored(row.get("status")),
        updated_at: row.get("updated_at"),
        version: row.get("version"),
        max_scans: row.get("max_scans"),
    }
}

pub async fn find_link(
    pool: &PgPool,
    owner_id: i64,
    code: &str,
) -> Result<Option<Link>, sqlx::Error> {
    let row = sqlx::query(
        r#"
        SELECT id, code, target_url, created_at, expires_at, deleted_at,
               name, status, updated_at, version, max_scans
        FROM links
        WHERE code = $1 AND owner_id = $2 AND deleted_at IS NULL
        "#,
    )
    .bind(code)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?;

    Ok(row.as_ref().map(link_from_row))
}

/// The scan total is only read for links with a limit.
pub async fn find_redirect(pool: &PgPool, code: &str) -> Result<Option<CachedLink>, sqlx::Error> {
    let row = sqlx::query(
        r#"
        SELECT version, target_url, status, expires_at, max_scans,
               CASE WHEN max_scans IS NOT NULL THEN
                   (SELECT s.total_clicks FROM link_stats s
                    WHERE s.code = links.code COLLATE "default")
               END AS known_scans
        FROM links
        WHERE code = $1 AND deleted_at IS NULL
        "#,
    )
    .bind(code)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| CachedLink {
        version: row.get("version"),
        target_url: row.get("target_url"),
        status: LinkStatus::from_stored(row.get("status")),
        expires_at: row.get("expires_at"),
        max_scans: row.get("max_scans"),
        known_scans: row.get::<Option<i64>, _>("known_scans").unwrap_or(0),
    }))
}

/// Validated changes. `None` keeps the current value; the inner option of a
/// field that can be cleared is its new value.
#[derive(Debug, Default)]
pub struct LinkChanges {
    pub target_url: Option<String>,
    pub name: Option<Option<String>>,
    pub status: Option<LinkStatus>,
    pub expires_at: Option<Option<DateTime<Utc>>>,
    pub max_scans: Option<Option<i64>>,
}

/// Applies the changes in one statement, so concurrent edits of different
/// fields are all kept. Returns `None` if the account has no such link. The
/// counters come with it, because the cache entry needs them.
pub async fn update_link(
    pool: &PgPool,
    owner_id: i64,
    code: &str,
    changes: &LinkChanges,
) -> Result<Option<LinkListItem>, sqlx::Error> {
    let row = sqlx::query(
        r#"
        UPDATE links
        SET target_url = COALESCE($3, target_url),
            name = CASE WHEN $4 THEN $5 ELSE name END,
            status = COALESCE($6, status),
            expires_at = CASE WHEN $7 THEN $8 ELSE expires_at END,
            max_scans = CASE WHEN $9 THEN $10 ELSE max_scans END,
            updated_at = now(),
            version = version + 1
        WHERE code = $1 AND owner_id = $2 AND deleted_at IS NULL
        RETURNING id, code, target_url, created_at, expires_at, deleted_at,
                  name, status, updated_at, version, max_scans,
                  COALESCE((SELECT s.total_clicks FROM link_stats s
                            WHERE s.code = links.code COLLATE "default"), 0) AS total_clicks,
                  (SELECT s.last_clicked_at FROM link_stats s
                   WHERE s.code = links.code COLLATE "default") AS last_clicked_at
        "#,
    )
    .bind(code)
    .bind(owner_id)
    .bind(changes.target_url.as_deref())
    .bind(changes.name.is_some())
    .bind(changes.name.as_ref().and_then(Option::as_deref))
    .bind(changes.status.map(LinkStatus::as_str))
    .bind(changes.expires_at.is_some())
    .bind(changes.expires_at.flatten())
    .bind(changes.max_scans.is_some())
    .bind(changes.max_scans.flatten())
    .fetch_optional(pool)
    .await?;

    Ok(row.as_ref().map(item_from_row))
}

/// Returns `true` when an active link owned by `owner_id` was deleted.
pub async fn soft_delete(pool: &PgPool, owner_id: i64, code: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        r#"
        UPDATE links
        SET deleted_at = now()
        WHERE code = $1 AND owner_id = $2 AND deleted_at IS NULL
        "#,
    )
    .bind(code)
    .bind(owner_id)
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
        ApiError::AliasTaken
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

/// A link together with its aggregated click counters.
///
/// The list endpoint joins `link_stats` so the UI can show real click counts
/// without issuing one stats request per link.
pub struct LinkListItem {
    pub link: Link,
    pub total_clicks: i64,
    pub last_clicked_at: Option<DateTime<Utc>>,
}

fn item_from_row(row: &sqlx::postgres::PgRow) -> LinkListItem {
    LinkListItem {
        link: link_from_row(row),
        total_clicks: row.get("total_clicks"),
        last_clicked_at: row.get("last_clicked_at"),
    }
}

/// Filters shared by the page and the total, so both always agree.
///
/// `$2` is an escaped `ILIKE` pattern and `$3` a status; NULL disables either
/// filter. Every link has exactly one status: `expired` if its date passed,
/// otherwise the stored one. The expiry boundary matches the redirect: a link is
/// expired once `expires_at <= now()`.
macro_rules! listing_filter {
    () => {
        r#"
        l.deleted_at IS NULL
        AND l.owner_id = $1
        AND ($2::text IS NULL
             OR l.code ILIKE $2 ESCAPE '\'
             OR l.target_url ILIKE $2 ESCAPE '\')
        AND ($3::text IS NULL
             OR $3 = CASE WHEN l.expires_at <= now() THEN 'expired' ELSE l.status END)
        "#
    };
}

pub struct LinkPage {
    pub items: Vec<LinkListItem>,
    /// Links matching the filters, regardless of `limit` and `offset`.
    pub total: i64,
}

/// Lists one page of the account's non-deleted links, newest first.
///
/// The total is a separate query because a window count returns no row at all
/// when `offset` is past the end. A link created between both statements can
/// make them differ by one, which is acceptable for a listing.
pub async fn list_links(
    pool: &PgPool,
    owner_id: i64,
    listing: &Listing,
) -> Result<LinkPage, sqlx::Error> {
    let status = listing.status.map(StatusFilter::as_str);

    let total: i64 = sqlx::query_scalar(concat!(
        "SELECT count(*) FROM links l WHERE",
        listing_filter!()
    ))
    .bind(owner_id)
    .bind(listing.search_pattern.as_deref())
    .bind(status)
    .fetch_one(pool)
    .await?;

    // The page is cut before joining, so only its rows look up counters.
    // `links.code` is COLLATE "C" and `link_stats.code` is not: without the
    // explicit collation the join cannot use the primary key of `link_stats`
    // and scans the whole table.
    let rows = sqlx::query(concat!(
        r#"
        SELECT page.*,
               COALESCE(s.total_clicks, 0) AS total_clicks,
               s.last_clicked_at
        FROM (
            SELECT l.id, l.code, l.target_url, l.created_at, l.expires_at, l.deleted_at,
                   l.name, l.status, l.updated_at, l.version, l.max_scans
            FROM links l
            WHERE
        "#,
        listing_filter!(),
        r#"
            ORDER BY l.created_at DESC, l.id DESC
            LIMIT $4 OFFSET $5
        ) page
        LEFT JOIN link_stats s ON s.code = page.code COLLATE "default"
        ORDER BY page.created_at DESC, page.id DESC
        "#
    ))
    .bind(owner_id)
    .bind(listing.search_pattern.as_deref())
    .bind(status)
    .bind(listing.limit)
    .bind(listing.offset)
    .fetch_all(pool)
    .await?;

    let items = rows.iter().map(item_from_row).collect();

    Ok(LinkPage { items, total })
}

/// A local or Google account.
#[derive(Debug)]
pub struct UserRecord {
    pub id: i64,
    pub username: String,
    pub password_hash: Option<String>,
    pub google_sub: Option<String>,
}

fn user_from_row(row: &sqlx::postgres::PgRow) -> UserRecord {
    UserRecord {
        id: row.get("id"),
        username: row.get("username"),
        password_hash: row.get("password_hash"),
        google_sub: row.get("google_sub"),
    }
}

pub async fn create_user(
    pool: &PgPool,
    username: &str,
    password_hash: &str,
) -> Result<UserRecord, ApiError> {
    let result = sqlx::query(
        r#"
        INSERT INTO users (username, password_hash)
        VALUES ($1, $2)
        RETURNING id, username, password_hash, google_sub
        "#,
    )
    .bind(username)
    .bind(password_hash)
    .fetch_one(pool)
    .await;

    match result {
        Ok(row) => Ok(user_from_row(&row)),
        Err(error) if is_unique_violation(&error, "users_username_unique") => {
            Err(ApiError::UsernameTaken)
        }
        Err(error) => Err(error.into()),
    }
}

pub async fn find_user_by_username(
    pool: &PgPool,
    username: &str,
) -> Result<Option<UserRecord>, sqlx::Error> {
    let row = sqlx::query(
        r#"
        SELECT id, username, password_hash, google_sub
        FROM users
        WHERE username = $1
        "#,
    )
    .bind(username)
    .fetch_optional(pool)
    .await?;

    Ok(row.as_ref().map(user_from_row))
}

/// Finds or creates the account for a verified Google identity.
///
/// If a local account already uses the same email, the Google identity is
/// linked to it instead of creating a duplicate account.
pub async fn upsert_google_user(
    pool: &PgPool,
    google_sub: &str,
    email: Option<&str>,
    base_username: &str,
) -> Result<UserRecord, ApiError> {
    if let Some(row) = sqlx::query(
        r#"
        SELECT id, username, password_hash, google_sub
        FROM users
        WHERE google_sub = $1
        "#,
    )
    .bind(google_sub)
    .fetch_optional(pool)
    .await?
    {
        return Ok(user_from_row(&row));
    }

    if let Some(email) = email
        && let Some(row) = sqlx::query(
            r#"
            SELECT id, username, password_hash, google_sub
            FROM users
            WHERE email = $1
            "#,
        )
        .bind(email)
        .fetch_optional(pool)
        .await?
    {
        let existing_sub: Option<String> = row.get("google_sub");
        if let Some(existing_sub) = existing_sub
            && existing_sub != google_sub
        {
            return Err(ApiError::EmailLinked);
        }

        let id: i64 = row.get("id");
        let updated = sqlx::query(
            r#"
            UPDATE users SET google_sub = $1
            WHERE id = $2
            RETURNING id, username, password_hash, google_sub
            "#,
        )
        .bind(google_sub)
        .bind(id)
        .fetch_one(pool)
        .await?;

        return Ok(user_from_row(&updated));
    }

    for attempt in 0..20 {
        let username = if attempt == 0 {
            base_username.to_owned()
        } else {
            let suffix = format!("-{}", attempt + 1);
            let trimmed: String = base_username.chars().take(32 - suffix.len()).collect();
            format!("{trimmed}{suffix}")
        };

        let result = sqlx::query(
            r#"
            INSERT INTO users (username, email, google_sub)
            VALUES ($1, $2, $3)
            RETURNING id, username, password_hash, google_sub
            "#,
        )
        .bind(&username)
        .bind(email)
        .bind(google_sub)
        .fetch_one(pool)
        .await;

        match result {
            Ok(row) => return Ok(user_from_row(&row)),
            Err(error) if is_unique_violation(&error, "users_username_unique") => continue,
            Err(error) if is_unique_violation(&error, "users_email_unique") => {
                return Err(ApiError::EmailLinked);
            }
            Err(error) => return Err(error.into()),
        }
    }

    Err(ApiError::Internal)
}

fn is_unique_violation(error: &sqlx::Error, constraint: &str) -> bool {
    matches!(
        error,
        sqlx::Error::Database(database_error)
            if database_error.constraint() == Some(constraint)
    )
}
