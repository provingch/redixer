use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;

use crate::error::ApiError;
use crate::repository;
use crate::state::AppState;

pub async fn redirect(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Result<Response, ApiError> {
    let target = repository::find_redirect(&state.pool, &code)
        .await?
        .ok_or(ApiError::NotFound)?;

    if let Some(expires_at) = target.expires_at
        && expires_at <= Utc::now()
    {
        return Err(ApiError::Gone);
    }

    let location = HeaderValue::from_str(&target.target_url).map_err(|error| {
        tracing::error!(
            error = %error,
            code = %code,
            "stored target is not a valid Location header"
        );
        ApiError::Internal
    })?;

    let mut response = StatusCode::FOUND.into_response();
    response.headers_mut().insert(header::LOCATION, location);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    Ok(response)
}
