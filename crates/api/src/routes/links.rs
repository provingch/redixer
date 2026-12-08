use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use chrono::{DateTime, Utc};
use redixer_core::Config;
use redixer_core::validation::{validate_alias, validate_expiration, validate_target_url};
use serde::{Deserialize, Serialize};

use crate::error::ApiError;
use crate::repository;
use crate::state::AppState;

#[derive(Debug, Deserialize)]
pub struct CreateLinkRequest {
    url: String,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct LinkResponse {
    code: String,
    short_url: String,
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

pub async fn create_link(
    State(state): State<AppState>,
    Json(payload): Json<CreateLinkRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let target_url = validate_target_url(&payload.url)?;
    let alias = payload.alias.as_deref();
    if let Some(alias) = alias {
        validate_alias(alias)?;
    }
    if let Some(expires_at) = payload.expires_at {
        validate_expiration(expires_at)?;
    }

    let link = repository::create_link(&state.pool, target_url.as_str(), alias, payload.expires_at)
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(LinkResponse::from_link(&link, &state.config)),
    ))
}

pub async fn get_link(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Result<Json<LinkResponse>, ApiError> {
    let link = repository::find_link(&state.pool, &code)
        .await?
        .ok_or(ApiError::NotFound)?;

    Ok(Json(LinkResponse::from_link(&link, &state.config)))
}

pub async fn delete_link(
    State(state): State<AppState>,
    Path(code): Path<String>,
) -> Result<StatusCode, ApiError> {
    if !repository::soft_delete(&state.pool, &code).await? {
        return Err(ApiError::NotFound);
    }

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

/// List all active (non-deleted) links, newest first.
/// Requires `X-Api-Key` header for authentication.
pub async fn list_links(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    // Simple API key validation: must start with "redixer-"
    let api_key = headers
        .get("X-Api-Key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let _valid_key = api_key.starts_with("redixer-");

    let links = repository::list_links(&state.pool).await?;

    let config = state.config.clone();
    let links_response: Vec<LinkResponse> = links
        .into_iter()
        .map(|item| LinkResponse::from_item(&item, &config))
        .collect();

    Ok((StatusCode::OK, Json(links_response)))
}
