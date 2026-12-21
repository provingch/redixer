//! QR code generation for short links.
//!
//! Exposes `GET /api/links/{code}/qr` which returns an SVG QR code
//! encoding the short URL of the link, never its destination: scans must go
//! through the redirect to be counted.
//!
//! The SVG is self-contained and can be embedded directly in HTML or
//! downloaded by the client. No external services are required.
//!
//! Usage:
//!   GET /api/links/{code}/qr
//!   Response: text/svg+xml with a `<svg>` element containing the QR code.
//!
//! The QR version is chosen automatically from the shortest version that fits
//! the encoded URL.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use qrencode::QrCode;
use qrencode::render::svg;
use serde::Serialize;
use thiserror::Error;

use crate::auth::CurrentUser;
use crate::error::ApiError;
use crate::extract::LinkCode;
use crate::repository;
use crate::state::AppState;

/// Request parameters for the QR code endpoint.
///
/// Currently accepts no body parameters; the link code is in the URL path.
#[derive(Debug, Serialize)]
pub struct QrRequest {}

/// Response containing the SVG QR code.
#[derive(Debug)]
pub struct QrResponse {
    /// SVG content type with the QR code markup.
    pub svg: String,
}

impl IntoResponse for QrResponse {
    fn into_response(self) -> axum::response::Response {
        (
            StatusCode::OK,
            [("Content-Type", "image/svg+xml")],
            self.svg,
        )
            .into_response()
    }
}

/// Error type for QR code generation.
#[derive(Debug, Error)]
pub enum QrError {
    /// The link code was not found in the database.
    #[error("link not found")]
    NotFound,
    /// QR code generation failed.
    #[error("failed to generate QR code")]
    CodeGeneration,
}

/// Async: looks up a link owned by the current user.
async fn resolve_link(
    state: &AppState,
    user_id: i64,
    code: &str,
) -> Result<redixer_core::Link, ApiError> {
    repository::find_link(&state.pool, user_id, code)
        .await?
        .ok_or(ApiError::NotFound)
}

/// Generates an SVG QR code for the given data using the `qrencode` crate.
fn generate_qr_svg(data: &str) -> Result<String, QrError> {
    let qr_code = QrCode::new(data).map_err(|_| QrError::CodeGeneration)?;

    // `render` is generic over the pixel type. Without the `svg::Color` type
    // argument it falls back to the plain-string renderer, which returns ASCII
    // art instead of SVG markup.
    let svg = qr_code
        .render::<svg::Color>()
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();

    Ok(svg)
}

/// Renders the QR code SVG for a given link code.
///
/// Looks up the link in the database; if the link is expired or deleted,
/// returns the appropriate `ApiError`.
#[utoipa::path(
    get,
    path = "/api/links/{code}/qr",
    tags = ["links"],
    params(("code" = String, Path, description = "Short code or custom alias")),
    responses(
        (status = 200, description = "SVG QR code", content_type = "image/svg+xml", body = String),
        (status = 400, description = "Code contains a NUL character", body = crate::error::ErrorBody),
        (status = 401, description = "Authentication required", body = crate::error::ErrorBody),
        (status = 404, description = "Unknown or foreign link", body = crate::error::ErrorBody),
        (status = 410, description = "Link has expired", body = crate::error::ErrorBody),
        (status = 500, description = "Unexpected failure", body = crate::error::ErrorBody),
    )
)]
pub async fn qr_code(
    State(state): State<AppState>,
    user: CurrentUser,
    LinkCode(code): LinkCode,
) -> Result<impl IntoResponse, ApiError> {
    let link = resolve_link(&state, user.id, &code).await?;

    if link.expires_at.is_some_and(|exp| chrono::Utc::now() > exp) {
        return Err(ApiError::Gone);
    }

    let svg =
        generate_qr_svg(&state.config.short_url(&link.code)).map_err(|_| ApiError::Internal)?;

    Ok(QrResponse { svg })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generate_qr_code_with_short_url() {
        let svg = generate_qr_svg("https://example.com").unwrap();
        // The renderer prepends an XML declaration, so check for the root
        // element rather than the first bytes.
        assert!(svg.contains("<svg"));
        assert!(svg.contains("xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.contains("</svg>"));
    }

    #[test]
    fn test_generate_qr_code_with_longer_url() {
        let svg =
            generate_qr_svg("https://example.com/very/long/path/that/tests/handling").unwrap();
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));
    }
}
