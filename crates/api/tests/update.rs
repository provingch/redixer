//! `PATCH /api/links/{code}`.

mod common;

use std::sync::Arc;

use axum::http::StatusCode;
use common::{TestApp, TestResponse, unique_code};
use redis::AsyncCommands;
use serde_json::{Value, json};

const JSON: (&str, &str) = ("content-type", "application/json");

async fn create(app: &TestApp, prefix: &str) -> String {
    let code = unique_code(prefix);
    let body = json!({ "url": "https://example.com/original", "alias": code });
    let created = app.post_json("/api/links", &body).await;
    assert_eq!(created.status, StatusCode::CREATED);
    code
}

async fn patch(app: &TestApp, code: &str, body: &Value) -> TestResponse {
    let path = format!("/api/links/{code}");
    app.send("PATCH", &path, &[JSON], &body.to_string()).await
}

async fn detail(app: &TestApp, code: &str) -> Value {
    app.get(&format!("/api/links/{code}")).await.json()
}

async fn location(app: &TestApp, code: &str) -> Option<String> {
    let response = app.get(&format!("/{code}")).await;
    response.header("location").map(str::to_owned)
}

#[tokio::test]
async fn each_field_changes_alone_and_null_clears_it() {
    let app = TestApp::spawn().await;
    let code = create(&app, "field").await;
    let mut expected = detail(&app, &code).await;
    assert_eq!(expected["name"], Value::Null);
    assert_eq!(expected["status"], "active");
    assert_eq!(expected["updated_at"], expected["created_at"]);

    for (change, stored) in [
        (json!({ "url": "https://example.com/new" }), "target_url"),
        (json!({ "name": "  Menú ☀ " }), "name"),
        (json!({ "status": "paused" }), "status"),
        (
            json!({ "expires_at": "2099-01-02T03:04:05Z" }),
            "expires_at",
        ),
        (json!({ "max_scans": 1_000_000_000 }), "max_scans"),
        (json!({ "max_scans": null }), "max_scans"),
        (json!({ "name": null }), "name"),
        (json!({ "expires_at": null }), "expires_at"),
        (json!({ "status": "active" }), "status"),
    ] {
        let response = patch(&app, &code, &change).await;
        assert_eq!(response.status, StatusCode::OK, "{change}");
        let updated = response.json();
        assert_ne!(updated["updated_at"], expected["updated_at"], "{change}");

        let value = change.as_object().unwrap().values().next().unwrap();
        expected[stored] = match value.as_str() {
            Some(text) => json!(text.trim()),
            None => value.clone(),
        };
        expected["updated_at"] = updated["updated_at"].clone();
        assert_eq!(updated, expected, "{change}");
        assert_eq!(detail(&app, &code).await, expected, "{change}");
    }
}

