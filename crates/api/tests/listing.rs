mod common;

use axum::http::StatusCode;
use common::{TestApp, TestResponse};
use serde_json::Value;

/// Seeds links directly so tests control `created_at` and `expires_at`.
async fn seed(app: &TestApp, code: &str, target_url: &str, created_at: &str, expires_in: &str) {
    sqlx::query(
        "INSERT INTO links (code, target_url, created_at, expires_at, owner_id) \
         VALUES ($1, $2, $3::timestamptz, now() + NULLIF($4, '')::interval, $5)",
    )
    .bind(code)
    .bind(target_url)
    .bind(created_at)
    .bind(expires_in)
    .bind(app.user_id)
    .execute(&app.pool)
    .await
    .expect("failed to seed link");
}

fn codes(body: &Value) -> Vec<&str> {
    body["items"]
        .as_array()
        .expect("items is not an array")
        .iter()
        .map(|item| item["code"].as_str().expect("code is not a string"))
        .collect()
}

async fn list(app: &TestApp, query: &str) -> Value {
    let response = app.get(&format!("/api/links{query}")).await;
    assert_eq!(response.status, StatusCode::OK, "{query}");
    response.json()
}

fn assert_error(response: &TestResponse, code: &str, context: &str) {
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{context}");
    assert_eq!(response.json()["error"]["code"], code, "{context}");
}

#[tokio::test]
async fn empty_accounts_get_an_empty_envelope() {
    let app = TestApp::spawn().await;

    assert_eq!(
        list(&app, "").await,
        serde_json::json!({ "items": [], "total": 0, "limit": 20, "offset": 0 })
    );
}

#[tokio::test]
async fn pages_are_stable_when_creation_times_are_equal() {
    let app = TestApp::spawn().await;
    for index in 0..25 {
        seed(
            &app,
            &format!("same-{index:02}"),
            "https://example.com/",
            "2026-01-01T00:00:00Z",
            "",
        )
        .await;
    }
    seed(
        &app,
        "newest",
        "https://example.com/",
        "2026-01-02T00:00:00Z",
        "",
    )
    .await;

    let first = list(&app, "").await;
    assert_eq!(first["total"], 26);
    assert_eq!(first["limit"], 20);
    assert_eq!(codes(&first).len(), 20);

    let second = list(&app, "?offset=20").await;
    assert_eq!(second["offset"], 20);
    assert_eq!(second["total"], 26);

    // Newest first, then `id` descending: no repeated or missing rows.
    let mut expected = vec!["newest".to_owned()];
    expected.extend((0..25).rev().map(|index| format!("same-{index:02}")));
    let mut seen = codes(&first);
    seen.extend(codes(&second));
    assert_eq!(seen, expected);

    // Past the end: no items, but the total is still correct.
    let past = list(&app, "?offset=500").await;
    assert!(codes(&past).is_empty());
    assert_eq!(past["total"], 26);

    assert_eq!(codes(&list(&app, "?limit=1").await), ["newest"]);
    assert_eq!(codes(&list(&app, "?limit=100").await).len(), 26);
}

#[tokio::test]
async fn invalid_parameters_are_rejected_with_stable_codes() {
    let app = TestApp::spawn().await;

    for query in ["limit=0", "limit=-1", "limit=101", "offset=-1"] {
        let response = app.get(&format!("/api/links?{query}")).await;
        assert_error(&response, "invalid_pagination", query);
    }

    let long = format!("q={}", "a".repeat(201));
    for query in [
        "limit=abc",
        "offset=1.5",
        "status=paused",
        "status=ACTIVE",
        "q=%00",
        long.as_str(),
    ] {
        let response = app.get(&format!("/api/links?{query}")).await;
        assert_error(&response, "invalid_request", query);
    }

    list(&app, &format!("?q={}", "a".repeat(200))).await;
}

#[tokio::test]
async fn search_is_literal_and_ignores_case() {
    let app = TestApp::spawn().await;
    let day = "2026-01-01T00:00:00Z";
    seed(&app, "Verano", "https://example.com/a", day, "").await;
    seed(&app, "with_underscore", "https://example.com/b", day, "").await;
    seed(&app, "percent", "https://example.com/50%25off", day, "").await;
    seed(&app, "backslash", r"https://example.com/?p=a\b", day, "").await;

    for (query, expected) in [
        ("q=vERANo", vec!["Verano"]),
        ("q=EXAMPLE.com/B", vec!["with_underscore"]),
        // `_`, `%` and `\` are plain characters, not wildcards.
        ("q=_", vec!["with_underscore"]),
        ("q=%25", vec!["percent"]),
        ("q=%5C", vec!["backslash"]),
        ("q=v_rano", vec![]),
        ("q=nothing", vec![]),
    ] {
        let body = list(&app, &format!("?{query}")).await;
        assert_eq!(codes(&body), expected, "{query}");
        assert_eq!(body["total"], expected.len(), "{query}");
    }

    assert_eq!(list(&app, "?q=").await["total"], 4);
}

#[tokio::test]
async fn status_is_derived_from_the_expiration() {
    let app = TestApp::spawn().await;
    let day = "2026-01-01T00:00:00Z";
    seed(&app, "forever", "https://example.com/", day, "").await;
    seed(&app, "future", "https://example.com/", day, "1 hour").await;
    seed(&app, "past", "https://example.com/", day, "-1 second").await;

    let active = list(&app, "?status=active").await;
    assert_eq!(codes(&active), ["future", "forever"]);
    assert_eq!(active["total"], 2);

    let expired = list(&app, "?status=expired").await;
    assert_eq!(codes(&expired), ["past"]);
    assert_eq!(expired["total"], 1);

    // Filters combine, and the total ignores the page size.
    let combined = list(&app, "?status=active&q=example&limit=1").await;
    assert_eq!(codes(&combined), ["future"]);
    assert_eq!(combined["total"], 2);

    // The filter agrees with what a visitor gets.
    assert_eq!(app.get("/past").await.status, StatusCode::GONE);
    assert_eq!(app.get("/future").await.status, StatusCode::FOUND);
}

#[tokio::test]
async fn items_have_counters_and_exclude_deleted_and_foreign_links() {
    let app = TestApp::spawn().await;
    let day = "2026-01-01T00:00:00Z";
    seed(&app, "clicked", "https://example.com/", day, "").await;
    seed(&app, "quiet", "https://example.com/", day, "").await;
    seed(&app, "deleted", "https://example.com/", day, "").await;
    assert_eq!(
        app.delete("/api/links/deleted").await.status,
        StatusCode::NO_CONTENT
    );
    sqlx::query(
        "INSERT INTO link_stats (code, total_clicks, last_clicked_at) VALUES ('clicked', 5, now())",
    )
    .execute(&app.pool)
    .await
    .expect("failed to seed stats");

    let body = list(&app, "").await;
    assert_eq!(codes(&body), ["quiet", "clicked"]);
    assert_eq!(body["total"], 2);
    assert_eq!(body["items"][0]["total_clicks"], 0);
    assert!(body["items"][0]["last_clicked_at"].is_null());
    assert_eq!(body["items"][1]["total_clicks"], 5);
    assert!(body["items"][1]["last_clicked_at"].is_string());

    let other = app.create_account("other-user").await;
    for query in ["", "?q=clicked", "?status=active"] {
        let foreign = app
            .get_with_cookie(&format!("/api/links{query}"), &other)
            .await;
        assert_eq!(foreign.json()["total"], 0, "{query}");
        assert!(codes(&foreign.json()).is_empty(), "{query}");
    }
}
