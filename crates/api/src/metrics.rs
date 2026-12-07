//! Prometheus metrics and per-request structured tracing.
//!
//! Metrics are recorded through the `metrics` facade. The recorder is installed
//! once at startup; `/metrics` renders the current snapshot. When no recorder is
//! installed (unit tests, one-off tools) the macros are no-ops.

use std::time::{Duration, Instant};

use axum::extract::{MatchedPath, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use tracing::Instrument;

use crate::state::AppState;

/// Requests slower than this emit a single warning so the hot path stays quiet
/// unless something is actually wrong.
const SLOW_REQUEST: Duration = Duration::from_millis(500);

/// Installs the process-wide Prometheus recorder and returns the handle used by
/// `/metrics`.
pub fn install() -> anyhow::Result<PrometheusHandle> {
    PrometheusBuilder::new()
        .install_recorder()
        .map_err(|error| anyhow::anyhow!("failed to install Prometheus recorder: {error}"))
}

/// Records request counts and latency for every routed request and wraps the
/// handler in a tracing span.
///
/// The `route` label is the matched template (for example
/// `/api/links/{code}`), not the concrete path, so cardinality stays bounded.
pub async fn record_http(request: Request, next: Next) -> Response {
    let method = request.method().as_str().to_owned();
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|matched| matched.as_str().to_owned())
        .unwrap_or_else(|| "unmatched".to_owned());

    let span = tracing::debug_span!("http_request", %method, route = %route);
    let start = Instant::now();
    let response = next.run(request).instrument(span).await;
    let elapsed = start.elapsed();
    let status = response.status().as_u16();

    metrics::counter!(
        "redixer_http_requests_total",
        "method" => method.clone(),
        "route" => route.clone(),
        "status" => status.to_string(),
    )
    .increment(1);
    metrics::histogram!(
        "redixer_http_request_duration_seconds",
        "method" => method.clone(),
        "route" => route.clone(),
    )
    .record(elapsed.as_secs_f64());

    if elapsed >= SLOW_REQUEST {
        tracing::warn!(
            %method,
            %route,
            status,
            latency_ms = elapsed.as_millis() as u64,
            "slow request"
        );
    } else {
        tracing::debug!(
            %method,
            %route,
            status,
            latency_ms = elapsed.as_millis() as u64,
            "request completed"
        );
    }

    response
}

/// Renders the Prometheus text exposition format.
///
/// Queue gauges are refreshed at scrape time so the endpoint reflects the
/// worker's current backlog instead of a value cached at startup.
pub async fn metrics(State(state): State<AppState>) -> Response {
    let Some(handle) = &state.metrics else {
        return (StatusCode::SERVICE_UNAVAILABLE, "metrics are not enabled").into_response();
    };

    if let Some(queue) = &state.queue {
        match queue.snapshot().await {
            Ok(snapshot) => {
                metrics::gauge!("redixer_click_stream_length").set(snapshot.length as f64);
                metrics::gauge!("redixer_click_stream_pending").set(snapshot.pending as f64);
                metrics::gauge!("redixer_click_stream_lag").set(snapshot.lag as f64);
                metrics::gauge!("redixer_click_stream_oldest_pending_age_seconds")
                    .set(snapshot.oldest_pending_age_seconds);
            }
            Err(error) => {
                tracing::warn!(error = %error, "failed to read click stream metrics");
            }
        }
    }

    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        handle.render(),
    )
        .into_response()
}