/// The printed code does not change, and the edit is visible at once although
/// the previous redirect was cached.
#[tokio::test]
async fn edits_reach_a_cached_redirect_immediately() {
    let app = TestApp::spawn_with_redis().await;
    let code = create(&app, "hot").await;
    let qr = format!("/api/links/{code}/qr");
    let printed = app.get(&qr).await.body;
    assert_eq!(
        location(&app, &code).await.as_deref(),
        Some("https://example.com/original")
    );

    patch(&app, &code, &json!({ "url": "https://example.com/new" })).await;
    assert_eq!(
        location(&app, &code).await.as_deref(),
        Some("https://example.com/new")
    );
    assert_eq!(app.get(&qr).await.body, printed);

    patch(&app, &code, &json!({ "status": "paused" })).await;
    assert_eq!(app.get(&format!("/{code}")).await.status, StatusCode::GONE);
    patch(&app, &code, &json!({ "status": "active" })).await;
    assert!(location(&app, &code).await.is_some());

    app.delete(&format!("/api/links/{code}")).await;
    let gone = patch(&app, &code, &json!({ "status": "active" })).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.get(&format!("/{code}")).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn an_expired_link_can_be_extended() {
    let app = TestApp::spawn_with_redis().await;
    let code = create(&app, "extend").await;
    sqlx::query("UPDATE links SET expires_at = now() - interval '1 minute' WHERE code = $1")
        .bind(&code)
        .execute(&app.pool)
        .await
        .unwrap();
    assert_eq!(app.get(&format!("/{code}")).await.status, StatusCode::GONE);

    let extended = patch(&app, &code, &json!({ "expires_at": null })).await;
    assert_eq!(extended.status, StatusCode::OK);
    assert!(location(&app, &code).await.is_some());
}

/// The new destination is as untrusted as the first one.
#[tokio::test]
async fn urls_follow_the_same_rules_as_on_creation() {
    let app = TestApp::spawn().await;
    let code = create(&app, "rules").await;
    let long = format!("https://example.com/{}", "a".repeat(2048));

    for (url, error) in [
        ("", "url_required"),
        (long.as_str(), "url_too_long"),
        ("example.com", "invalid_url"),
        ("https://exa\0mple.com/", "invalid_url"),
        ("javascript:alert(1)", "invalid_url_scheme"),
        (
            "https://user:pass@example.com/",
            "url_credentials_not_allowed",
        ),
        ("http://localhost/", "blocked_host"),
        ("http://169.254.169.254/", "blocked_host"),
        ("http://2130706433/", "blocked_host"),
        ("http://[::ffff:127.0.0.1]/", "blocked_host"),
    ] {
        let body = json!({ "url": url });
        for response in [
            app.post_json("/api/links", &body).await,
            patch(&app, &code, &body).await,
        ] {
            assert_eq!(response.status, StatusCode::BAD_REQUEST, "{url:?}");
            assert_eq!(response.json()["error"]["code"], error, "{url:?}");
        }
    }

    // NUL outside the host is encoded, never stored raw.
    let encoded = patch(&app, &code, &json!({ "url": "https://example.com/a\0b" })).await;
    assert_eq!(encoded.json()["target_url"], "https://example.com/a%00b");
}

#[tokio::test]
async fn invalid_changes_are_rejected_as_a_whole() {
    let app = TestApp::spawn().await;
    let code = create(&app, "invalid").await;
    let before = detail(&app, &code).await;

    for (body, error) in [
        (json!({}), "invalid_request"),
        (json!([]), "invalid_request"),
        (json!({ "url": null }), "invalid_request"),
        (json!({ "status": null }), "invalid_request"),
        (json!({ "status": "expired" }), "invalid_request"),
        (json!({ "name": 7 }), "invalid_request"),
        (json!({ "code": "other" }), "invalid_request"),
        (json!({ "max_scans": "10" }), "invalid_request"),
        (json!({ "max_scans": 1.5 }), "invalid_request"),
        (json!({ "max_scans": 0 }), "invalid_max_scans"),
        (json!({ "max_scans": -1 }), "invalid_max_scans"),
        (json!({ "max_scans": 1_000_000_001 }), "invalid_max_scans"),
        (json!({ "name": "" }), "invalid_name"),
        (json!({ "name": "a\0b" }), "invalid_name"),
        (json!({ "name": "ñ".repeat(101) }), "invalid_name"),
        (
            json!({ "expires_at": "2020-01-01T00:00:00Z" }),
            "expiration_in_past",
        ),
        (
            json!({ "name": "ok", "url": "http://localhost/" }),
            "blocked_host",
        ),
    ] {
        let response = patch(&app, &code, &body).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(response.json()["error"]["code"], error, "{body}");
    }
    assert_eq!(detail(&app, &code).await, before);
}

#[tokio::test]
async fn only_the_owner_can_edit() {
    let app = TestApp::spawn().await;
    let code = create(&app, "owner").await;
    let path = format!("/api/links/{code}");
    let body = json!({ "url": "https://example.com/stolen" }).to_string();

    let stranger = app.create_account("stranger").await;
    let foreign = app
        .send("PATCH", &path, &[JSON, ("cookie", &stranger)], &body)
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    let anonymous = app
        .send("PATCH", &path, &[JSON, ("cookie", "none=1")], &body)
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    let other_site = app
        .send(
            "PATCH",
            &path,
            &[JSON, ("sec-fetch-site", "cross-site")],
            &body,
        )
        .await;
    assert_eq!(other_site.status, StatusCode::FORBIDDEN);

    let unknown = patch(&app, "no-such-link", &json!({ "name": "x" })).await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let nul = patch(&app, "a%00b", &json!({ "name": "x" })).await;
    assert_eq!(nul.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        location(&app, &code).await.as_deref(),
        Some("https://example.com/original")
    );
}

#[tokio::test]
async fn concurrent_edits_keep_every_field_and_the_cache_agrees() {
    let app = Arc::new(TestApp::spawn_with_redis().await);
    let code = create(&app, "race").await;
    location(&app, &code).await;

    let mut changes: Vec<_> = (0..20)
        .map(|n| json!({ "url": format!("https://example.com/{n}") }))
        .collect();
    changes.push(json!({ "name": "kept" }));
    changes.push(json!({ "expires_at": "2099-01-01T00:00:00Z" }));

    let mut tasks = tokio::task::JoinSet::new();
    for change in changes {
        let (editor, edited) = (app.clone(), code.clone());
        tasks.spawn(async move {
            let response = patch(&editor, &edited, &change).await;
            assert_eq!(response.status, StatusCode::OK);
        });
        // Readers fill the cache while the edits run.
        let (reader, read) = (app.clone(), code.clone());
        tasks.spawn(async move {
            assert!(location(&reader, &read).await.is_some());
        });
    }
    tasks.join_all().await;

    let stored = detail(&app, &code).await;
    assert_eq!(stored["name"], "kept");
    assert_eq!(stored["expires_at"], "2099-01-01T00:00:00Z");
    assert_eq!(
        location(&app, &code).await.as_deref(),
        stored["target_url"].as_str()
    );
}

#[tokio::test]
async fn a_failed_cache_write_does_not_fail_the_edit() {
    let app = TestApp::spawn_with_redis().await;
    let code = create(&app, "broken").await;
    // A key of another type makes every cache read and write fail.
    let mut redis = app.redis.clone().unwrap();
    let key = format!("redixer:link:v3:{code}");
    let _: () = redis.hset(&key, "field", "value").await.unwrap();

    let response = patch(&app, &code, &json!({ "url": "https://example.com/new" })).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()["target_url"], "https://example.com/new");
    assert_eq!(
        location(&app, &code).await.as_deref(),
        Some("https://example.com/new")
    );
    let metrics = app.get("/metrics").await.text();
    assert!(metrics.contains(r#"redixer_cache_write_errors_total{operation="update"}"#));
}

#[tokio::test]
async fn links_can_be_named_on_creation() {
    let app = TestApp::spawn().await;
    let body = json!({ "url": "https://example.com/", "name": " Folleto " });
    let created = app.post_json("/api/links", &body).await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.json()["name"], "Folleto");

    let body = json!({ "url": "https://example.com/", "name": " " });
    let rejected = app.post_json("/api/links", &body).await;
    assert_eq!(rejected.json()["error"]["code"], "invalid_name");
}

/// Every link has exactly one status, so the three totals add up.
#[tokio::test]
async fn the_listing_separates_active_paused_and_expired() {
    let app = TestApp::spawn().await;
    for (code, status, expires_in) in [
        ("f-active", "active", None),
        ("f-later", "active", Some("1 day")),
        ("f-paused", "paused", Some("1 day")),
        ("f-expired", "active", Some("-1 day")),
        ("f-both", "paused", Some("-1 day")),
    ] {
        sqlx::query(
            "INSERT INTO links (code, target_url, status, expires_at, owner_id) \
             VALUES ($1, 'https://example.com/', $2, now() + $3::interval, $4)",
        )
        .bind(code)
        .bind(status)
        .bind(expires_in)
        .bind(app.user_id)
        .execute(&app.pool)
        .await
        .unwrap();
    }

    for (filter, expected) in [
        ("active", ["f-active", "f-later"].as_slice()),
        ("paused", &["f-paused"]),
        ("expired", &["f-both", "f-expired"]),
    ] {
        let page = app.get(&format!("/api/links?status={filter}")).await.json();
        let mut codes: Vec<_> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["code"].as_str().unwrap())
            .collect();
        codes.sort_unstable();
        assert_eq!(codes, expected, "{filter}");
        assert_eq!(page["total"], expected.len(), "{filter}");
    }
}
