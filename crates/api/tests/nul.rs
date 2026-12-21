//! PostgreSQL text cannot store NUL (`\u0000`), although it is valid in JSON
//! strings and percent-encoded URLs. No client input may turn it into a 500.

mod common;

use axum::http::StatusCode;
use common::{TestApp, TestResponse};
use serde_json::json;

fn assert_rejected(response: &TestResponse, code: &str, context: &str) {
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{context}");
    assert_eq!(response.json()["error"]["code"], code, "{context}");
}

#[tokio::test]
async fn login_username_with_nul_is_rejected() {
    let app = TestApp::spawn().await;
    for username in ["\0", "de\0mo", "demo\0"] {
        let body = json!({ "username": username, "password": "correct-horse-battery" });
        let response = app.post_json("/api/auth/login", &body).await;
        assert_rejected(&response, "invalid_request", &format!("{username:?}"));
    }
}

#[tokio::test]
async fn register_username_with_nul_is_rejected() {
    let app = TestApp::spawn().await;
    let body = json!({ "username": "de\0mo", "password": "correct-horse-battery" });
    let response = app.post_json("/api/auth/register", &body).await;
    assert_rejected(&response, "invalid_request", "register");
}

/// Passwords are hashed as bytes and never reach SQL, so NUL is an ordinary
/// character: it is significant and does not truncate the password.
#[tokio::test]
async fn passwords_may_contain_nul() {
    let app = TestApp::spawn().await;
    let password = "correct\0horse-battery";
    let body = json!({ "username": "nul-pass", "password": password });
    let created = app.post_json("/api/auth/register", &body).await;
    assert_eq!(created.status, StatusCode::CREATED);
    let login = app.post_json("/api/auth/login", &body).await;
    assert_eq!(login.status, StatusCode::OK);

    let truncated = json!({ "username": "nul-pass", "password": "correct\0other-ending" });
    let login = app.post_json("/api/auth/login", &truncated).await;
    assert_eq!(login.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn link_alias_with_nul_is_rejected() {
    let app = TestApp::spawn().await;
    let body = json!({ "url": "https://example.com/", "alias": "ab\0cd" });
    let response = app.post_json("/api/links", &body).await;
    assert_rejected(&response, "invalid_alias_characters", "alias");
}

/// A NUL in the host is invalid. Elsewhere the URL parser percent-encodes it,
/// so the stored text never contains the raw character.
#[tokio::test]
async fn link_url_with_nul_is_rejected_or_encoded() {
    let app = TestApp::spawn().await;
    let host = json!({ "url": "https://exa\0mple.com/" });
    let response = app.post_json("/api/links", &host).await;
    assert_rejected(&response, "invalid_url", "host");

    for (url, stored) in [
        ("https://example.com/a\0b", "https://example.com/a%00b"),
        (
            "https://example.com/?q=a\0b",
            "https://example.com/?q=a%00b",
        ),
        ("https://example.com/#a\0b", "https://example.com/#a%00b"),
    ] {
        let response = app.post_json("/api/links", &json!({ "url": url })).await;
        assert_eq!(response.status, StatusCode::CREATED, "{url:?}");
        assert_eq!(response.json()["target_url"], stored);
    }
}

#[tokio::test]
async fn search_with_nul_is_rejected() {
    let app = TestApp::spawn().await;
    for query in ["q=%00", "q=a%00b"] {
        let response = app.get(&format!("/api/links?{query}")).await;
        assert_rejected(&response, "invalid_request", query);
    }
    let status = app.get("/api/links?status=active%00").await;
    assert_rejected(&status, "invalid_request", "status");
}

#[tokio::test]
async fn api_path_codes_with_nul_are_rejected() {
    let app = TestApp::spawn().await;
    for path in [
        "/api/links/a%00b",
        "/api/links/a%00b/stats",
        "/api/links/a%00b/qr",
    ] {
        assert_rejected(&app.get(path).await, "invalid_request", path);
    }
    let deleted = app.delete("/api/links/a%00b").await;
    assert_rejected(&deleted, "invalid_request", "DELETE");
}

/// The redirect is outside the API contract and keeps its own error body. The
/// check runs before the cache, so it must hold with and without Redis.
#[tokio::test]
async fn redirect_codes_with_nul_are_rejected() {
    for app in [TestApp::spawn().await, TestApp::spawn_with_redis().await] {
        let response = app.get("/a%00b").await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
        assert_eq!(response.json()["error"], "invalid link code");
    }
}

/// HTTP forbids a raw NUL in a header. The session cookie
/// only reaches SQL as a hash, and `x-forwarded-for` only reaches Redis.
#[tokio::test]
async fn headers_cannot_carry_nul_to_sql() {
    let app = TestApp::spawn().await;
    assert!(axum::http::HeaderValue::from_bytes(b"a\0b").is_err());

    let me = app.get_with_cookie("/api/me", "rdx_sess=a%00b").await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
    let forwarded = app
        .get_with_header("/api/me", "x-forwarded-for", "a%00b")
        .await;
    assert_eq!(forwarded.status, StatusCode::OK);
}
