mod common;

use axum::http::StatusCode;
use common::TestApp;
use serde_json::json;

#[tokio::test]
async fn unknown_api_routes_use_the_error_envelope() {
    let app = TestApp::spawn().await;

    let response = app.get("/api/does-not-exist").await;

    assert_eq!(response.status, StatusCode::NOT_FOUND);
    let body = response.json();
    assert_eq!(body["error"]["code"], "not_found");
    assert_eq!(body["error"]["message"], "resource not found");
}

#[tokio::test]
async fn malformed_json_uses_the_error_envelope() {
    let app = TestApp::spawn().await;

    let response = app
        .post_raw("/api/links", "{not json", "application/json")
        .await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn wrong_content_type_uses_the_error_envelope() {
    let app = TestApp::spawn().await;

    let response = app
        .post_raw(
            "/api/links",
            "url=https://example.com",
            "application/x-www-form-urlencoded",
        )
        .await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["error"]["code"], "invalid_request");
}

#[tokio::test]
async fn unsupported_methods_use_the_error_envelope() {
    let app = TestApp::spawn().await;

    let response = app.post_json("/api/auth/me", &json!({})).await;

    assert_eq!(response.status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(response.header("allow").is_some());
    assert_eq!(response.json()["error"]["code"], "method_not_allowed");
}

/// The redirect path is outside the API contract and keeps the pre-B1 body.
#[tokio::test]
async fn redirects_keep_their_legacy_error_body() {
    let app = TestApp::spawn().await;

    let response = app.get("/definitely-not-a-link").await;

    assert_eq!(response.status, StatusCode::NOT_FOUND);
    let body = response.json();
    assert_eq!(body["error"], "link not found");
    assert!(body["error"]["code"].is_null());
}
