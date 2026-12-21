use axum::Json;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use redixer_core::ValidationError;
use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;
use utoipa::ToSchema;

use crate::request_id;

/// Every error returned by the HTTP API.
///
/// Handlers use `?` on these variants and the `IntoResponse` implementation
/// renders the stable `{ "error": { "code", "message", "details" } }` envelope.
#[derive(Debug, Error)]
pub enum ApiError {
    #[error(transparent)]
    Validation(#[from] ValidationError),
    #[error("link not found")]
    NotFound,
    #[error("resource not found")]
    RouteNotFound,
    #[error("{0}")]
    BadRequest(String),
    #[error("alias is already in use")]
    AliasTaken,
    #[error("username is already taken")]
    UsernameTaken,
    #[error("email is already linked to another account")]
    EmailLinked,
    #[error("link has expired")]
    Gone,
    #[error("rate limit exceeded")]
    RateLimited { retry_after_seconds: u64 },
    #[error("cross-origin request rejected")]
    CrossOrigin,
    #[error("authentication required")]
    Unauthorized,
    #[error("invalid username or password")]
    InvalidCredentials,
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("{0}")]
    InvalidPagination(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("internal server error")]
    Internal,
}

impl ApiError {
    fn status(&self) -> StatusCode {
        match self {
            Self::Validation(_)
            | Self::BadRequest(_)
            | Self::InvalidRequest(_)
            | Self::InvalidPagination(_) => StatusCode::BAD_REQUEST,
            Self::NotFound | Self::RouteNotFound => StatusCode::NOT_FOUND,
            Self::AliasTaken | Self::UsernameTaken | Self::EmailLinked => StatusCode::CONFLICT,
            Self::Gone => StatusCode::GONE,
            Self::CrossOrigin => StatusCode::FORBIDDEN,
            Self::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::Unauthorized | Self::InvalidCredentials => StatusCode::UNAUTHORIZED,
            Self::Database(_) | Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Stable machine-readable code. Renaming one of these is a breaking change.
    fn code(&self) -> &'static str {
        match self {
            Self::Validation(error) => match error {
                ValidationError::EmptyUrl => "url_required",
                ValidationError::UrlTooLong => "url_too_long",
                ValidationError::InvalidUrl => "invalid_url",
                ValidationError::InvalidScheme => "invalid_url_scheme",
                ValidationError::CredentialsNotAllowed => "url_credentials_not_allowed",
                ValidationError::MissingHost => "url_missing_host",
                ValidationError::BlockedHost => "blocked_host",
                ValidationError::InvalidAliasLength => "invalid_alias_length",
                ValidationError::InvalidAliasCharacters => "invalid_alias_characters",
                ValidationError::ReservedAlias(_) => "reserved_alias",
                ValidationError::ExpirationInPast => "expiration_in_past",
            },
            Self::BadRequest(_) | Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidPagination(_) => "invalid_pagination",
            Self::NotFound | Self::RouteNotFound => "not_found",
            Self::AliasTaken => "alias_taken",
            Self::UsernameTaken => "username_taken",
            Self::EmailLinked => "email_linked",
            Self::Gone => "link_expired",
            Self::CrossOrigin => "cross_origin_request",
            Self::RateLimited { .. } => "rate_limited",
            Self::Unauthorized => "unauthorized",
            Self::InvalidCredentials => "invalid_credentials",
            Self::Database(_) | Self::Internal => "internal_error",
        }
    }

    /// Client-facing message. Internal database details never reach the client.
    fn message(&self) -> String {
        match self {
            Self::Validation(error) => error.to_string(),
            Self::BadRequest(message)
            | Self::InvalidRequest(message)
            | Self::InvalidPagination(message) => message.clone(),
            Self::NotFound => "link not found".to_owned(),
            Self::RouteNotFound => "resource not found".to_owned(),
            Self::AliasTaken => "alias is already in use".to_owned(),
            Self::UsernameTaken => "username is already taken".to_owned(),
            Self::EmailLinked => "email is already linked to another account".to_owned(),
            Self::Gone => "link has expired".to_owned(),
            Self::CrossOrigin => "cross-origin request rejected".to_owned(),
            Self::RateLimited { .. } => "rate limit exceeded".to_owned(),
            Self::Unauthorized => "authentication required".to_owned(),
            Self::InvalidCredentials => "invalid username or password".to_owned(),
            Self::Database(_) | Self::Internal => "internal server error".to_owned(),
        }
    }

    fn details(&self) -> Option<Value> {
        match self {
            Self::RateLimited {
                retry_after_seconds,
            } => Some(json!({ "retry_after_seconds": retry_after_seconds })),
            Self::Database(_) | Self::Internal => {
                request_id::current().map(|id| json!({ "request_id": id }))
            }
            _ => None,
        }
    }

    fn retry_after_seconds(&self) -> Option<u64> {
        match self {
            Self::RateLimited {
                retry_after_seconds,
            } => Some(*retry_after_seconds),
            _ => None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = self.status();
        let code = self.code();
        let message = self.message();
        let details = self.details();
        let retry_after = self.retry_after_seconds();
        let request_id = request_id::current();

        if status.is_server_error() {
            tracing::error!(
                request_id = request_id.as_deref(),
                error = %self,
                "API request failed"
            );
        }

        let body = ErrorBody {
            error: ErrorDetail {
                code: code.to_owned(),
                message,
                details,
            },
        };
        let mut response = (status, Json(body)).into_response();
        if let Some(seconds) = retry_after
            && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
        {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    }
}

/// Response shape shared by every API error.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorDetail {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

/// Safety net for errors produced outside `ApiError` (Axum fallbacks, method
/// mismatches, payload limits, extractor rejections not using `ApiJson`).
///
/// It only touches error responses that are not already JSON, so envelope
/// responses from handlers pass through unchanged. Useful headers such as
/// `Allow` and `Retry-After` are preserved.
pub async fn envelope_errors(request: Request, next: Next) -> Response {
    let response = next.run(request).await;
    let status = response.status();

    if !status.is_client_error() && !status.is_server_error() {
        return response;
    }

    let already_json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    if already_json {
        return response;
    }

    let (code, message) = fallback_error(status);
    let request_id = request_id::current();
    if status.is_server_error() {
        tracing::error!(
            request_id = request_id.as_deref(),
            status = status.as_u16(),
            "unstructured API error response"
        );
    }
    let details = if status.is_server_error() {
        request_id.map(|id| json!({ "request_id": id }))
    } else {
        None
    };

    let body = ErrorBody {
        error: ErrorDetail {
            code: code.to_owned(),
            message: message.to_owned(),
            details,
        },
    };
    let mut replacement = (status, Json(body)).into_response();

    for (name, value) in response.headers() {
        let name_str = name.as_str();
        if name_str == "content-type" || name_str == "content-length" {
            continue;
        }
        replacement
            .headers_mut()
            .insert(name.clone(), value.clone());
    }

    replacement
}

fn fallback_error(status: StatusCode) -> (&'static str, &'static str) {
    match status {
        StatusCode::NOT_FOUND => ("not_found", "resource not found"),
        StatusCode::METHOD_NOT_ALLOWED => ("method_not_allowed", "method not allowed"),
        StatusCode::PAYLOAD_TOO_LARGE => ("invalid_request", "request body is too large"),
        StatusCode::UNSUPPORTED_MEDIA_TYPE => ("invalid_request", "unsupported content type"),
        status if status.is_server_error() => ("internal_error", "internal server error"),
        _ => ("invalid_request", "invalid request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use axum::middleware;
    use axum::routing::{get, post};
    use http_body_util::BodyExt;
    use serde::Deserialize;
    use serde_json::Value as JsonValue;
    use tower::ServiceExt;

    use crate::extract::{ApiJson, ApiQuery};

    async fn json_body(response: Response) -> JsonValue {
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("failed to read response body")
            .to_bytes();
        serde_json::from_slice(&bytes).expect("response body is not JSON")
    }

    #[test]
    fn validation_errors_map_to_stable_codes() {
        let cases = [
            (ValidationError::EmptyUrl, "url_required"),
            (ValidationError::UrlTooLong, "url_too_long"),
            (ValidationError::InvalidUrl, "invalid_url"),
            (ValidationError::InvalidScheme, "invalid_url_scheme"),
            (
                ValidationError::CredentialsNotAllowed,
                "url_credentials_not_allowed",
            ),
            (ValidationError::MissingHost, "url_missing_host"),
            (ValidationError::BlockedHost, "blocked_host"),
            (ValidationError::InvalidAliasLength, "invalid_alias_length"),
            (
                ValidationError::InvalidAliasCharacters,
                "invalid_alias_characters",
            ),
            (
                ValidationError::ReservedAlias("health".to_owned()),
                "reserved_alias",
            ),
            (ValidationError::ExpirationInPast, "expiration_in_past"),
        ];

        for (error, expected) in cases {
            let api_error = ApiError::from(error);
            assert_eq!(api_error.status(), StatusCode::BAD_REQUEST);
            assert_eq!(api_error.code(), expected);
        }
    }

    #[test]
    fn pagination_errors_have_their_own_code() {
        let error = ApiError::InvalidPagination("limit must be between 1 and 100".to_owned());
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
        assert_eq!(error.code(), "invalid_pagination");
        assert_eq!(error.message(), "limit must be between 1 and 100");
    }

    #[test]
    fn internal_errors_do_not_leak_messages() {
        let error = ApiError::Internal;
        assert_eq!(error.code(), "internal_error");
        assert_eq!(error.message(), "internal server error");
        assert_eq!(error.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn rate_limit_response_includes_details_and_header() {
        let error = ApiError::RateLimited {
            retry_after_seconds: 7,
        };
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "7");

        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "rate_limited");
        assert_eq!(body["error"]["details"]["retry_after_seconds"], 7);
    }

    #[tokio::test]
    async fn unknown_routes_use_the_envelope() {
        let app = Router::new()
            .route("/known", get(|| async { StatusCode::OK }))
            .layer(middleware::from_fn(envelope_errors));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/missing")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "not_found");
    }

    #[tokio::test]
    async fn method_not_allowed_uses_the_envelope_and_keeps_allow() {
        let app = Router::new()
            .route("/known", get(|| async { StatusCode::OK }))
            .layer(middleware::from_fn(envelope_errors));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/known")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert!(response.headers().contains_key(header::ALLOW));
        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "method_not_allowed");
    }

    #[tokio::test]
    async fn malformed_json_uses_the_envelope() {
        let app = Router::new()
            .route(
                "/echo",
                post(|ApiJson(_): ApiJson<JsonValue>| async { StatusCode::NO_CONTENT }),
            )
            .layer(middleware::from_fn(envelope_errors));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/echo")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{"))
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "invalid_request");
    }

    #[tokio::test]
    async fn wrong_content_type_uses_the_envelope() {
        let app = Router::new()
            .route(
                "/echo",
                post(|ApiJson(_): ApiJson<JsonValue>| async { StatusCode::NO_CONTENT }),
            )
            .layer(middleware::from_fn(envelope_errors));

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/echo")
                    .header(header::CONTENT_TYPE, "text/plain")
                    .body(Body::from("{}"))
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "invalid_request");
    }

