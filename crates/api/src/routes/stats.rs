use std::collections::HashMap;

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::CurrentUser;
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiQuery, LinkCode};
use crate::repository;
use crate::state::AppState;

pub(crate) const DEFAULT_DAYS: u32 = 7;
pub(crate) const MAX_DAYS: u32 = 90;

#[derive(Debug, Deserialize, ToSchema)]
pub struct StatsQuery {
    days: Option<u32>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DailyClicksResponse {
    date: NaiveDate,
    clicks: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct StatsResponse {
    code: String,
    total_clicks: i64,
    last_clicked_at: Option<DateTime<Utc>>,
    days: u32,
    window_clicks: i64,
    daily: Vec<DailyClicksResponse>,
}

#[utoipa::path(
    get,
    path = "/api/links/{code}/stats",
    tags = ["analytics"],
    params(
        ("code" = String, Path, description = "Short code or custom alias"),
        ("days" = Option<u32>, Query, description = "Window length, 1-90; defaults to 7"),
    ),
    responses(
        (status = 200, description = "Daily click series for the requested window", body = StatsResponse),
        (status = 400, description = "Invalid window, or code with a NUL character", body = ErrorBody),
        (status = 401, description = "Authentication required", body = ErrorBody),
        (status = 404, description = "Unknown or foreign link", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn link_stats(
    State(state): State<AppState>,
    user: CurrentUser,
    LinkCode(code): LinkCode,
    ApiQuery(query): ApiQuery<StatsQuery>,
) -> Result<Json<StatsResponse>, ApiError> {
    let days = query.days.unwrap_or(DEFAULT_DAYS);
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(ApiError::BadRequest(format!(
            "days must be between 1 and {MAX_DAYS}"
        )));
    }

    // Deleted, unknown, and other users' links are indistinguishable here.
    repository::find_link(&state.pool, user.id, &code)
        .await?
        .ok_or(ApiError::NotFound)?;

    let today = Utc::now().date_naive();
    let start = today - Duration::days(i64::from(days) - 1);

    let totals = repository::find_stats(&state.pool, &code).await?;
    let rows = repository::daily_clicks(&state.pool, &code, start, today).await?;

    // Fill days without clicks so clients get a fixed-length series.
    let counts: HashMap<NaiveDate, i64> =
        rows.into_iter().map(|row| (row.day, row.clicks)).collect();

    let mut daily = Vec::with_capacity(days as usize);
    let mut window_clicks = 0_i64;
    for offset in 0..days {
        let date = start + Duration::days(i64::from(offset));
        let clicks = counts.get(&date).copied().unwrap_or(0);
        window_clicks += clicks;
        daily.push(DailyClicksResponse { date, clicks });
    }

    Ok(Json(StatsResponse {
        code,
        total_clicks: totals.total_clicks,
        last_clicked_at: totals.last_clicked_at,
        days,
        window_clicks,
        daily,
    }))
}
