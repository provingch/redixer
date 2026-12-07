//! Click aggregation worker for redixer.

pub mod repository;
pub mod worker;

pub use worker::{Worker, WorkerOptions};

/// Migrations are embedded so the worker can start independently of the API.
pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations");