    #[derive(Deserialize)]
    struct Page {
        limit: u32,
    }

    #[tokio::test]
    async fn invalid_query_uses_the_envelope() {
        let app = Router::new()
            .route(
                "/page",
                get(|ApiQuery(page): ApiQuery<Page>| async move {
                    if page.limit > 0 {
                        StatusCode::NO_CONTENT
                    } else {
                        StatusCode::BAD_REQUEST
                    }
                }),
            )
            .layer(middleware::from_fn(envelope_errors));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/page?limit=not-a-number")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "invalid_request");
    }

    #[tokio::test]
    async fn server_errors_expose_the_request_id_without_internal_details() {
        let app = Router::new()
            .route("/boom", get(|| async { ApiError::Internal }))
            .layer(middleware::from_fn(envelope_errors))
            .layer(middleware::from_fn(request_id::attach));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/boom")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let request_id = response.headers()[request_id::HEADER]
            .to_str()
            .expect("request id header")
            .to_owned();

        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "internal_error");
        assert_eq!(body["error"]["message"], "internal server error");
        assert_eq!(body["error"]["details"]["request_id"], request_id);
    }

    #[tokio::test]
    async fn unstructured_server_errors_get_the_request_id_too() {
        let app = Router::new()
            .route(
                "/boom",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "boom") }),
            )
            .layer(middleware::from_fn(envelope_errors))
            .layer(middleware::from_fn(request_id::attach));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/boom")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let request_id = response.headers()[request_id::HEADER]
            .to_str()
            .expect("request id header")
            .to_owned();

        let body = json_body(response).await;
        assert_eq!(body["error"]["message"], "internal server error");
        assert_eq!(body["error"]["details"]["request_id"], request_id);
    }

    #[tokio::test]
    async fn successful_responses_carry_the_request_id() {
        let app = Router::new()
            .route("/ok", get(|| async { StatusCode::NO_CONTENT }))
            .layer(middleware::from_fn(request_id::attach));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/ok")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(response.headers().contains_key(request_id::HEADER));
    }

    #[tokio::test]
    async fn client_supplied_request_id_is_ignored() {
        let app = Router::new()
            .route("/ok", get(|| async { StatusCode::NO_CONTENT }))
            .layer(middleware::from_fn(request_id::attach));
        let supplied = "client-controlled-id";

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/ok")
                    .header(request_id::HEADER, supplied)
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        let actual = response.headers()[request_id::HEADER]
            .to_str()
            .expect("request id header");
        assert_ne!(actual, supplied);
        assert_eq!(actual.len(), 32);
        assert!(actual.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[tokio::test]
    async fn successful_responses_are_not_rewritten() {
        let app = Router::new()
            .route(
                "/created",
                get(|| async { (StatusCode::CREATED, "created by the handler") }),
            )
            .layer(middleware::from_fn(envelope_errors));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/created")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(&body[..], b"created by the handler");
    }

    #[tokio::test]
    async fn existing_json_error_envelopes_pass_through_untouched() {
        let app = Router::new()
            .route(
                "/custom",
                get(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "error": { "code": "custom_code", "message": "custom message" }
                        })),
                    )
                }),
            )
            .layer(middleware::from_fn(envelope_errors));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/custom")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = json_body(response).await;
        assert_eq!(
            body,
            json!({ "error": { "code": "custom_code", "message": "custom message" } })
        );
    }
}
