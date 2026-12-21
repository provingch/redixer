//! Machine-readable API contract served at `GET /api/openapi.json`.
//!
//! The document is generated from the annotated handlers. Operational routes
//! (`/metrics`, `/`, `/favicon.ico`) are deliberately absent: they are not part
//! of the client-facing API.

use axum::Json;
use utoipa::OpenApi;

/// Generated OpenAPI document for every registered client-facing route.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Redixer API",
        version = "1.0.0",
        description = "Dynamic QR links, scan analytics and account management."
    ),
    paths(
        crate::routes::health::health,
        crate::routes::redirect::redirect,
        crate::routes::account::register,
        crate::routes::account::login,
        crate::routes::account::logout,
        crate::routes::account::me,
        crate::routes::account::legacy_me,
        crate::routes::account::google_start,
        crate::routes::account::google_callback,
        crate::routes::capabilities::capabilities,
        crate::routes::links::create_link,
        crate::routes::links::list_links,
        crate::routes::links::get_link,
        crate::routes::links::update_link,
        crate::routes::links::delete_link,
        crate::routes::stats::link_stats,
        crate::routes::qr::qr_code,
        crate::openapi::openapi,
    ),
    components(schemas(
        crate::error::ErrorBody,
        crate::error::ErrorDetail,
        crate::listing::StatusFilter,
        crate::routes::account::CredentialsRequest,
        crate::routes::account::UserResponse,
        crate::routes::capabilities::CapabilitiesResponse,
        crate::routes::capabilities::Features,
        crate::routes::capabilities::Limits,
        crate::routes::health::HealthResponse,
        crate::routes::links::CreateLinkRequest,
        crate::routes::links::UpdateLinkRequest,
        crate::routes::links::LinkListResponse,
        crate::routes::links::LinkResponse,
        crate::routes::redirect::RedirectErrorBody,
        crate::routes::stats::DailyClicksResponse,
        crate::routes::stats::StatsResponse,
    )),
    tags(
        (name = "account", description = "Local sessions and Google sign-in"),
        (name = "links", description = "Short link management and QR codes"),
        (name = "analytics", description = "Scan counters and daily series"),
        (name = "meta", description = "Health and capability discovery"),
        (name = "redirect", description = "Public short-link redirect"),
    )
)]
pub struct ApiDoc;

/// Serves the generated contract. There is no Swagger UI route.
#[utoipa::path(
    get,
    path = "/api/openapi.json",
    tags = ["meta"],
    responses(
        (status = 200, description = "OpenAPI 3 document", body = serde_json::Value),
    )
)]
pub async fn openapi() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}
