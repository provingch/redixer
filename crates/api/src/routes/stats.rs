use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, State};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::repository;
use crate::state::AppState;

pub(crate) const DEFAULT_DAYS: u32 = 7;
pub(crate) const MAX_DAYS: u32 = 90;

#[derive(Debug, Deserialize)]
pub struct StatsQuery {
    days: Option<u32>,
}

#[derive(Debug, Serialize)]
pub struct DailyClicksResponse {
    date: NaiveDate,
    clicks: i64,
}

#[derive(Debug, Serialize)]
pub struct StatsResponse {
    code: String,
    total_clicks: i64,
    last_clicked_at: Option<DateTime<Utc>>,
    days: u32,
    window_clicks: i64,
    daily: Vec<DailyClicksResponse>,
}

pub async fn link_stats(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(code): Path<String>,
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
