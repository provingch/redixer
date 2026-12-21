//! Links with a maximum number of scans.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{TestApp, TestOptions, unique_code};
use redis::AsyncCommands;
use serde_json::{Value, json};

const JSON: (&str, &str) = ("content-type", "application/json");

async fn create(app: &TestApp, max_scans: Option<i64>) -> String {
    let code = unique_code("limit");
    let body = json!({
        "url": "https://example.com/", "alias": code, "max_scans": max_scans,
    });
    let created = app.post_json("/api/links", &body).await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.json()["max_scans"], json!(max_scans));
    assert_eq!(created.json()["limit_reached"], false);
    code
}

async fn set_limit(app: &TestApp, code: &str, max_scans: Option<i64>) -> Value {
    let body = json!({ "max_scans": max_scans }).to_string();
    let path = format!("/api/links/{code}");
    let response = app.send("PATCH", &path, &[JSON], &body).await;
    assert_eq!(response.status, StatusCode::OK);
    response.json()
}

/// Pretends the worker already counted `total` clicks.
async fn aggregate(app: &TestApp, code: &str, total: i64) {
    sqlx::query(
        "INSERT INTO link_stats (code, total_clicks, last_clicked_at) VALUES ($1, $2, now()) \
         ON CONFLICT (code) DO UPDATE SET total_clicks = $2",
    )
    .bind(code)
    .bind(total)
    .execute(&app.pool)
    .await
    .unwrap();
}

/// Scans one after another and returns how many redirected.
async fn scan(app: &TestApp, code: &str, times: usize) -> usize {
    let mut redirected = 0;
    for _ in 0..times {
        match app.get(&format!("/{code}")).await.status {
            StatusCode::FOUND => redirected += 1,
            StatusCode::GONE => {}
            other => panic!("unexpected status {other}"),
        }
    }
    redirected
}

async fn scan_together(app: &Arc<TestApp>, code: &str, times: usize) -> usize {
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..times {
        let (app, code) = (app.clone(), code.to_owned());
        tasks.spawn(async move { scan(&app, &code, 1).await });
    }
    tasks.join_all().await.into_iter().sum()
}

/// The counter does not exist when the scans arrive, and neither does the cache
/// entry. PostgreSQL may already know some scans.
#[tokio::test]
async fn simultaneous_scans_never_exceed_the_limit() {
    let app = Arc::new(TestApp::spawn_with_redis().await);
    let mut redis = app.redis.clone().unwrap();

    for (known, expected) in [(0, 10), (4, 6), (10, 0), (25, 0)] {
        let code = create(&app, Some(10)).await;
        aggregate(&app, &code, known).await;
        let counter = format!("redixer:scans:{code}");
        assert!(!redis.exists::<_, bool>(&counter).await.unwrap());

        assert_eq!(
            scan_together(&app, &code, 50).await,
            expected,
            "{known} known"
        );
        assert_eq!(scan(&app, &code, 1).await, 0);
    }
}

#[tokio::test]
async fn an_exhausted_link_is_gone_and_its_rejections_are_not_clicks() {
    let stream = unique_code("stream");
    let app = TestApp::spawn_with(TestOptions {
        redis: true,
        click_stream_key: stream.clone(),
        ..TestOptions::default()
    })
    .await;
    let code = create(&app, Some(2)).await;
    assert_eq!(scan(&app, &code, 5).await, 2);

    let path = format!("/{code}");
    let gone = app.get(&path).await;
    assert_eq!(gone.json(), json!({ "error": "link is not available" }));
    let page = app.get_with_header(&path, "accept", "text/html").await;
    assert_eq!(page.status, StatusCode::GONE);
    assert!(page.text().contains("Este enlace ya no está disponible"));

    let clicks: usize = app.redis.clone().unwrap().xlen(&stream).await.unwrap();
    assert_eq!(clicks, 2);
    // The owner can still print the code.
    let qr = app.get(&format!("/api/links/{code}/qr")).await;
    assert_eq!(qr.status, StatusCode::OK);
}

