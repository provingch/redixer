//! Ordering rules of the redirect cache.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use chrono::Utc;
use common::{TestApp, unique_code};
use redis::AsyncCommands;
use redixer_api::cache::{CachedEntry, CachedLink, LinkCache};
use redixer_core::LinkStatus;

fn link(version: i64, target_url: &str) -> CachedLink {
    CachedLink {
        version,
        target_url: target_url.to_owned(),
        status: LinkStatus::Active,
        expires_at: None,
        max_scans: None,
        known_scans: 0,
    }
}

async fn cached(cache: &LinkCache, code: &str) -> CachedLink {
    match cache.get(code).await.unwrap() {
        Some(CachedEntry::Link(link)) => link,
        other => panic!("expected a cached link, got {other:?}"),
    }
}

#[tokio::test]
async fn an_older_version_never_replaces_a_newer_one() {
    let app = TestApp::spawn_with_redis().await;
    let mut redis = app.redis.clone().unwrap();
    let cache = LinkCache::new(redis.clone(), Duration::from_secs(600));
    let code = unique_code("order");

    let old = link(1, "https://example.com/old");
    let new = link(2, "https://example.com/new");
    cache.store(&code, &old).await.unwrap();
    cache.store(&code, &new).await.unwrap();
    // A reader that missed the cache before the edit finishes now.
    cache.store(&code, &old).await.unwrap();
    assert_eq!(cached(&cache, &code).await, new);

    // Storing the same version again does not extend its life.
    let key = format!("redixer:link:v3:{code}");
    let _: () = redis.expire(&key, 100).await.unwrap();
    cache.store(&code, &new).await.unwrap();
    let ttl: i64 = redis.ttl(&key).await.unwrap();
    assert!(ttl <= 100, "{ttl}");

    // A deleted link stays deleted, whatever version arrives.
    cache.invalidate(&code).await.unwrap();
    cache
        .store(&code, &link(99, "https://example.com/late"))
        .await
        .unwrap();
    assert!(matches!(
        cache.get(&code).await.unwrap(),
        Some(CachedEntry::Deleted)
    ));
}

#[tokio::test]
async fn concurrent_writers_leave_the_newest_version() {
    let app = TestApp::spawn_with_redis().await;
    let cache = LinkCache::new(app.redis.clone().unwrap(), Duration::from_secs(600));
    let code = unique_code("race");

    let writers: Vec<_> = (1..=50)
        .map(|version| {
            let (cache, code) = (cache.clone(), code.clone());
            tokio::spawn(async move { cache.store(&code, &link(version, "https://e.com")).await })
        })
        .collect();
    for writer in writers {
        writer.await.unwrap().unwrap();
    }

    assert_eq!(cached(&cache, &code).await.version, 50);
}

#[tokio::test]
async fn entries_live_at_least_a_minute_and_at_most_the_ttl() {
    let app = TestApp::spawn_with_redis().await;
    let mut redis = app.redis.clone().unwrap();
    let cache = LinkCache::new(redis.clone(), Duration::from_secs(600));

    for (expires_in, expected) in [(-5, 59..=60), (300, 298..=300), (9000, 599..=600)] {
        let code = unique_code("ttl");
        let mut link = link(1, "https://example.com/");
        link.expires_at = Some(Utc::now() + chrono::Duration::seconds(expires_in));
        cache.store(&code, &link).await.unwrap();
        let ttl: i64 = redis.ttl(format!("redixer:link:v3:{code}")).await.unwrap();
        assert!(expected.contains(&ttl), "{expires_in}: {ttl}");
    }
}

#[tokio::test]
async fn entries_of_previous_formats_are_ignored() {
    let app = TestApp::spawn_with_redis().await;
    let code = unique_code("v1");
    app.post_json(
        "/api/links",
        &serde_json::json!({ "url": "https://example.com/current", "alias": code }),
    )
    .await;
    let mut redis = app.redis.clone().unwrap();
    for (prefix, entry) in [
        (
            "redixer:link:",
            r#"{"state":"link","target_url":"https://example.com/old","expires_at":null}"#,
        ),
        (
            "redixer:link:v2:",
            r#"{"state":"link","version":9,"target_url":"https://example.com/old","status":"active","expires_at":null}"#,
        ),
    ] {
        let _: () = redis
            .set_ex(format!("{prefix}{code}"), entry, 60)
            .await
            .unwrap();
    }

    let redirect = app.get(&format!("/{code}")).await;
    assert_eq!(redirect.status, StatusCode::FOUND);
    assert_eq!(
        redirect.header("location"),
        Some("https://example.com/current")
    );
}

/// With and without Redis, on a cache miss and on a hit.
#[tokio::test]
async fn paused_links_are_gone() {
    for app in [TestApp::spawn().await, TestApp::spawn_with_redis().await] {
        let code = unique_code("paused");
        sqlx::query(
            "INSERT INTO links (code, target_url, status, owner_id) \
             VALUES ($1, 'https://example.com/', 'paused', $2)",
        )
        .bind(&code)
        .bind(app.user_id)
        .execute(&app.pool)
        .await
        .unwrap();

        for _ in 0..2 {
            let response = app.get(&format!("/{code}")).await;
            assert_eq!(response.status, StatusCode::GONE);
            assert_eq!(response.json()["error"], "link is not available");
        }
        let page = app
            .get_with_header(&format!("/{code}"), "accept", "text/html")
            .await;
        assert_eq!(page.status, StatusCode::GONE);
        assert!(page.text().contains("Este enlace ya no está disponible"));
    }
}
