mod common;

use axum::http::StatusCode;
use common::{TestApp, TestOptions, unique_code};
use serde_json::json;

#[tokio::test]
async fn metrics_endpoint_exposes_http_and_queue_metrics() {
    // A unique stream keeps the test independent from a developer's Redis.
    let stream = unique_code("metrics-stream");
    let app = TestApp::spawn_with(TestOptions {
        redis: true,
        click_stream_key: stream,
        ..TestOptions::default()
    })
    .await;
    let code = unique_code("metrics");

    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com/metrics", "alias": code }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);

    // The first redirect misses the cache; the second one hits it.
    let first = app.get(&format!("/{code}")).await;
    assert_eq!(first.status, StatusCode::FOUND);
    let second = app.get(&format!("/{code}")).await;
    assert_eq!(second.status, StatusCode::FOUND);

    let response = app.get("/metrics").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.header("content-type"),
        Some("text/plain; version=0.0.4; charset=utf-8")
    );

    let body = response.text();
    for metric in [
        "redixer_http_requests_total",
        "redixer_http_request_duration_seconds",
        "redixer_links_created_total",
        "redixer_redirect_cache_hits_total",
        "redixer_redirect_cache_misses_total",
        "redixer_click_events_published_total",
        "redixer_click_stream_length",
        "redixer_click_stream_pending",
        "redixer_click_stream_lag",
        "redixer_click_stream_oldest_pending_age_seconds",
    ] {
        assert!(
            body.contains(metric),
            "metrics body is missing {metric}:\n{body}"
        );
    }
}
