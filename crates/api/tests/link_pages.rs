//! `/{code}` answers people with a page and other clients with JSON.

mod common;

use axum::http::StatusCode;
use common::TestApp;

const BROWSER: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

async fn insert_expired(app: &TestApp) {
    sqlx::query(
        "INSERT INTO links (code, target_url, expires_at, owner_id) \
         VALUES ('vencido', 'https://example.com/secreto', now() - interval '1 minute', $1)",
    )
    .bind(app.user_id)
    .execute(&app.pool)
    .await
    .expect("failed to insert expired link");
}

#[tokio::test]
async fn browsers_get_a_page_for_missing_and_expired_links() {
    let app = TestApp::spawn().await;
    insert_expired(&app).await;

    for (uri, status, title) in [
        (
            "/no-existe",
            StatusCode::NOT_FOUND,
            "No encontramos este enlace",
        ),
        (
            "/vencido",
            StatusCode::GONE,
            "Este enlace ya no está disponible",
        ),
    ] {
        let page = app.get_with_header(uri, "accept", BROWSER).await;
        assert_eq!(page.status, status);
        assert_eq!(
            page.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(page.header("vary"), Some("Accept"));
        assert_eq!(page.header("cache-control"), Some("no-store"));
        assert!(
            page.header("content-security-policy")
                .unwrap()
                .contains("default-src 'none'")
        );
        let html = page.text();
        assert!(html.contains(&format!("<h1>{title}</h1>")));
        assert!(html.contains(r#"<html lang="es">"#));
        assert!(!html.contains("{{"));
        // Nothing about the link, and nothing loaded from elsewhere.
        assert!(!html.contains(uri.trim_start_matches('/')));
        assert!(!html.contains("secreto"));
        assert!(!html.contains("http"));
    }
}

#[tokio::test]
async fn other_clients_keep_the_json_body() {
    let app = TestApp::spawn().await;
    insert_expired(&app).await;

    for (uri, status, message) in [
        ("/no-existe", StatusCode::NOT_FOUND, "link not found"),
        ("/vencido", StatusCode::GONE, "link has expired"),
    ] {
        for response in [
            app.get(uri).await,
            app.get_with_header(uri, "accept", "*/*").await,
            app.get_with_header(uri, "accept", "application/json").await,
        ] {
            assert_eq!(response.status, status);
            assert_eq!(response.json(), serde_json::json!({ "error": message }));
            assert_eq!(response.header("vary"), Some("Accept"));
            assert_eq!(response.header("cache-control"), Some("no-store"));
        }
    }
}

#[tokio::test]
async fn the_page_is_limited_to_missing_and_expired_links() {
    let app = TestApp::spawn().await;

    let invalid = app.get_with_header("/a%00b", "accept", BROWSER).await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    assert_eq!(invalid.json()["error"], "invalid link code");

    let api = app
        .get_with_header("/api/links/no-existe", "accept", BROWSER)
        .await;
    assert_eq!(api.header("content-type"), Some("application/json"));
}
