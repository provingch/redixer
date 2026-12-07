use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;

use crate::cache::CachedEntry;
use crate::error::ApiError;
use crate::repository;
use crate::state::AppState;

pub async fn redirect(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Result<Response, ApiError> {
    if let Some(cache) = &state.cache {
        match cache.get(&code).await {
            Ok(Some(CachedEntry::Link {
                target_url,
                expires_at,
            })) => {
                if is_expired(expires_at) {
                    return Err(ApiError::Gone);
                }
                return redirect_response(&target_url, &code);
            }
            Ok(Some(CachedEntry::Deleted)) => return Err(ApiError::NotFound),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    code = %code,
                    "redirect cache read failed; falling back to postgres"
                );
            }
        }
    }

    let target = repository::find_redirect(&state.pool, &code)
        .await?
        .ok_or(ApiError::NotFound)?;

    if is_expired(target.expires_at) {
        return Err(ApiError::Gone);
    }

    if let Some(cache) = &state.cache
        && let Err(error) = cache
            .set(&code, &target.target_url, target.expires_at)
            .await
    {
        // The redirect already has everything it needs; a cache failure only
        // costs the next request another database read.
        tracing::warn!(
            error = %error,
            code = %code,
            "failed to populate redirect cache"
        );
    }

    redirect_response(&target.target_url, &code)
}

fn is_expired(expires_at: Option<chrono::DateTime<Utc>>) -> bool {
    expires_at.is_some_and(|expires_at| expires_at <= Utc::now())
}

fn redirect_response(target_url: &str, code: &str) -> Result<Response, ApiError> {
    let location = HeaderValue::from_str(target_url).map_err(|error| {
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
