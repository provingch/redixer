//! JSON, query and path extractors that reject with the API error envelope.
//!
//! Axum's built-in extractors return plain-text rejections. Wrapping them here
//! keeps every `/api/*` error inside the `{ "error": { ... } }` contract
//! instead of relying on the safety-net middleware.

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
use axum::http::request::Parts;
use serde::{Deserialize, Deserializer};

use crate::error::ApiError;

/// Rejects NUL, which is valid in JSON strings and percent-encoded URLs but
/// not in PostgreSQL text. Text that reaches SQL without a stricter validation
/// must pass through here; otherwise the query fails and becomes a 500.
pub fn reject_nul(field: &str, value: &str) -> Result<(), ApiError> {
    if value.contains('\0') {
        return Err(ApiError::BadRequest(format!(
            "{field} must not contain NUL characters"
        )));
    }
    Ok(())
}

/// Tells a missing field from `null`, for partial updates. With
/// `#[serde(default, deserialize_with = "present")]`, a missing field is `None`
/// and `null` is whatever `T` makes of it: `Some(None)` for an option, an error
/// for a type that cannot be cleared.
pub fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// `Json<T>` with an [`ApiError`] rejection.
pub struct ApiJson<T>(pub T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    Json<T>: FromRequest<S, Rejection = JsonRejection>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiError::InvalidRequest(rejection.body_text())),
        }
    }
}

/// `Query<T>` with an [`ApiError`] rejection.
pub struct ApiQuery<T>(pub T);

impl<T, S> FromRequestParts<S> for ApiQuery<T>
where
    Query<T>: FromRequestParts<S, Rejection = QueryRejection>,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Query::<T>::from_request_parts(parts, state).await {
            Ok(Query(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiError::InvalidRequest(rejection.body_text())),
        }
    }
}

/// The `{code}` path segment of `/api/links/{code}` and its sub-resources.
///
/// It only guarantees that the code is safe to look up. A code that no link
/// can have is still a 404, decided by the handler.
pub struct LinkCode(pub String);

impl<S> FromRequestParts<S> for LinkCode
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let Path(code) = Path::<String>::from_request_parts(parts, state)
            .await
            .map_err(|rejection| ApiError::InvalidRequest(rejection.body_text()))?;
        reject_nul("code", &code)?;
        Ok(Self(code))
    }
}
