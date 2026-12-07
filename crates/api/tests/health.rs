mod common;

use axum::http::StatusCode;
use common::TestApp;

#[tokio::test]
async fn health_reports_ok_when_database_is_reachable() {
    let app = TestApp::spawn().await;

    let response = app.get("/health").await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["status"], "ok");
    assert_eq!(response.json()["database"], "up");
    assert_eq!(response.json()["redis"], "disabled");
}

#[tokio::test]
async fn health_reports_redis_when_enabled() {
    let app = TestApp::spawn_with_redis().await;

    let response = app.get("/health").await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["status"], "ok");
    assert_eq!(response.json()["database"], "up");
    assert_eq!(response.json()["redis"], "up");
}
