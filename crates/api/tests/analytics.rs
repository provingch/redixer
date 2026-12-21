mod common;

use axum::http::StatusCode;
use chrono::{Duration, Utc};
use common::{TestApp, TestOptions, unique_code};
use redis::AsyncCommands;
use redis::streams::StreamRangeReply;
use redixer_core::ClickEvent;
use redixer_core::events::CLICK_EVENT_FIELD;
use serde_json::json;

#[tokio::test]
async fn redirect_publishes_a_click_event() {
    let stream = unique_code("stream");
    let app = TestApp::spawn_with(TestOptions {
        redis: true,
        click_stream_key: stream.clone(),
        ..TestOptions::default()
    })
    .await;
    let code = unique_code("click");

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com/click", "alias": code }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);

    let redirect = app.get(&format!("/{code}")).await;
    assert_eq!(redirect.status, StatusCode::FOUND);

    let mut connection = app.redis.clone().expect("redis should be enabled");
    let reply: StreamRangeReply = connection
        .xrange_all(stream.as_str())
        .await
        .expect("failed to read click stream");
    assert_eq!(reply.ids.len(), 1);

    let payload: String = reply.ids[0]
        .get(CLICK_EVENT_FIELD)
        .expect("click event should have a payload");
    let event: ClickEvent =
        serde_json::from_str(&payload).expect("payload should be a click event");
    assert_eq!(event.code, code);
}

#[tokio::test]
async fn head_requests_answer_like_get_without_counting_a_click() {
    let stream = unique_code("stream");
    let app = TestApp::spawn_with(TestOptions {
        redis: true,
        click_stream_key: stream.clone(),
        ..TestOptions::default()
    })
    .await;
    let code = unique_code("head");
    app.post_json(
        "/api/links",
        &json!({ "url": "https://example.com/head", "alias": code }),
    )
    .await;

    // The first request misses the cache and the second one hits it.
    let mut connection = app.redis.clone().expect("redis should be enabled");
    for _ in 0..2 {
        let head = app.head(&format!("/{code}")).await;
        assert_eq!(head.status, StatusCode::FOUND);
        assert_eq!(head.header("location"), Some("https://example.com/head"));
        assert_eq!(head.header("cache-control"), Some("no-store"));
        assert!(head.body.is_empty());
    }
    let clicks: StreamRangeReply = connection.xrange_all(stream.as_str()).await.unwrap();
    assert_eq!(clicks.ids.len(), 0);

    let get = app.get(&format!("/{code}")).await;
    assert_eq!(get.status, StatusCode::FOUND);
    let clicks: StreamRangeReply = connection.xrange_all(stream.as_str()).await.unwrap();
    assert_eq!(clicks.ids.len(), 1);
}

#[tokio::test]
async fn returns_zeroed_stats_for_a_link_without_clicks() {
    let app = TestApp::spawn().await;
    let code = unique_code("nostats");

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com", "alias": code }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);

    let response = app.get(&format!("/api/links/{code}/stats")).await;

    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["code"], code);
    assert_eq!(body["total_clicks"], 0);
    assert_eq!(body["window_clicks"], 0);
    assert_eq!(body["days"], 7);
    assert!(body["last_clicked_at"].is_null());
    assert_eq!(body["daily"].as_array().expect("daily array").len(), 7);
}

#[tokio::test]
async fn returns_seeded_totals_and_daily_series() {
    let app = TestApp::spawn().await;
    let code = unique_code("stats");

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com", "alias": code }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);

    let today = Utc::now().date_naive();
    let yesterday = today - Duration::days(1);

    sqlx::query(
        "INSERT INTO link_stats (code, total_clicks, last_clicked_at) VALUES ($1, $2, now())",
    )
    .bind(&code)
    .bind(5_i64)
    .execute(&app.pool)
    .await
    .expect("failed to seed link stats");

    for (day, clicks) in [(today, 3_i64), (yesterday, 2_i64)] {
        sqlx::query("INSERT INTO link_daily_stats (code, day, clicks) VALUES ($1, $2, $3)")
            .bind(&code)
            .bind(day)
            .bind(clicks)
            .execute(&app.pool)
            .await
            .expect("failed to seed daily stats");
    }

    let response = app.get(&format!("/api/links/{code}/stats?days=3")).await;

    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["total_clicks"], 5);
    assert_eq!(body["days"], 3);
    assert_eq!(body["window_clicks"], 5);
    assert!(!body["last_clicked_at"].is_null());
    assert_eq!(body["daily"].as_array().expect("daily array").len(), 3);
    assert_eq!(
        body["daily"][2]["date"],
        today.format("%Y-%m-%d").to_string()
    );
    assert_eq!(body["daily"][2]["clicks"], 3);
    assert_eq!(
        body["daily"][1]["date"],
        yesterday.format("%Y-%m-%d").to_string()
    );
    assert_eq!(body["daily"][1]["clicks"], 2);
    assert_eq!(body["daily"][0]["clicks"], 0);
}

#[tokio::test]
async fn rejects_invalid_stats_windows() {
    let app = TestApp::spawn().await;
    let code = unique_code("window");

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com", "alias": code }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);

    let too_small = app.get(&format!("/api/links/{code}/stats?days=0")).await;
    assert_eq!(too_small.status, StatusCode::BAD_REQUEST);
    assert_eq!(too_small.json()["error"]["code"], "invalid_request");

    let too_large = app.get(&format!("/api/links/{code}/stats?days=91")).await;
    assert_eq!(too_large.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn returns_not_found_for_unknown_stats() {
    let app = TestApp::spawn().await;

    let response = app.get("/api/links/does-not-exist/stats").await;

    assert_eq!(response.status, StatusCode::NOT_FOUND);
}
