use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use redis::Script;
use redis::aio::ConnectionManager;

use crate::error::ApiError;
use crate::state::AppState;

/// Atomic token bucket. Redis `TIME` is the clock so replicas cannot disagree,
/// and `HMGET`/`HSET` happen in one script without races.
const TOKEN_BUCKET: &str = r#"
local key = KEYS[1]
local capacity = tonumber(ARGV[1])
local refill = tonumber(ARGV[2])

local now = redis.call('TIME')
local now_seconds = tonumber(now[1]) + tonumber(now[2]) / 1000000

local values = redis.call('HMGET', key, 'tokens', 'updated_at')
local tokens = tonumber(values[1])
local updated_at = tonumber(values[2])
if tokens == nil then tokens = capacity end
if updated_at == nil then updated_at = now_seconds end

local elapsed = math.max(0, now_seconds - updated_at)
tokens = math.min(capacity, tokens + elapsed * refill)

local allowed = 0
if tokens >= 1 then
    tokens = tokens - 1
    allowed = 1
end

redis.call('HSET', key, 'tokens', tokens, 'updated_at', now_seconds)
redis.call('EXPIRE', key, math.ceil(capacity / refill) + 1)

local retry_after = 0
if allowed == 0 then
    retry_after = math.ceil((1 - tokens) / refill)
end

return {allowed, retry_after}
"#;

#[derive(Debug, Clone, Copy)]
pub struct RateLimitDecision {
    pub allowed: bool,
    pub retry_after_seconds: u64,
}

#[derive(Clone)]
pub struct RateLimiter {
    connection: ConnectionManager,
    capacity: u32,
    refill_per_second: f64,
}

impl RateLimiter {
    pub fn new(connection: ConnectionManager, capacity: u32, refill_per_second: f64) -> Self {
        Self {
            connection,
            capacity,
            refill_per_second,
        }
    }

    pub async fn check(&self, key: &str) -> Result<RateLimitDecision, redis::RedisError> {
        let mut connection = self.connection.clone();
        let (allowed, retry_after): (i64, i64) = Script::new(TOKEN_BUCKET)
            .key(format!("redixer:rate:{key}"))
            .arg(self.capacity)
            .arg(self.refill_per_second)
            .invoke_async(&mut connection)
            .await?;

        Ok(RateLimitDecision {
            allowed: allowed == 1,
            retry_after_seconds: retry_after.max(1) as u64,
        })
    }
}

/// Applies the rate limit to the management API (`/api/*`). Redirects stay out
/// of this path: they are the hot read path and rely on the cache instead.
pub async fn enforce(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let Some(rate_limiter) = &state.rate_limiter else {
        return next.run(request).await;
    };
    let client = client_key(&request);

    match rate_limiter.check(&client).await {
        Ok(decision) if decision.allowed => next.run(request).await,
        Ok(decision) => {
            metrics::counter!("redixer_rate_limit_rejections_total").increment(1);
            ApiError::RateLimited {
                retry_after_seconds: decision.retry_after_seconds,
            }
            .into_response()
        }
        Err(error) => {
            // Availability over strictness: a Redis outage should not take down
            // link management. The redirect path degrades to PostgreSQL too.
            metrics::counter!("redixer_rate_limit_errors_total").increment(1);
            tracing::warn!(error = %error, "rate limiter unavailable; allowing request");
            next.run(request).await
        }
    }
}

fn client_key(request: &Request) -> String {
    if let Some(value) = request
        .headers()
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return value.to_owned();
    }

    if let Some(value) = request
        .headers()
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return value.to_owned();
    }

    request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(address)| address.ip().to_string())
        .unwrap_or_else(|| "unknown".to_owned())
}
