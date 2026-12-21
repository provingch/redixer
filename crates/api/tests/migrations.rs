//! Rolling back the binaries must not require reverting the database.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::{TestApp, unique_code};
use redixer_core::migrations::{MIGRATOR, migrate};
use sqlx::PgPool;
use sqlx::migrate::MigrateError;

const FUTURE_VERSION: i64 = 29990101000000;

async fn record_migration(pool: &PgPool, version: i64) {
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES ($1, 'unknown', true, '\\x00', 0)",
    )
    .bind(version)
    .execute(pool)
    .await
    .expect("failed to record migration");
}

/// Fails instead of hanging if a migration lock is left behind.
async fn migrate_in_time(pool: &PgPool) -> Result<(), MigrateError> {
    tokio::time::timeout(Duration::from_secs(20), migrate(pool))
        .await
        .expect("migration lock was not released")
}

#[tokio::test]
async fn older_binary_runs_against_a_newer_database() {
    let app = TestApp::spawn().await;
    sqlx::query("ALTER TABLE links ADD COLUMN from_the_future TEXT NOT NULL DEFAULT 'x'")
        .execute(&app.pool)
        .await
        .expect("failed to apply the newer schema");
    record_migration(&app.pool, FUTURE_VERSION).await;
    record_migration(&app.pool, FUTURE_VERSION + 1).await;

    // Without the tolerance, the binary refuses to start.
    let mut connection = app.pool.acquire().await.unwrap();
    assert!(matches!(
        MIGRATOR.run(&mut *connection).await,
        Err(MigrateError::VersionMissing(FUTURE_VERSION))
    ));
    connection.close().await.unwrap();

    // The API and the worker start at the same time.
    let (api, worker) = tokio::join!(migrate_in_time(&app.pool), migrate_in_time(&app.pool));
    api.expect("api should start");
    worker.expect("worker should start");
    migrate_in_time(&app.pool).await.expect("restart");

    let locks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' \
         AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
    )
    .fetch_one(&app.pool)
    .await
    .unwrap();
    assert_eq!(locks, 0);

    let code = unique_code("rollback");
    let response = app
        .post_json(
            "/api/links",
            &serde_json::json!({ "url": "https://example.com/", "alias": code }),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED);
    assert_eq!(app.get(&format!("/{code}")).await.status, StatusCode::FOUND);
}

#[tokio::test]
async fn other_inconsistencies_still_fail() {
    let app = TestApp::spawn().await;
    let newest = MIGRATOR.iter().map(|m| m.version).max().unwrap();

    // Unknown, but older than this binary: not explained by a rollback.
    record_migration(&app.pool, 1).await;
    record_migration(&app.pool, FUTURE_VERSION).await;
    assert!(matches!(
        migrate_in_time(&app.pool).await,
        Err(MigrateError::VersionMissing(1))
    ));

    sqlx::query("DELETE FROM _sqlx_migrations WHERE version = 1")
        .execute(&app.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE _sqlx_migrations SET checksum = '\\x00' WHERE version = $1")
        .bind(newest)
        .execute(&app.pool)
        .await
        .unwrap();
    assert!(matches!(
        migrate_in_time(&app.pool).await,
        Err(MigrateError::VersionMismatch(version)) if version == newest
    ));
}
