//! Database migrations, shared by the API and the worker.

use sqlx::PgPool;
use sqlx::migrate::{MigrateError, Migrator};

/// Migrations are embedded in the binaries so deployments do not need sqlx-cli.
pub static MIGRATOR: Migrator = sqlx::migrate!("../../migrations");

/// Applies the pending migrations.
///
/// A database migrated by a newer release is accepted with a warning, so an
/// older binary can be started again without reverting the schema. This is only
/// safe because migrations are additive; see `docs/deployment.md`.
///
/// Every other inconsistency still fails: a modified migration, a failed one,
/// or an unknown one older than the newest migration in this binary.
pub async fn migrate(pool: &PgPool) -> Result<(), MigrateError> {
    let mut connection = pool.acquire().await?;
    let error = match MIGRATOR.run(&mut *connection).await {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };

    // SQLx returns early without releasing its session-level advisory lock.
    // Closing the connection releases it; returning it to the pool would block
    // every other process that migrates.
    connection.close().await?;

    // SQLx reports the oldest unknown version, so if that one is newer than
    // this binary, all of them are.
    let newest_known = MIGRATOR.iter().map(|migration| migration.version).max();
    match error {
        MigrateError::VersionMissing(version) if Some(version) > newest_known => {
            tracing::warn!(
                first_unknown_version = version,
                newest_known_version = newest_known,
                "database was migrated by a newer release; continuing with an older binary"
            );
        }
        error => return Err(error),
    }

    let mut tolerant = sqlx::migrate!("../../migrations");
    tolerant.set_ignore_missing(true);
    tolerant.run(pool).await
}
