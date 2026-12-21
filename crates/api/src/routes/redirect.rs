use axum::Json;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use redixer_core::LinkStatus;
use serde::Serialize;
use utoipa::ToSchema;

use crate::cache::{CachedEntry, CachedLink};
use crate::repository;
use crate::routes::link_page;
use crate::state::AppState;

/// Errors produced by the redirect path.
///
/// The redirect is not part of the API contract: it keeps the pre-B1 body
/// shape (`{ "error": "<message>" }`) and never uses the `/api` envelope.
#[derive(Debug)]
pub enum RedirectError {
    /// The code contains NUL, which PostgreSQL text cannot represent.
    InvalidCode,
    NotFound,
    /// The owner paused the link, or it reached its scan limit.
    Unavailable,
    Expired,
    Internal,
}

impl From<sqlx::Error> for RedirectError {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(error = %error, "database error while resolving redirect");
        Self::Internal
    }
}

impl RedirectError {
    /// Visitors scanning a printed QR get a page; other clients keep the JSON.
    fn into_response_for(self, headers: &HeaderMap) -> Response {
        let (status, message, page) = match self {
            Self::InvalidCode => (StatusCode::BAD_REQUEST, "invalid link code", None),
            Self::NotFound => (
                StatusCode::NOT_FOUND,
                "link not found",
                Some(link_page::NOT_FOUND),
            ),
            // The owner's reason is not disclosed.
            Self::Unavailable => (
                StatusCode::GONE,
                "link is not available",
                Some(link_page::GONE),
            ),
            Self::Expired => (StatusCode::GONE, "link has expired", Some(link_page::GONE)),
            Self::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal server error",
                None,
            ),
        };

        let Some(page) = page else {
            return (status, Json(RedirectErrorBody { error: message })).into_response();
        };

        // The body depends on `Accept`, and the link may exist or be available
        // again later, so neither version may be reused by a cache.
        let mut response = if link_page::prefers_html(headers) {
            (status, page.render()).into_response()
        } else {
            (status, Json(RedirectErrorBody { error: message })).into_response()
        };
        let headers = response.headers_mut();
        headers.insert(header::VARY, HeaderValue::from_static("Accept"));
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}

#[derive(Serialize, ToSchema)]
pub(crate) struct RedirectErrorBody {
    error: &'static str,
}

#[utoipa::path(
    get,
    path = "/{code}",
    tags = ["redirect"],
    params(("code" = String, Path, description = "Short code or custom alias")),
    responses(
        (status = 302, description = "Redirect to the stored target URL; Location header is set"),
        (status = 400, description = "Code contains a NUL character", body = RedirectErrorBody),
        (status = 404, description = "Link not found; an HTML page if `Accept` prefers `text/html`", content(
            (RedirectErrorBody = "application/json"),
            (String = "text/html"),
        )),
        (status = 410, description = "Link is paused, has expired or reached its scan limit; an HTML page if `Accept` prefers `text/html`", content(
            (RedirectErrorBody = "application/json"),
            (String = "text/html"),
        )),
        (status = 500, description = "Unexpected failure", body = RedirectErrorBody),
    )
)]
pub async fn redirect(
    State(state): State<AppState>,
    Path(code): Path<String>,
    request: Request,
) -> Response {
    follow(&state, code, request.method())
        .await
        .unwrap_or_else(|error| error.into_response_for(request.headers()))
}

async fn follow(
    state: &AppState,
    code: String,
    method: &Method,
) -> Result<Response, RedirectError> {
    if code.contains('\0') {
        return Err(RedirectError::InvalidCode);
    }

    let target = resolve_target(state, &code).await?;

    if target.status == LinkStatus::Paused {
        metrics::counter!("redixer_redirect_paused_total").increment(1);
        return Err(RedirectError::Unavailable);
    }
    if is_expired(target.expires_at) {
        metrics::counter!("redixer_redirect_expired_total").increment(1);
        return Err(RedirectError::Expired);
    }

    let is_scan = *method != Method::HEAD;
    if let Some(max_scans) = target.max_scans
        && !scan_allowed(state, &code, max_scans, target.known_scans, is_scan).await
    {
        metrics::counter!("redixer_redirect_limit_reached_total").increment(1);
        return Err(RedirectError::Unavailable);
    }

    // Analytic writes stay off the redirect's critical path: a Redis failure
    // here only loses a click event, never the redirect. HEAD does not visit the
    // destination, so it is not a click.
    if is_scan && let Some(clicks) = &state.clicks {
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

/// If Redis cannot answer, the visitor is let through unless PostgreSQL alone
/// already shows that the limit was reached.
async fn scan_allowed(
    state: &AppState,
    code: &str,
    max_scans: i64,
    known_scans: i64,
    consume: bool,
) -> bool {
    if let Some(scans) = &state.scans {
        match scans.scan(code, max_scans, known_scans, consume).await {
            Ok(allowed) => return allowed,
            Err(error) => {
                tracing::warn!(error = %error, code = %code, "scan limit check failed");
            }
        }
    }
    metrics::counter!("redixer_scan_limit_errors_total").increment(1);
    known_scans < max_scans
}

/// Reads the redirect from the cache or PostgreSQL, populating the cache on a
/// miss. Status and expiration are checked by the caller so both paths behave the same.
async fn resolve_target(state: &AppState, code: &str) -> Result<CachedLink, RedirectError> {
    if let Some(cache) = &state.cache {
        match cache.get(code).await {
            Ok(Some(CachedEntry::Link(link))) => {
                metrics::counter!("redixer_redirect_cache_hits_total").increment(1);
                return Ok(link);
            }
            Ok(Some(CachedEntry::Deleted)) => {
                metrics::counter!("redixer_redirect_not_found_total").increment(1);
                return Err(RedirectError::NotFound);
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

    let Some(target) = repository::find_redirect(&state.pool, code).await? else {
        metrics::counter!("redixer_redirect_not_found_total").increment(1);
        return Err(RedirectError::NotFound);
    };

    if let Some(cache) = &state.cache
        && let Err(error) = cache.store(code, &target).await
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

fn redirect_response(target_url: &str, code: &str) -> Result<Response, RedirectError> {
    let location = HeaderValue::from_str(target_url).map_err(|error| {
        tracing::error!(
            error = %error,
            code = %code,
            "stored target is not a valid Location header"
        );
        RedirectError::Internal
    })?;

    let mut response = StatusCode::FOUND.into_response();
    response.headers_mut().insert(header::LOCATION, location);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    Ok(response)
}
