use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use chrono::{DateTime, Utc};
use redixer_core::Config;
use redixer_core::validation::{validate_alias, validate_expiration, validate_target_url};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::CurrentUser;
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiJson, ApiQuery, LinkCode};
use crate::listing::{ListQuery, Listing, StatusFilter};
use crate::repository;
use crate::state::AppState;

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateLinkRequest {
    url: String,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LinkResponse {
    code: String,
    short_url: String,
    /// Absolute URL of the SVG QR endpoint for this short link.
    qr_url: String,
    target_url: String,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    total_clicks: i64,
    last_clicked_at: Option<DateTime<Utc>>,
}

impl LinkResponse {
    fn from_link(link: &redixer_core::Link, config: &Config) -> Self {
        Self {
            code: link.code.clone(),
            short_url: config.short_url(&link.code),
            qr_url: format!(
                "{}/api/links/{}/qr",
                config.public_base_url.trim_end_matches('/'),
                link.code
            ),
            target_url: link.target_url.clone(),
            created_at: link.created_at,
            expires_at: link.expires_at,
            total_clicks: 0,
            last_clicked_at: None,
        }
    }

    fn from_item(item: &repository::LinkListItem, config: &Config) -> Self {
        Self {
            total_clicks: item.total_clicks,
            last_clicked_at: item.last_clicked_at,
            ..Self::from_link(&item.link, config)
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/links",
    tags = ["links"],
    request_body = CreateLinkRequest,
    responses(
        (status = 201, description = "Link created", body = LinkResponse),
        (status = 400, description = "Invalid URL, alias or expiration", body = ErrorBody),
        (status = 401, description = "Authentication required", body = ErrorBody),
        (status = 403, description = "Request sent by a page on another origin", body = ErrorBody),
        (status = 409, description = "Alias already in use", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn create_link(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiJson(payload): ApiJson<CreateLinkRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let target_url = validate_target_url(&payload.url)?;
    let alias = payload.alias.as_deref();
    if let Some(alias) = alias {
        validate_alias(alias)?;
    }
    if let Some(expires_at) = payload.expires_at {
        validate_expiration(expires_at)?;
    }

    let link = repository::create_link(
        &state.pool,
        user.id,
        target_url.as_str(),
        alias,
        payload.expires_at,
    )
    .await?;
    metrics::counter!("redixer_links_created_total").increment(1);

    Ok((
        StatusCode::CREATED,
        Json(LinkResponse::from_link(&link, &state.config)),
    ))
}

#[utoipa::path(
    get,
    path = "/api/links/{code}",
    tags = ["links"],
    params(("code" = String, Path, description = "Short code or custom alias")),
    responses(
        (status = 200, description = "Link detail with QR URL and click counters", body = LinkResponse),
        (status = 400, description = "Code contains a NUL character", body = ErrorBody),
        (status = 401, description = "Authentication required", body = ErrorBody),
        (status = 404, description = "Unknown or foreign link", body = ErrorBody),
        (status = 410, description = "Link has expired", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn get_link(
    State(state): State<AppState>,
    user: CurrentUser,
    LinkCode(code): LinkCode,
) -> Result<Json<LinkResponse>, ApiError> {
    let link = repository::find_link(&state.pool, user.id, &code)
        .await?
        .ok_or(ApiError::NotFound)?;
    let stats = repository::find_stats(&state.pool, &code).await?;

    let mut response = LinkResponse::from_link(&link, &state.config);
    response.total_clicks = stats.total_clicks;
    response.last_clicked_at = stats.last_clicked_at;

    Ok(Json(response))
}

#[utoipa::path(
    delete,
    path = "/api/links/{code}",
    tags = ["links"],
    params(("code" = String, Path, description = "Short code or custom alias")),
    responses(
        (status = 204, description = "Link soft-deleted"),
        (status = 400, description = "Code contains a NUL character", body = ErrorBody),
        (status = 401, description = "Authentication required", body = ErrorBody),
        (status = 403, description = "Request sent by a page on another origin", body = ErrorBody),
        (status = 404, description = "Unknown or foreign link", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn delete_link(
    State(state): State<AppState>,
    user: CurrentUser,
    LinkCode(code): LinkCode,
) -> Result<StatusCode, ApiError> {
    if !repository::soft_delete(&state.pool, user.id, &code).await? {
        return Err(ApiError::NotFound);
    }
    metrics::counter!("redixer_links_deleted_total").increment(1);

    if let Some(cache) = &state.cache
        && let Err(error) = cache.invalidate(&code).await
    {
        // The database is the source of truth; a failed tombstone only means a
        // stale redirect may survive until its TTL expires.
        tracing::warn!(
            error = %error,
            code = %code,
            "failed to invalidate redirect cache after delete"
        );
    }

    Ok(StatusCode::NO_CONTENT)
}

/// One page of links plus the total that matches the filters.
#[derive(Debug, Serialize, ToSchema)]
pub struct LinkListResponse {
    items: Vec<LinkResponse>,
    total: i64,
    limit: i64,
    offset: i64,
}

/// Lists the current user's non-deleted links, newest first.
#[utoipa::path(
    get,
    path = "/api/links",
    tags = ["links"],
    params(
        ("limit" = Option<i64>, Query, description = "Page size, 1-100; defaults to 20", minimum = 1, maximum = 100),
        ("offset" = Option<i64>, Query, description = "Links to skip; defaults to 0", minimum = 0),
        ("q" = Option<String>, Query, description = "Case-insensitive literal search in code and target URL; empty means no filter", max_length = 200),
        ("status" = Option<StatusFilter>, Query, description = "`expired` is derived from `expires_at`"),
    ),
    responses(
        (status = 200, description = "Page of links, newest first", body = LinkListResponse),
        (status = 400, description = "Pagination out of bounds or invalid filter", body = ErrorBody),
        (status = 401, description = "Authentication required", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn list_links(
    State(state): State<AppState>,
    user: CurrentUser,
    ApiQuery(query): ApiQuery<ListQuery>,
) -> Result<Json<LinkListResponse>, ApiError> {
    let listing = Listing::try_from(query)?;
    let page = repository::list_links(&state.pool, user.id, &listing).await?;

    Ok(Json(LinkListResponse {
        items: page
            .items
            .iter()
            .map(|item| LinkResponse::from_item(item, &state.config))
            .collect(),
        total: page.total,
        limit: listing.limit,
        offset: listing.offset,
    }))
}
