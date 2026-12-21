mod common;

use axum::http::StatusCode;
use common::{TestApp, unique_code};
use serde_json::json;

fn password() -> &'static str {
    "correct-horse-battery"
}

#[tokio::test]
async fn register_login_and_logout_flow() {
    let app = TestApp::spawn().await;
    let username = unique_code("user");

    let registered = app
        .post_json(
            "/api/auth/register",
            &json!({ "username": username, "password": password() }),
        )
        .await;
    assert_eq!(registered.status, StatusCode::CREATED);
    let cookie = registered
        .header("set-cookie")
        .expect("missing session cookie")
        .split(';')
        .next()
        .expect("empty set-cookie")
        .to_owned();

    let me = app.get_with_cookie("/api/auth/me", &cookie).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.json()["username"], username);

    let logout = app
        .post_json_with_cookie("/api/auth/logout", &cookie, &json!({}))
        .await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);

    let me_after_logout = app.get_with_cookie("/api/auth/me", &cookie).await;
    assert_eq!(me_after_logout.status, StatusCode::UNAUTHORIZED);

    let wrong = app
        .post_json(
            "/api/auth/login",
            &json!({ "username": username, "password": "not-the-password" }),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);

    let logged_in = app
        .post_json(
            "/api/auth/login",
            &json!({ "username": username, "password": password() }),
        )
        .await;
    assert_eq!(logged_in.status, StatusCode::OK);
    assert!(logged_in.header("set-cookie").is_some());
}

#[tokio::test]
async fn duplicate_username_is_rejected() {
    let app = TestApp::spawn().await;
    let username = unique_code("dup");

    let first = app
        .post_json(
            "/api/auth/register",
            &json!({ "username": username, "password": password() }),
        )
        .await;
    assert_eq!(first.status, StatusCode::CREATED);

    let second = app
        .post_json(
            "/api/auth/register",
            &json!({ "username": username, "password": password() }),
        )
        .await;
    assert_eq!(second.status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn short_passwords_are_rejected() {
    let app = TestApp::spawn().await;

    let response = app
        .post_json(
            "/api/auth/register",
            &json!({ "username": unique_code("short"), "password": "123" }),
        )
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn management_endpoints_require_a_session() {
    let app = TestApp::spawn().await;

    let list = app.get_with_cookie("/api/links", "").await;
    assert_eq!(list.status, StatusCode::UNAUTHORIZED);

    let detail = app.get_with_cookie("/api/links/whatever", "").await;
    assert_eq!(detail.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn users_only_see_and_modify_their_own_links() {
    let app = TestApp::spawn().await;
    let alice = app.create_account(&unique_code("alice")).await;
    let bob = app.create_account(&unique_code("bob")).await;
    let code = unique_code("owned");

    let created = app
        .post_json_with_cookie(
            "/api/links",
            &alice,
            &json!({ "url": "https://example.com/alice", "alias": code }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);

    // The owner can read it.
    let owner_detail = app
        .get_with_cookie(&format!("/api/links/{code}"), &alice)
        .await;
    assert_eq!(owner_detail.status, StatusCode::OK);

    // Another account gets the same 404 as a non-existent code.
    let other_detail = app
        .get_with_cookie(&format!("/api/links/{code}"), &bob)
        .await;
    assert_eq!(other_detail.status, StatusCode::NOT_FOUND);

    let other_stats = app
        .get_with_cookie(&format!("/api/links/{code}/stats"), &bob)
        .await;
    assert_eq!(other_stats.status, StatusCode::NOT_FOUND);

    let other_delete = app
        .delete_with_cookie(&format!("/api/links/{code}"), &bob)
        .await;
    assert_eq!(other_delete.status, StatusCode::NOT_FOUND);

    // The owner's list contains it, Bob's does not.
    let alice_list = app.get_with_cookie("/api/links", &alice).await.json();
    let bob_list = app.get_with_cookie("/api/links", &bob).await.json();
    assert!(
        alice_list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["code"].as_str() == Some(code.as_str()))
    );
    assert!(
        !bob_list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["code"].as_str() == Some(code.as_str()))
    );

    // The public redirect still works without a session.
    let redirect = app.get(&format!("/{code}")).await;
    assert_eq!(redirect.status, StatusCode::FOUND);
}

/// Reads the counter from /metrics so the test proves the dummy verification
/// branch ran instead of relying on unstable wall-clock timings.
async fn dummy_verifications(app: &common::TestApp) -> f64 {
    let response = app.get("/metrics").await;
    assert_eq!(response.status, StatusCode::OK);

    response
        .text()
        .lines()
        .find_map(|line| {
            line.strip_prefix("redixer_login_dummy_verifications_total ")
                .map(|value| value.parse::<f64>().expect("counter value"))
        })
        .unwrap_or(0.0)
}

#[tokio::test]
async fn logins_without_a_stored_hash_still_run_argon2_verification() {
    let app = TestApp::spawn().await;
    let before = dummy_verifications(&app).await;

    let unknown = app
        .post_json(
            "/api/auth/login",
            &json!({ "username": unique_code("nobody"), "password": password() }),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.json()["error"]["code"], "invalid_credentials");

    let username = unique_code("google-only");
    sqlx::query("INSERT INTO users (username, google_sub) VALUES ($1, $2)")
        .bind(&username)
        .bind(format!("google-{}", unique_code("sub")))
        .execute(&app.pool)
        .await
        .expect("failed to create a google-only user");

    let google_only = app
        .post_json(
            "/api/auth/login",
            &json!({ "username": username, "password": password() }),
        )
        .await;
    assert_eq!(google_only.status, StatusCode::UNAUTHORIZED);
    assert_eq!(google_only.json()["error"]["code"], "invalid_credentials");

    assert!(dummy_verifications(&app).await >= before + 2.0);
}

#[tokio::test]
async fn me_alias_matches_the_legacy_auth_me_route() {
    let app = TestApp::spawn().await;
    let username = unique_code("me-user");

    let registered = app
        .post_json(
            "/api/auth/register",
            &json!({ "username": username, "password": password() }),
        )
        .await;
    assert_eq!(registered.status, StatusCode::CREATED);
    let cookie = registered
        .header("set-cookie")
        .expect("missing session cookie")
        .split(';')
        .next()
        .expect("empty set-cookie")
        .to_owned();

    let me = app.get_with_cookie("/api/me", &cookie).await;
    let legacy = app.get_with_cookie("/api/auth/me", &cookie).await;

    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(legacy.status, StatusCode::OK);
    assert_eq!(me.json(), legacy.json());
    assert_eq!(me.json()["username"], username);

    let anonymous = app.get_with_cookie("/api/me", "").await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.json()["error"]["code"], "unauthorized");
}
