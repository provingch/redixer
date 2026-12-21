//! Pages on other sites cannot change state through the visitor's browser.

mod common;

use axum::http::StatusCode;
use common::{TestApp, unique_code};

const JSON: (&str, &str) = ("content-type", "application/json");

#[tokio::test]
async fn cross_origin_writes_are_rejected_and_change_nothing() {
    let app = TestApp::spawn().await;
    let code = unique_code("origin");
    let link = format!(r#"{{"url":"https://example.com/","alias":"{code}"}}"#);
    let path = format!("/api/links/{code}");

    for foreign in [
        ("origin", "https://evil.example"),
        ("origin", "null"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
    ] {
        let created = app
            .send("POST", "/api/links", &[JSON, foreign], &link)
            .await;
        assert_eq!(created.status, StatusCode::FORBIDDEN, "{foreign:?}");
        assert_eq!(created.json()["error"]["code"], "cross_origin_request");
        assert!(created.header("x-request-id").is_some());
    }
    assert_eq!(app.get(&path).await.status, StatusCode::NOT_FOUND);

    // Same origin, and a client that is not a browser.
    let own = [
        JSON,
        ("origin", "http://localhost:8080"),
        ("sec-fetch-site", "same-origin"),
    ];
    let created = app.send("POST", "/api/links", &own, &link).await;
    assert_eq!(created.status, StatusCode::CREATED);

    let foreign = [("sec-fetch-site", "cross-site")];
    let deleted = app.send("DELETE", &path, &foreign, "").await;
    assert_eq!(deleted.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get(&path).await.status, StatusCode::OK);
    assert_eq!(app.delete(&path).await.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn session_endpoints_are_covered() {
    let app = TestApp::spawn().await;
    let foreign = [JSON, ("origin", "https://evil.example")];
    for path in ["/api/auth/login", "/api/auth/register", "/api/auth/logout"] {
        let response = app.send("POST", path, &foreign, "{}").await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{path}");
    }
}

/// Google sends the visitor back from its own site, and printed links are
/// opened from anywhere.
#[tokio::test]
async fn cross_origin_reads_and_redirects_still_work() {
    let app = TestApp::spawn().await;
    let code = unique_code("read");
    app.post_json(
        "/api/links",
        &serde_json::json!({ "url": "https://example.com/", "alias": code }),
    )
    .await;

    let foreign = [
        ("sec-fetch-site", "cross-site"),
        ("origin", "https://accounts.google.com"),
    ];
    let callback = app
        .send(
            "GET",
            "/api/auth/google/callback?code=x&state=y",
            &foreign,
            "",
        )
        .await;
    assert_ne!(callback.status, StatusCode::FORBIDDEN);
    let redirect = app.send("GET", &format!("/{code}"), &foreign, "").await;
    assert_eq!(redirect.status, StatusCode::FOUND);
}
