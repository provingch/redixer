<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/redixer-logo-horizontal-for-dark-bg.svg">
  <img alt="redixer" src="assets/redixer-logo-horizontal-for-light-bg.svg" width="360">
</picture>

# redixer

A high-performance URL shortener with asynchronous click analytics, written in Rust.

> **Status: Phase 4 — observability.** Create links, redirect through a Redis
> cache-aside layer, rate-limit the management API, publish click events to Redis
> Streams, aggregate them asynchronously, query per-link stats, and scrape
> Prometheus metrics with a ready-to-import Grafana dashboard.

## Why another URL shortener?

Most of the traffic in a shortener is reads: a tiny redirect endpoint that must
stay fast under load. redixer is a portfolio project that optimizes that read
path while keeping click writes off the critical path:

1. Serve the redirect from Redis when possible (Phase 2).
2. Fall back to PostgreSQL and populate the cache on a miss (Phase 2).
3. Publish a click event to a Redis Stream and respond immediately (Phase 3).
4. Aggregate events asynchronously in a worker and expose stats (Phase 3).

The project is also a deliberate Rust learning exercise, so the code favors
clarity and small, explainable trade-offs over cleverness.

## Features (current)

- `GET /` with a minimal landing page and a create-link form.
- `GET /health` with real PostgreSQL and Redis checks.
- `POST /api/links` with optional custom alias and expiration.
- `GET /:code` with `302 Found` redirects served from a Redis cache-aside layer.
- Cache invalidation on delete with short-lived tombstones.
- Atomic Lua token-bucket rate limiting on `/api/*`, keyed by client IP.
- `GET /api/links/:code` and `DELETE /api/links/:code` (soft delete).
- Click events published to a Redis Stream without synchronous analytics writes.
- Background worker with a consumer group, pending-event reclaim, retries, and
  `XACK` after commit.
- `GET /api/links/:code/stats` with all-time totals and a UTC daily series.
- Prometheus metrics for HTTP traffic, cache outcomes, rate limiting, link
  lifecycle, click publishing, and click-stream backlog.
- Structured tracing with per-request spans and warnings for slow requests.
- A versioned Grafana dashboard in `docs/grafana-dashboard.json`.
- Base62 short codes derived from a PostgreSQL sequence.
- URL validation: `http`/`https` only, length limit, blocked local/private hosts.
- Redis failures fail open: redirects fall back to PostgreSQL and the API keeps
  working without the cache, limiter, or click publishing.
- Compile-time checked SQL with `sqlx`.
- Integration tests against real PostgreSQL and Redis through `testcontainers`.

## Architecture

```mermaid
flowchart LR
    Client[Client] -->|POST /api/links| API[redixer-api]
    Client -->|GET /:code| API
    API -->|cache-aside + rate limit| Redis[(Redis)]
    API -->|read/write| PG[(PostgreSQL)]
    API -->|XADD click events| Stream[(Redis Stream)]
    Worker[redixer-worker] -->|XREADGROUP| Stream
    Worker -->|aggregate| PG
```

Phase 3 keeps PostgreSQL as the source of truth and moves click writes off the
redirect path: the API publishes to Redis, and the worker turns events into
aggregates in bounded batches.

See [docs/architecture.md](docs/architecture.md) for the design decisions behind
the cache, rate limiter, click stream, short codes, `302` redirects, soft deletes,
and URL validation.

