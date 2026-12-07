use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;

use crate::cache::CachedEntry;
use crate::error::ApiError;
use crate::repository::{self, RedirectTarget};
use crate::state::AppState;

pub async fn redirect(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Result<Response, ApiError> {
    let target = resolve_target(&state, &code).await?;

    if is_expired(target.expires_at) {
        metrics::counter!("redixer_redirect_expired_total").increment(1);
        return Err(ApiError::Gone);
    }

    // Analytic writes stay off the redirect's critical path: a Redis failure
    // here only loses a click event, never the redirect.
    if let Some(clicks) = &state.clicks {
        match clicks.publish(&code).await {
            Ok(()) => metrics::counter!("redixer_click_events_published_total").increment(1),
            Err(error) => {
                metrics::counter!("redixer_click_publish_errors_total").increment(1);
                tracing::warn!(
                    error = %error,
                    code = %code,
                    "failed to publish click event"
                );
            }
        }
    }

    redirect_response(&target.target_url, &code)
}

/// Reads the redirect from the cache or PostgreSQL, populating the cache on a
/// miss. Expiration is checked by the caller so both paths behave the same.
async fn resolve_target(state: &AppState, code: &str) -> Result<RedirectTarget, ApiError> {
    if let Some(cache) = &state.cache {
        match cache.get(code).await {
            Ok(Some(CachedEntry::Link {
                target_url,
                expires_at,
            })) => {
                metrics::counter!("redixer_redirect_cache_hits_total").increment(1);
                return Ok(RedirectTarget {
                    target_url,
                    expires_at,
                });
            }
            Ok(Some(CachedEntry::Deleted)) => {
                metrics::counter!("redixer_redirect_not_found_total").increment(1);
                return Err(ApiError::NotFound);
            }
            Ok(None) => {
                metrics::counter!("redixer_redirect_cache_misses_total").increment(1);
            }
            Err(error) => {
                metrics::counter!("redixer_redirect_cache_errors_total").increment(1);
                tracing::warn!(
                    error = %error,
                    code = %code,
                    "redirect cache read failed; falling back to postgres"
                );
            }
        }
    }

    let target = match repository::find_redirect(&state.pool, code).await? {
        Some(target) => target,
        None => {
            metrics::counter!("redixer_redirect_not_found_total").increment(1);
            return Err(ApiError::NotFound);
        }
    };

    if let Some(cache) = &state.cache
        && let Err(error) = cache.set(code, &target.target_url, target.expires_at).await
    {
        // The redirect already has everything it needs; a cache failure only
        // costs the next request another database read.
        tracing::warn!(
            error = %error,
            code = %code,
            "failed to populate redirect cache"
        );
    }

    Ok(target)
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
