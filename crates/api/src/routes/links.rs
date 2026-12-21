use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use chrono::{DateTime, Utc};
use redixer_core::validation::{
    validate_alias, validate_expiration, validate_max_scans, validate_name, validate_target_url,
};
use redixer_core::{Config, LinkStatus};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::CurrentUser;
use crate::cache::{CacheError, CachedLink};
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiJson, ApiQuery, LinkCode, present};
use crate::listing::{ListQuery, Listing, StatusFilter};
use crate::repository::{self, LinkChanges};
use crate::state::AppState;

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateLinkRequest {
    url: String,
    #[serde(default)]
    alias: Option<String>,
    /// Display name, 1 to 100 characters. Only the owner sees it.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
    /// Scans allowed before the link answers 410, 1 to 1000000000.
    #[serde(default)]
    max_scans: Option<i64>,
}

/// Fields to change. A missing field keeps its value; `null` clears `name`,
/// `expires_at` or `max_scans`. The code can never change, because it may be printed.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateLinkRequest {
    /// New destination, with the same rules as on creation.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = String, required = false)]
    url: Option<String>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    name: Option<Option<String>>,
    /// `active` or `paused`.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = String, required = false)]
    status: Option<LinkStatus>,
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<DateTime<Utc>>)]
    expires_at: Option<Option<DateTime<Utc>>>,
    /// Counts every scan since the link was created, not since the edit.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i64>)]
    max_scans: Option<Option<i64>>,
}

impl TryFrom<UpdateLinkRequest> for LinkChanges {
    type Error = ApiError;

