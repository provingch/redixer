//! Public description of what this deployment supports.
//!
//! The handler only reads configuration: it never touches PostgreSQL or Redis,
//! so a read-only probe is inexpensive and works during an incident.

use axum::Json;
use axum::extract::State;
use redixer_core::short_code::{MAX_ALIAS_LEN, MIN_ALIAS_LEN};
use redixer_core::validation::{MAX_NAME_LENGTH, MAX_SCAN_LIMIT, MAX_URL_LENGTH};
use serde::Serialize;
use utoipa::ToSchema;

use crate::listing::{DEFAULT_LIMIT, MAX_LIMIT, MAX_SEARCH_LENGTH};
use crate::routes::stats::{DEFAULT_DAYS, MAX_DAYS};
use crate::state::AppState;

#[utoipa::path(
    get,
    path = "/api/capabilities",
    tags = ["meta"],
    responses(
        (status = 200, description = "Runtime features and limits", body = CapabilitiesResponse),
        (status = 500, description = "Unexpected failure", body = crate::error::ErrorBody),
    )
)]
pub async fn capabilities(State(state): State<AppState>) -> Json<CapabilitiesResponse> {
    Json(CapabilitiesResponse {
        public_base_url: state.config.public_base_url.clone(),
        features: Features {
            password_login: true,
            google_login: state.config.google_oauth_enabled(),
            link_create: true,
            alias: true,
            expiry_date: true,
            soft_delete: true,
            stats_daily: true,
            list_query: true,
            dynamic_qr: true,
            link_name: true,
            link_status: true,
            scan_limit: true,
            rich_analytics: false,
            public_stats: false,
            tags: false,
            csv_import: false,
            smart_routing: false,
            abuse_reporting: false,
        },
        limits: Limits {
            url_max_length: MAX_URL_LENGTH,
            alias_min_length: MIN_ALIAS_LEN,
            alias_max_length: MAX_ALIAS_LEN,
            name_max_length: MAX_NAME_LENGTH,
            max_scans_max: MAX_SCAN_LIMIT,
            stats_default_days: DEFAULT_DAYS,
            stats_max_days: MAX_DAYS,
            list_default_limit: DEFAULT_LIMIT,
            list_max_limit: MAX_LIMIT,
            search_max_length: MAX_SEARCH_LENGTH,
        },
    })
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CapabilitiesResponse {
    /// Base used for generated short URLs and QR payloads.
    pub public_base_url: String,
    pub features: Features,
    pub limits: Limits,
}

/// A flag is `true` only when the behaviour is implemented and covered by
/// tests. Planned features stay `false`.
#[derive(Debug, Serialize, ToSchema)]
pub struct Features {
    pub password_login: bool,
    /// Runtime value: `false` unless Google OAuth is fully configured.
    pub google_login: bool,
    pub link_create: bool,
    pub alias: bool,
    pub expiry_date: bool,
    pub soft_delete: bool,
    pub stats_daily: bool,
    /// `GET /api/links` is paginated and accepts `q` and `status`.
    pub list_query: bool,
    pub dynamic_qr: bool,
    pub link_name: bool,
    pub link_status: bool,
    pub scan_limit: bool,
    pub rich_analytics: bool,
    pub public_stats: bool,
    pub tags: bool,
    pub csv_import: bool,
    pub smart_routing: bool,
    pub abuse_reporting: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Limits {
    pub url_max_length: usize,
    pub alias_min_length: usize,
    pub alias_max_length: usize,
    /// In characters.
    pub name_max_length: usize,
    /// Highest accepted `max_scans`.
    pub max_scans_max: i64,
    pub stats_default_days: u32,
    pub stats_max_days: u32,
    pub list_default_limit: i64,
    pub list_max_limit: i64,
    /// Maximum length of `q`, in characters.
    pub search_max_length: usize,
}