#[tokio::test]
async fn head_answers_like_get_without_using_a_scan() {
    let app = TestApp::spawn_with_redis().await;
    let code = create(&app, Some(1)).await;
    let path = format!("/{code}");
    for _ in 0..3 {
        assert_eq!(app.head(&path).await.status, StatusCode::FOUND);
    }
    assert_eq!(scan(&app, &code, 1).await, 1);
    assert_eq!(app.head(&path).await.status, StatusCode::GONE);
}

#[tokio::test]
async fn the_limit_can_be_changed_and_counts_from_the_creation() {
    let app = TestApp::spawn_with_redis().await;
    let code = create(&app, Some(2)).await;
    assert_eq!(scan(&app, &code, 3).await, 2);

    set_limit(&app, &code, Some(3)).await;
    assert_eq!(scan(&app, &code, 3).await, 1);
    set_limit(&app, &code, Some(1)).await;
    assert_eq!(scan(&app, &code, 1).await, 0);

    // Without a limit the counter stops at 3, but the worker keeps counting. A
    // new limit must not forget the scans in between.
    set_limit(&app, &code, None).await;
    assert_eq!(scan(&app, &code, 4).await, 4);
    aggregate(&app, &code, 7).await;
    let link = set_limit(&app, &code, Some(9)).await;
    assert_eq!(link["total_clicks"], 7);
    assert_eq!(scan(&app, &code, 5).await, 2);
}

/// Clearing the redirect cache is a normal operation; see the runbook.
#[tokio::test]
async fn clearing_the_redirect_cache_keeps_the_count() {
    let app = TestApp::spawn_with_redis().await;
    let mut redis = app.redis.clone().unwrap();
    let code = create(&app, Some(3)).await;
    assert_eq!(scan(&app, &code, 2).await, 2);
    let _: () = redis.del(format!("redixer:link:v3:{code}")).await.unwrap();
    assert_eq!(scan(&app, &code, 3).await, 1);

    app.delete(&format!("/api/links/{code}")).await;
    let left: bool = redis.exists(format!("redixer:scans:{code}")).await.unwrap();
    assert!(!left, "deleting the link removes its counter");
}

/// A Redis failure lets visitors through, unless PostgreSQL alone already shows
/// that the limit was reached.
#[tokio::test]
async fn redis_failures_do_not_stop_the_redirect() {
    let without_redis = TestApp::spawn().await;
    let broken_counter = TestApp::spawn_with_redis().await;
    for app in [&without_redis, &broken_counter] {
        let code = create(app, Some(2)).await;
        if let Some(redis) = &app.redis {
            // A key of another type makes the script fail.
            let key = format!("redixer:scans:{code}");
            let _: () = redis.clone().hset(&key, "field", 1).await.unwrap();
        }
        assert_eq!(scan(app, &code, 4).await, 4);

        aggregate(app, &code, 2).await;
        if let Some(redis) = &app.redis {
            let key = format!("redixer:link:v3:{code}");
            let _: () = redis.clone().del(&key).await.unwrap();
        }
        assert_eq!(scan(app, &code, 2).await, 0);
    }
    let metrics = broken_counter.get("/metrics").await.text();
    assert!(metrics.contains("redixer_scan_limit_errors_total"));
}

/// Works without Redis: the value comes from the aggregated clicks.
#[tokio::test]
async fn limit_reached_is_reported_and_the_link_stays_active() {
    let app = TestApp::spawn().await;
    let (full, free, unlimited) = (
        create(&app, Some(5)).await,
        create(&app, Some(5)).await,
        create(&app, None).await,
    );
    for (code, total) in [(&full, 5), (&free, 4), (&unlimited, 1000)] {
        aggregate(&app, code, total).await;
    }

    let page = app.get("/api/links?status=active").await.json();
    assert_eq!(page["total"], 3);
    for item in page["items"].as_array().unwrap() {
        let code = item["code"].as_str().unwrap();
        assert_eq!(item["limit_reached"], code == full, "{item}");
        let detail = app.get(&format!("/api/links/{code}")).await.json();
        assert_eq!(&detail, item);
    }
    assert_eq!(
        set_limit(&app, &full, Some(6)).await["limit_reached"],
        false
    );
    assert_eq!(set_limit(&app, &full, Some(5)).await["limit_reached"], true);
}
