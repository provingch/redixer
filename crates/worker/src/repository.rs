use chrono::{DateTime, Utc};
use sqlx::PgPool;

/// Applies a batch of click events atomically.
///
/// `event_id` is the Redis Stream ID and the primary key of `click_events`.
/// Duplicate deliveries are ignored by `ON CONFLICT`, so a worker crash between
/// the database commit and `XACK` cannot double count clicks.
///
/// The data-modifying CTEs let PostgreSQL insert the raw events, update the
/// all-time counters, and update the daily counters in one statement and one
/// transaction. Only newly inserted events feed the aggregates.
pub async fn aggregate_clicks(
    pool: &PgPool,
    event_ids: &[String],
    codes: &[String],
    clicked_at: &[DateTime<Utc>],
) -> Result<i64, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        WITH new_events AS (
            INSERT INTO click_events (event_id, code, clicked_at)
            SELECT * FROM unnest($1::TEXT[], $2::TEXT[], $3::TIMESTAMPTZ[])
            ON CONFLICT (event_id) DO NOTHING
            RETURNING code, clicked_at
        ),
        updated_totals AS (
            INSERT INTO link_stats (code, total_clicks, last_clicked_at)
            SELECT code, count(*), max(clicked_at)
            FROM new_events
            GROUP BY code
            ON CONFLICT (code) DO UPDATE
            SET total_clicks = link_stats.total_clicks + EXCLUDED.total_clicks,
                last_clicked_at = GREATEST(link_stats.last_clicked_at, EXCLUDED.last_clicked_at)
            RETURNING 1
        ),
        updated_daily AS (
            INSERT INTO link_daily_stats (code, day, clicks)
            SELECT code, (clicked_at AT TIME ZONE 'UTC')::DATE, count(*)
            FROM new_events
            GROUP BY code, (clicked_at AT TIME ZONE 'UTC')::DATE
            ON CONFLICT (code, day) DO UPDATE
            SET clicks = link_daily_stats.clicks + EXCLUDED.clicks
            RETURNING 1
        )
        SELECT count(*) AS "processed!" FROM new_events
        "#,
        event_ids,
        codes,
        clicked_at,
    )
    .fetch_one(pool)
    .await?;

    Ok(row.processed)
}
