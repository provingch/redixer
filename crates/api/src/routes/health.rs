use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::Serialize;
use utoipa::ToSchema;

use crate::state::AppState;

const DATABASE_CHECK_TIMEOUT: Duration = Duration::from_secs(2);
const REDIS_CHECK_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Serialize, ToSchema)]
pub(crate) struct HealthResponse {
    status: &'static str,
    database: &'static str,
    redis: &'static str,
}

#[utoipa::path(
    get,
    path = "/health",
    tags = ["meta"],
    responses(
        (status = 200, description = "Dependencies are reachable", body = HealthResponse),
        (status = 503, description = "Database is down or timed out", body = HealthResponse),
    )
)]
pub async fn health(State(state): State<AppState>) -> impl IntoResponse {
    // Redis is a best-effort dependency: a miss only degrades redirects to
    // PostgreSQL, so it never makes the service report unhealthy.
    let redis = match &state.cache {
        Some(cache) => match tokio::time::timeout(REDIS_CHECK_TIMEOUT, cache.ping()).await {
            Ok(Ok(())) => "up",
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "health check redis ping failed");
                "down"
            }
            Err(_) => {
                tracing::warn!("health check redis ping timed out");
                "timeout"
            }
        },
        None => "disabled",
    };

    let result = tokio::time::timeout(
        DATABASE_CHECK_TIMEOUT,
        sqlx::query("SELECT 1").execute(&state.pool),
    )
    .await;

    match result {
        Ok(Ok(_)) => (
            StatusCode::OK,
            Json(HealthResponse {
                status: "ok",
                database: "up",
                redis,
            }),
        ),
        Ok(Err(error)) => {
            tracing::warn!(error = %error, "health check database query failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(HealthResponse {
                    status: "degraded",
                    database: "down",
                    redis,
                }),
            )
        }
        Err(_) => {
            tracing::warn!("health check database query timed out");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(HealthResponse {
                    status: "degraded",
                    database: "timeout",
                    redis,
                }),
            )
        }
    }
}
