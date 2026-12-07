<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/redixer-logo-horizontal-for-dark-bg.svg">
  <img alt="redixer" src="assets/redixer-logo-horizontal-for-light-bg.svg" width="360">
</picture>

# redixer

A high-performance URL shortener with asynchronous click analytics, written in Rust.

> **Status: Phase 2 — cache and rate limiting.** Create links, redirect through a
> Redis cache-aside layer, rate-limit the management API, and expose a health
> check. Click analytics, observability, and benchmarks are planned in later
> phases.

## Why another URL shortener?

Most of the traffic in a shortener is reads: a tiny redirect endpoint that must
stay fast under load. redixer is a portfolio project that optimizes that read
path while keeping click writes off the critical path:

1. Serve the redirect from Redis when possible (Phase 2).
2. Fall back to PostgreSQL and populate the cache on a miss (Phase 2).
3. Publish a click event to a Redis Stream and respond immediately (Phase 3).
4. Aggregate events asynchronously in a worker (Phase 3).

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
- Base62 short codes derived from a PostgreSQL sequence.
- URL validation: `http`/`https` only, length limit, blocked local/private hosts.
- Redis failures fail open: redirects fall back to PostgreSQL and the API keeps
  working without the cache or limiter.
- Compile-time checked SQL with `sqlx`.
- Integration tests against real PostgreSQL and Redis through `testcontainers`.

## Architecture

```mermaid
flowchart LR
    Client[Client] -->|POST /api/links| API[redixer-api]
    Client -->|GET /:code| API
    API -->|cache-aside| Redis[(Redis)]
    API -->|read/write| PG[(PostgreSQL)]
    API -->|rate limit| Redis
    API -.->|XADD click events, Phase 3| Stream[(Redis Stream)]
    Worker[redixer-worker] -.->|XREADGROUP, Phase 3| Stream
    Worker -.->|aggregate| PG
```

Phase 2 puts Redis in front of the redirect read path and uses the same
connection for atomic rate limiting. PostgreSQL remains the source of truth, so
Redis can be unavailable without dropping traffic.

See [docs/architecture.md](docs/architecture.md) for the design decisions behind
the cache, rate limiter, short codes, `302` redirects, soft deletes, and URL
validation.

## Endpoints

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/` | Minimal landing page and create-link form. |
| `GET` | `/health` | Liveness/readiness check (queries PostgreSQL). |
| `POST` | `/api/links` | Create a short link. |
| `GET` | `/:code` | Redirect to the target URL. |
| `GET` | `/api/links/:code` | Link details. |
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

## Quick start

Requirements: Rust stable and Docker with Compose.

```bash
cp .env.example .env
docker compose up -d
cargo run -p redixer-api
```

The API runs migrations on startup. Check it:

```bash
curl http://localhost:8080/health
```

### Deploy with Docker Compose

`Dockerfile` builds a small release image with the offline SQL cache, and
`docker-compose.prod.yml` runs the API, PostgreSQL, and Redis without publishing
the databases. Create a `.env` next to the compose file:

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
  api/    HTTP server (axum): create, redirect, detail, delete
  core/   Shared models, config, errors, short codes, validation
migrations/
docs/
assets/
```

`crates/worker` arrives in Phase 3, when click events move to Redis Streams.

## Roadmap

- [x] Phase 1 — MVP: workspace, PostgreSQL, create/redirect, tests, CI.
- [x] Phase 2 — Redis cache-aside, Lua rate limiting, cache invalidation.
- [ ] Phase 3 — Click events in Redis Streams, worker, aggregation, stats API.
- [ ] Phase 4 — Structured tracing, Prometheus metrics, Grafana dashboard.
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
- Click analytics and metrics are not implemented; those are Phase 3 and 4.

## License

MIT. See [LICENSE](LICENSE).
