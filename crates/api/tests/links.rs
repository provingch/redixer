mod common;

use axum::http::StatusCode;
use common::{TestApp, TestOptions, unique_client_key, unique_code};
use serde_json::json;

#[tokio::test]
async fn serves_a_landing_page_at_the_root() {
    let app = TestApp::spawn().await;

    let response = app.get("/").await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert!(
        String::from_utf8_lossy(&response.body).contains("redixer"),
        "landing page should mention redixer"
    );
}

#[tokio::test]
async fn creates_a_link_and_redirects_to_it() {
    let app = TestApp::spawn().await;

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com/landing?q=1" }),
        )
        .await;

    assert_eq!(created.status, StatusCode::CREATED);
    let body = created.json();
    let code = body["code"].as_str().expect("code should be a string");
    assert_eq!(body["target_url"], "https://example.com/landing?q=1");
    assert!(
        body["short_url"]
            .as_str()
            .expect("short_url should be a string")
            .ends_with(code)
    );

    let redirect = app.get(&format!("/{code}")).await;
    assert_eq!(redirect.status, StatusCode::FOUND);
    assert_eq!(
        redirect.header("location"),
        Some("https://example.com/landing?q=1")
    );
    assert_eq!(redirect.header("cache-control"), Some("no-store"));
}