## Endpoints

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/` | Minimal landing page and create-link form. |
| `GET` | `/health` | Liveness/readiness check (queries PostgreSQL). |
| `POST` | `/api/links` | Create a short link. |
| `GET` | `/:code` | Redirect to the target URL. |
| `GET` | `/api/links/:code` | Link details. |
| `GET` | `/api/links/:code/stats` | All-time and daily click stats. |
| `GET` | `/metrics` | Prometheus text exposition. |
| `DELETE` | `/api/links/:code` | Soft-delete a link. |

`/api/*` is rate limited per client IP. Redirects are not, because they are the
hot read path; when the limiter is exceeded the API returns `429 Too Many
Requests` with a `Retry-After` header.

### Create a link

```bash
curl -i -X POST http://localhost:8080/api/links \
  -H 'content-type: application/json' \
  -d '{"url":"https://example.com/landing","alias":"example","expires_at":null}'
```

```json
{
  "code": "example",
  "short_url": "http://localhost:8080/example",
  "target_url": "https://example.com/landing",
  "created_at": "2026-12-06T20:30:00Z",
  "expires_at": null
}
```

### Link stats

```bash
curl 'http://localhost:8080/api/links/example/stats?days=3'
```

```json
{
  "code": "example",
  "total_clicks": 42,
  "last_clicked_at": "2026-12-06T20:35:00Z",
  "days": 3,
  "window_clicks": 5,
  "daily": [
    { "date": "2026-12-04", "clicks": 0 },
    { "date": "2026-12-05", "clicks": 2 },
    { "date": "2026-12-06", "clicks": 3 }
  ]
}
```

`days` defaults to `7` and must be between `1` and `90`. The series always has
exactly `days` entries, with zeroes for days without clicks. Stats are
eventually consistent: the worker aggregates events asynchronously.

## Observability

The API exposes Prometheus text metrics at `GET /metrics` on the same port as
the HTTP server. The exporter is in-process, so there is no separate sidecar.

| Metric | Type | Description |
| --- | --- | --- |
| `redixer_http_requests_total` | counter | Requests by `method`, matched `route`, and `status`. |
| `redixer_http_request_duration_seconds` | histogram | Request latency by `method` and `route`. |
| `redixer_links_created_total` | counter | Links created through the management API. |
| `redixer_links_deleted_total` | counter | Links soft-deleted through the management API. |
| `redixer_redirect_cache_hits_total` | counter | Redirects served from Redis. |
| `redixer_redirect_cache_misses_total` | counter | Redirects that fell back to PostgreSQL. |
| `redixer_redirect_cache_errors_total` | counter | Cache read failures that fell back to PostgreSQL. |
| `redixer_redirect_not_found_total` | counter | Unknown or deleted codes. |
| `redixer_redirect_expired_total` | counter | Expired links (`410 Gone`). |
| `redixer_click_events_published_total` | counter | Click events appended to the stream. |
| `redixer_click_publish_errors_total` | counter | Failed click event publishes. |
| `redixer_rate_limit_rejections_total` | counter | Management requests rejected with `429`. |
| `redixer_rate_limit_errors_total` | counter | Limiter failures that failed open. |
| `redixer_click_stream_length` | gauge | Approximate number of events in the stream. |
| `redixer_click_stream_pending` | gauge | Events delivered but not yet acknowledged. |
| `redixer_click_stream_lag` | gauge | Events never delivered to the consumer group. |
| `redixer_click_stream_oldest_pending_age_seconds` | gauge | Age of the oldest pending event. |

The `route` label is the matched template (for example `/api/links/{code}`),
not the concrete URL, so cardinality stays bounded. Queue gauges are queried
from Redis when `/metrics` is scraped, not on the redirect path; if Redis is
unavailable the queue gauges are skipped and the rest of the exposition still
renders.

A minimal Prometheus scrape configuration:

```yaml
scrape_configs:
  - job_name: redixer
    metrics_path: /metrics
    static_configs:
      - targets: ["127.0.0.1:8080"]
```

Import `docs/grafana-dashboard.json` into Grafana and select your Prometheus
data source. The dashboard covers redirect throughput, cache hit ratio, HTTP
latency percentiles, link lifecycle, click publishing, rate limiting, and
click-stream backlog.

Logs use `tracing` with key/value fields. At `RUST_LOG=info,redixer_api=debug`
each request emits a span and a completion event with `status` and `latency_ms`;
requests slower than 500 ms are logged at `WARN`. The worker logs aggregated
batch sizes, malformed events, and aggregation failures with the same fields.

## Quick start

Requirements: Rust stable and Docker with Compose.

```bash
cp .env.example .env
docker compose up -d
cargo run -p redixer-api
```

In another terminal, start the click worker:

```bash
cargo run -p redixer-worker
```

The API runs migrations on startup; the worker also embeds them so it can start
independently. Check the API:

```bash
curl http://localhost:8080/health
```

### Deploy with Docker Compose

`Dockerfile` builds a small release image with the offline SQL cache and both
`redixer-api` and `redixer-worker` binaries. `docker-compose.prod.yml` runs the
API, worker, PostgreSQL, and Redis without publishing the databases. Create a
`.env` next to the compose file:

```bash
POSTGRES_PASSWORD=<strong-random-password>
PUBLIC_BASE_URL=http://203.0.113.10:8080
```

```bash
docker compose -f docker-compose.prod.yml up -d --build
```

The API binds to `127.0.0.1:8080`, so put nginx or Caddy in front for public
traffic and TLS. PostgreSQL and Redis stay on the internal Compose network.

### Configuration

| Variable | Default | Description |
| --- | --- | --- |
| `REDIXER_DATABASE_URL` | — (required) | PostgreSQL connection string. |
| `REDIXER_REDIS_URL` | `redis://127.0.0.1:6379` | Redis connection string. |
| `REDIXER_BIND_ADDR` | `0.0.0.0:8080` | HTTP listen address. |
| `REDIXER_PUBLIC_BASE_URL` | `http://localhost:8080` | Base URL used to build short links. |
| `REDIXER_DATABASE_MAX_CONNECTIONS` | `10` | PostgreSQL pool size. |
| `REDIXER_CACHE_TTL_SECONDS` | `3600` | Upper bound for cached redirects. |
| `REDIXER_RATE_LIMIT_CAPACITY` | `30` | Token-bucket capacity per client. |
| `REDIXER_RATE_LIMIT_REFILL_PER_SECOND` | `0.5` | Tokens replenished per second. |
| `REDIXER_CLICK_STREAM_KEY` | `redixer:clicks` | Redis Stream for click events. |
| `REDIXER_CLICK_CONSUMER_GROUP` | `redixer-workers` | Worker consumer group. |
| `REDIXER_CLICK_STREAM_MAX_LEN` | `100000` | Approximate stream trim threshold. |
| `REDIXER_WORKER_CONSUMER_NAME` | `worker-1` | Consumer name used by the worker. |
| `REDIXER_WORKER_BATCH_SIZE` | `100` | Events processed per batch. |
| `REDIXER_WORKER_BLOCK_MS` | `5000` | `XREADGROUP` block timeout. |
| `REDIXER_WORKER_CLAIM_IDLE_MS` | `60000` | Idle time before reclaiming pending events. |

`DATABASE_URL` is also expected by `sqlx-cli` for `cargo sqlx prepare` and
`sqlx migrate`; `.env.example` sets both to the same local database.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
```

Integration tests start real PostgreSQL and Redis containers with
`testcontainers`, so Docker must be running by default. Without Docker, point
`TEST_DATABASE_URL` and `TEST_REDIS_URL` at local servers; each test creates a
throwaway database:

```bash
TEST_DATABASE_URL=postgres://postgres@localhost:5432/postgres \
TEST_REDIS_URL=redis://localhost:6379 \
  cargo test --workspace --all-targets
```

Tests that do not exercise caching skip Redis entirely. Cache keys include a
unique code per run, so a shared local Redis does not leak state between tests.

Unit tests for the `core` crate never need a database:

```bash
cargo test -p redixer-core
```

### Compile-time checked SQL

Queries use `sqlx::query!` / `query_as!`, so the build needs either a live
database or an offline query cache. The repository commits `.sqlx/`:

```bash
# With PostgreSQL running and migrations applied:
cargo sqlx prepare --workspace -- --all-targets
```

CI builds with `SQLX_OFFLINE=true` and does not need a database to compile.

## Project layout

```text
crates/
  api/    HTTP server (axum): create, redirect, detail, delete, stats
  core/   Shared models, config, errors, short codes, validation, events
  worker/ Redis Stream consumer and PostgreSQL aggregation
migrations/
docs/
assets/
```

The API and worker share `redixer-core` for configuration and event types.

## Roadmap

- [x] Phase 1 — MVP: workspace, PostgreSQL, create/redirect, tests, CI.
- [x] Phase 2 — Redis cache-aside, Lua rate limiting, cache invalidation.
- [x] Phase 3 — Click events in Redis Streams, worker, aggregation, stats API.
- [x] Phase 4 — Structured tracing, Prometheus metrics, Grafana dashboard.
- [ ] Phase 5 — k6 benchmarks with and without cache/queue.
- [ ] Phase 6 — Frontend, QR codes, API keys, final docs and demo.

## Limitations

- Short codes are sequential base62 values, so they are predictable. This is
  documented as a deliberate trade-off; aliases and a future permutation can
  mitigate it.
- URL validation does not resolve DNS. The server never fetches destination
  URLs, but DNS rebinding is not fully preventable at creation time.
- Expired links are rejected on redirect but not physically deleted yet.
- Deleting a link writes a 5-minute tombstone instead of deleting the cache key;
  this closes the race with a concurrent cache fill at the cost of a small,
  bounded number of tombstone keys.
- Rate limiting is per API instance/Redis, not per API key yet.
- Click stats are eventually consistent and lag by up to one worker batch and
  block interval.
- The stream uses an approximate `MAXLEN`, so an extreme backlog can drop the
  oldest unread events. Raw `click_events` rows are not pruned yet.
- A single worker processes batches sequentially; running replicas requires
  distinct consumer names and a suitable claim idle time.
- Metrics are exposed by the API only. Worker throughput is inferred from the
  click-stream gauges and the `aggregated click events` logs.
- `/metrics` is served on the same port as the public API. Restrict it at the
  reverse proxy if the deployment should not expose operational data.

## License

MIT. See [LICENSE](LICENSE).