    fn try_from(request: UpdateLinkRequest) -> Result<Self, Self::Error> {
        let UpdateLinkRequest {
            url,
            name,
            status,
            expires_at,
            max_scans,
        } = request;
        if url.is_none()
            && name.is_none()
            && status.is_none()
            && expires_at.is_none()
            && max_scans.is_none()
        {
            return Err(ApiError::BadRequest(
                "at least one of url, name, status, expires_at or max_scans is required".to_owned(),
            ));
        }

        if let Some(Some(expires_at)) = expires_at {
            validate_expiration(expires_at)?;
        }
        if let Some(Some(max_scans)) = max_scans {
            validate_max_scans(max_scans)?;
        }
        Ok(Self {
            target_url: url
                .map(|url| validate_target_url(&url).map(String::from))
                .transpose()?,
            name: match name {
                Some(Some(name)) => Some(Some(validate_name(&name)?.to_owned())),
                other => other,
            },
            status,
            expires_at,
            max_scans,
        })
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LinkResponse {
    code: String,
    short_url: String,
    /// Absolute URL of the SVG QR endpoint for this short link.
    qr_url: String,
    target_url: String,
    name: Option<String>,
    /// `active` or `paused`, as chosen by the owner. Expiry is not a status here:
    /// compare `expires_at`.
    #[schema(value_type = String)]
    status: LinkStatus,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    max_scans: Option<i64>,
    /// Whether `total_clicks` reached `max_scans`. Approximate: `total_clicks`
    /// is updated with a delay, so the link can stop a little earlier.
    limit_reached: bool,
    total_clicks: i64,
    last_clicked_at: Option<DateTime<Utc>>,
}

impl LinkResponse {
    fn new(
        link: &redixer_core::Link,
        total_clicks: i64,
        last_clicked_at: Option<DateTime<Utc>>,
        config: &Config,
    ) -> Self {
        Self {
            code: link.code.clone(),
            short_url: config.short_url(&link.code),
            qr_url: format!(
                "{}/api/links/{}/qr",
                config.public_base_url.trim_end_matches('/'),
                link.code
            ),
            target_url: link.target_url.clone(),
            name: link.name.clone(),
            status: link.status,
            created_at: link.created_at,
            updated_at: link.updated_at,
            expires_at: link.expires_at,
            max_scans: link.max_scans,
            limit_reached: link.max_scans.is_some_and(|max| total_clicks >= max),
            total_clicks,
            last_clicked_at,
        }
    }

    fn from_item(item: &repository::LinkListItem, config: &Config) -> Self {
        Self::new(&item.link, item.total_clicks, item.last_clicked_at, config)
    }
}

#[utoipa::path(
    post,
    path = "/api/links",
    tags = ["links"],
    request_body = CreateLinkRequest,
    responses(
        (status = 201, description = "Link created", body = LinkResponse),
        (status = 400, description = "Invalid URL, alias, name, expiration or scan limit", body = ErrorBody),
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
    let name = payload.name.as_deref().map(validate_name).transpose()?;
    if let Some(expires_at) = payload.expires_at {
        validate_expiration(expires_at)?;
    }
    if let Some(max_scans) = payload.max_scans {
        validate_max_scans(max_scans)?;
    }

    let link = repository::create_link(
        &state.pool,
        user.id,
        target_url.as_str(),
        alias,
        name,
        payload.expires_at,
        payload.max_scans,
    )
    .await?;
    metrics::counter!("redixer_links_created_total").increment(1);

    Ok((
        StatusCode::CREATED,
        Json(LinkResponse::new(&link, 0, None, &state.config)),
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

    Ok(Json(LinkResponse::new(
        &link,
        stats.total_clicks,
        stats.last_clicked_at,
        &state.config,
    )))
}

/// Changes a link without changing its code, so printed QR codes keep working.
#[utoipa::path(
    patch,
    path = "/api/links/{code}",
    tags = ["links"],
    params(("code" = String, Path, description = "Short code or custom alias")),
    request_body = UpdateLinkRequest,
    responses(
        (status = 200, description = "Updated link", body = LinkResponse),
        (status = 400, description = "Empty or invalid change", body = ErrorBody),
        (status = 401, description = "Authentication required", body = ErrorBody),
        (status = 403, description = "Request sent by a page on another origin", body = ErrorBody),
        (status = 404, description = "Unknown or foreign link", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn update_link(
    State(state): State<AppState>,
    user: CurrentUser,
    LinkCode(code): LinkCode,
    ApiJson(payload): ApiJson<UpdateLinkRequest>,
) -> Result<Json<LinkResponse>, ApiError> {
    let changes = LinkChanges::try_from(payload)?;

    let item = finish({
        let state = state.clone();
        async move {
            let item = repository::update_link(&state.pool, user.id, &code, &changes).await?;
            if let (Some(item), Some(cache)) = (&item, &state.cache) {
                let entry = CachedLink::new(&item.link, item.total_clicks);
                report_cache_write("update", &code, cache.store(&code, &entry).await);
            }
            Ok(item)
        }
    })
    .await?
    .ok_or(ApiError::NotFound)?;
    metrics::counter!("redixer_links_updated_total").increment(1);

    Ok(Json(LinkResponse::from_item(&item, &state.config)))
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
    let deleted = finish(async move {
        let deleted = repository::soft_delete(&state.pool, user.id, &code).await?;
        if deleted && let Some(cache) = &state.cache {
            report_cache_write("delete", &code, cache.invalidate(&code).await);
        }
        if deleted
            && let Some(scans) = &state.scans
            && let Err(error) = scans.forget(&code).await
        {
            // Harmless: the code is never reused.
            tracing::warn!(error = %error, code = %code, "failed to remove the scan counter");
        }
        Ok(deleted)
    })
    .await?;
    if !deleted {
        return Err(ApiError::NotFound);
    }
    metrics::counter!("redixer_links_deleted_total").increment(1);

    Ok(StatusCode::NO_CONTENT)
}

/// Runs a write to the end even if the client disconnects. Otherwise the
/// request could be dropped between the database and the cache, leaving the
/// previous redirect cached.
async fn finish<T: Send + 'static>(
    write: impl Future<Output = Result<T, sqlx::Error>> + Send + 'static,
) -> Result<T, ApiError> {
    match tokio::spawn(write).await {
        Ok(result) => Ok(result?),
        Err(error) => {
            tracing::error!(error = %error, "link write task failed");
            Err(ApiError::Internal)
        }
    }
}

/// The database is the source of truth and already has the change, so a failed
/// cache write does not fail the request. The previous redirect may survive
/// until its TTL expires.
fn report_cache_write(operation: &'static str, code: &str, result: Result<(), CacheError>) {
    if let Err(error) = result {
        metrics::counter!("redixer_cache_write_errors_total", "operation" => operation)
            .increment(1);
        tracing::warn!(
            error = %error,
            code = %code,
            operation,
            "failed to update the redirect cache; the previous redirect may survive until its TTL"
        );
    }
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
        ("status" = Option<StatusFilter>, Query, description = "Exactly one applies to each link; `expired` is derived from `expires_at` and takes precedence"),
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
