//! Links stored before a migration keep their data and get sane defaults.

mod common;

use common::TestApp;
use redixer_core::migrations::MIGRATOR;
use sqlx::Row;

const EDITABLE_LINKS: i64 = 20261221000004;

#[tokio::test]
async fn existing_links_become_editable_and_old_inserts_still_work() {
    let app = TestApp::spawn().await;
    // Go back to the previous schema, with a link created on it.
    for statement in [
        "ALTER TABLE links DROP COLUMN name, DROP COLUMN status, \
         DROP COLUMN updated_at, DROP COLUMN version",
        "INSERT INTO links (code, target_url, created_at, owner_id) \
         SELECT 'before', 'https://example.com/', '2026-01-02T03:04:05Z', id \
         FROM users WHERE username = 'legacy'",
    ] {
        sqlx::query(statement).execute(&app.pool).await.unwrap();
    }

    let migration = MIGRATOR
        .iter()
        .find(|migration| migration.version == EDITABLE_LINKS)
        .expect("migration is embedded");
    sqlx::raw_sql(migration.sql.clone())
        .execute(&app.pool)
        .await
        .expect("migration should apply to existing links");

    // The previous release does not know the new columns.
    sqlx::query(
        "INSERT INTO links (code, target_url, owner_id) \
         SELECT 'after', 'https://example.com/', id FROM users WHERE username = 'legacy'",
    )
    .execute(&app.pool)
    .await
    .expect("an insert without the new columns should work");

    let rows = sqlx::query(
        "SELECT name, status, version, updated_at = created_at AS untouched \
         FROM links WHERE code IN ('before', 'after')",
    )
    .fetch_all(&app.pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.get::<Option<String>, _>("name"), None);
        assert_eq!(row.get::<String, _>("status"), "active");
        assert_eq!(row.get::<i64, _>("version"), 1);
        assert!(row.get::<bool, _>("untouched"));
    }
}