#[tokio::test]
async fn supports_custom_alias_detail_and_delete() {
    let app = TestApp::spawn().await;

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com/docs", "alias": "my-docs" }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.json()["code"], "my-docs");

    let detail = app.get("/api/links/my-docs").await;
    assert_eq!(detail.status, StatusCode::OK);
    assert_eq!(detail.json()["target_url"], "https://example.com/docs");

    let deleted = app.delete("/api/links/my-docs").await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);

    let detail_after_delete = app.get("/api/links/my-docs").await;
    assert_eq!(detail_after_delete.status, StatusCode::NOT_FOUND);

    let redirect_after_delete = app.get("/my-docs").await;
    assert_eq!(redirect_after_delete.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rejects_duplicate_aliases() {
    let app = TestApp::spawn().await;
    let payload = json!({ "url": "https://example.com", "alias": "taken" });

    let first = app.post_json("/api/links", &payload).await;
    assert_eq!(first.status, StatusCode::CREATED);

    let second = app.post_json("/api/links", &payload).await;
    assert_eq!(second.status, StatusCode::CONFLICT);
    assert_eq!(second.json()["error"]["code"], "alias_taken");
}

#[tokio::test]
async fn rejects_invalid_and_internal_urls() {
    let app = TestApp::spawn().await;

    let invalid = app
        .post_json("/api/links", &json!({ "url": "not a url" }))
        .await;
    assert_eq!(invalid.status, StatusCode::BAD_REQUEST);

    let localhost = app
        .post_json("/api/links", &json!({ "url": "http://localhost:3000" }))
        .await;
    assert_eq!(localhost.status, StatusCode::BAD_REQUEST);
    assert_eq!(localhost.json()["error"]["code"], "blocked_host");

    let private_ip = app
        .post_json("/api/links", &json!({ "url": "http://10.0.0.5" }))
        .await;
    assert_eq!(private_ip.status, StatusCode::BAD_REQUEST);

    let reserved_alias = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com", "alias": "health" }),
        )
        .await;
    assert_eq!(reserved_alias.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn returns_gone_for_expired_links() {
    let app = TestApp::spawn().await;

    sqlx::query(
        r#"
        INSERT INTO links (code, target_url, expires_at, owner_id)
        VALUES ('expired', 'https://example.com', now() - interval '1 minute', $1)
        "#,
    )
    .bind(app.user_id)
    .execute(&app.pool)
    .await
    .expect("failed to insert expired link");

    let response = app.get("/expired").await;

    assert_eq!(response.status, StatusCode::GONE);
}

#[tokio::test]
async fn returns_not_found_for_unknown_codes() {
    let app = TestApp::spawn().await;

    let response = app.get("/does-not-exist").await;

    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn retries_when_a_generated_code_is_already_an_alias() {
    let app = TestApp::spawn().await;

    // The first generated code is "100000" (sequence starts at 62^5).
    // Inserting it as an alias with an explicit, unrelated id forces a retry.
    sqlx::query(
        r#"
        INSERT INTO links (id, code, target_url, owner_id)
        VALUES (1, '100000', 'https://example.com/alias', $1)
        "#,
    )
    .bind(app.user_id)
    .execute(&app.pool)
    .await
    .expect("failed to insert conflicting alias");

    let created = app
        .post_json("/api/links", &json!({ "url": "https://example.com/new" }))
        .await;

    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.json()["code"], "100001");
}

#[tokio::test]
async fn caches_redirects_and_invalidates_on_delete() {
    let app = TestApp::spawn_with_redis().await;
    let code = unique_code("cache");

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com/original", "alias": code }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);

    let first = app.get(&format!("/{code}")).await;
    assert_eq!(first.status, StatusCode::FOUND);
    assert_eq!(
        first.header("location"),
        Some("https://example.com/original")
    );

    // Change the row behind the API. A cache hit must still serve the old
    // target, proving the second redirect did not read PostgreSQL.
    sqlx::query!(
        "UPDATE links SET target_url = $1 WHERE code = $2",
        "https://example.com/updated",
        code.as_str(),
    )
    .execute(&app.pool)
    .await
    .expect("failed to update link");

    let cached = app.get(&format!("/{code}")).await;
    assert_eq!(cached.status, StatusCode::FOUND);
    assert_eq!(
        cached.header("location"),
        Some("https://example.com/original")
    );

    let deleted = app.delete(&format!("/api/links/{code}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);

    let after_delete = app.get(&format!("/{code}")).await;
    assert_eq!(after_delete.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rate_limits_api_requests_per_client() {
    let app = TestApp::spawn_with(TestOptions {
        redis: true,
        rate_limit_capacity: 2,
        rate_limit_refill_per_second: 0.001,
        ..TestOptions::default()
    })
    .await;
    let client = unique_client_key();
    let uri = "/api/links/does-not-exist";

    let first = app.get_with_header(uri, "x-real-ip", &client).await;
    assert_eq!(first.status, StatusCode::NOT_FOUND);

    let second = app.get_with_header(uri, "x-real-ip", &client).await;
    assert_eq!(second.status, StatusCode::NOT_FOUND);

    let third = app.get_with_header(uri, "x-real-ip", &client).await;
    assert_eq!(third.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(third.header("retry-after").is_some());
    assert_eq!(third.json()["error"]["code"], "rate_limited");
}

#[tokio::test]
async fn does_not_rate_limit_redirects() {
    let app = TestApp::spawn_with(TestOptions {
        redis: true,
        rate_limit_capacity: 1,
        rate_limit_refill_per_second: 0.001,
        ..TestOptions::default()
    })
    .await;

    for _ in 0..5 {
        let response = app.get("/missing-code").await;
        assert_eq!(response.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn rejects_expirations_in_the_past() {
    let app = TestApp::spawn().await;

    let response = app
        .post_json(
            "/api/links",
            &json!({
                "url": "https://example.com",
                "expires_at": "2020-01-01T00:00:00Z"
            }),
        )
        .await;

    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.json()["error"]["code"], "expiration_in_past");
}

#[tokio::test]
async fn detail_reports_the_qr_url_and_real_click_counters() {
    let app = TestApp::spawn().await;
    let code = unique_code("detail");

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com/detail", "alias": code }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let qr_url = format!("http://localhost:8080/api/links/{code}/qr");
    assert_eq!(created.json()["qr_url"], qr_url);
    assert_eq!(created.json()["total_clicks"], 0);

    sqlx::query(
        "INSERT INTO link_stats (code, total_clicks, last_clicked_at) VALUES ($1, $2, now())",
    )
    .bind(&code)
    .bind(5_i64)
    .execute(&app.pool)
    .await
    .expect("failed to seed link stats");

    let detail = app.get(&format!("/api/links/{code}")).await;
    assert_eq!(detail.status, StatusCode::OK);
    assert_eq!(detail.json()["qr_url"], qr_url);
    assert_eq!(detail.json()["total_clicks"], 5);
    assert!(detail.json()["last_clicked_at"].is_string());

    let qr = app.get(&format!("/api/links/{code}/qr")).await;
    assert_eq!(qr.status, StatusCode::OK);
}

#[tokio::test]
async fn rejects_application_paths_as_aliases() {
    let app = TestApp::spawn().await;

    for alias in ["app", "login", "register", "account"] {
        let response = app
            .post_json(
                "/api/links",
                &json!({ "url": "https://example.com", "alias": alias }),
            )
            .await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{alias}");
        assert_eq!(response.json()["error"]["code"], "reserved_alias");
    }
}
