<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/redixer-logo-horizontal-for-dark-bg.svg">
  <img alt="redixer" src="assets/redixer-logo-horizontal-for-light-bg.svg" width="360">
</picture>

# redixer

A high-performance URL shortener with asynchronous click analytics, written in Rust.

> **Status: Phase 6 — accounts and frontend.** Create links, redirect through a
> Redis cache-aside layer, rate-limit the management API, publish click events to
> Redis Streams, aggregate them asynchronously, query per-link stats, and sign in
> with a local account or Google. Every account only sees its own links.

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

- Embedded dashboard at `/` with username/password and Google sign-in.
- `GET /health` with real PostgreSQL and Redis checks, and Prometheus metrics at
  `/metrics`.
- Local accounts hashed with Argon2id and server-side sessions stored in
  PostgreSQL. The browser only holds an `HttpOnly` session cookie.
- Links are owned by the account that created them. Management endpoints return
  `404` for links owned by another account.
- `POST /api/links` with optional custom alias and expiration.
- `GET /:code` with `302 Found` redirects served from a Redis cache-aside layer.
- Cache invalidation on delete with short-lived tombstones.
- Atomic Lua token-bucket rate limiting on `/api/*`, keyed by client IP.
- `GET /api/links/:code`, `DELETE /api/links/:code` (soft delete), and
  `GET /api/links/:code/qr` for SVG QR codes.
- Click events published to a Redis Stream without synchronous analytics writes.
- Background worker with a consumer group, pending-event reclaim, retries, and
  `XACK` after commit.
- `GET /api/links/:code/stats` with all-time totals and a UTC daily series.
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

| Method | Path | Auth | Description |
| --- | --- | --- | --- |
| `GET` | `/` | — | Embedded dashboard and sign-in page. |
| `GET` | `/health` | — | Liveness/readiness check (queries PostgreSQL). |
| `GET` | `/metrics` | — | Prometheus metrics. |
| `GET` | `/:code` | — | Redirect to the target URL. |
| `POST` | `/api/auth/register` | — | Create an account and start a session. |
| `POST` | `/api/auth/login` | — | Sign in with username and password. |
| `POST` | `/api/auth/logout` | cookie | Destroy the current session. |
| `GET` | `/api/auth/me` | cookie | Current account. |
| `GET` | `/api/auth/google/start` | — | Start Google OAuth (PKCE). |
| `GET` | `/api/auth/google/callback` | — | Google OAuth callback. |
| `GET` | `/api/links` | cookie | List the current account's links. |
| `POST` | `/api/links` | cookie | Create a short link. |
| `GET` | `/api/links/:code` | cookie | Link details. |
| `GET` | `/api/links/:code/stats` | cookie | All-time and daily click stats. |
| `GET` | `/api/links/:code/qr` | cookie | SVG QR code for the short link. |
| `DELETE` | `/api/links/:code` | cookie | Soft-delete a link. |

`/api/*` is rate limited per client IP. Redirects are not, because they are the
hot read path; when the limiter is exceeded the API returns `429 Too Many
Requests` with a `Retry-After` header.

### Accounts and sessions

Register or log in once, then reuse the cookie jar for management calls:

```bash
curl -c cookies.txt -X POST http://localhost:8080/api/auth/register \
  -H 'content-type: application/json' \
  -d '{"username":"demo","password":"correct-horse-battery"}'

curl -b cookies.txt http://localhost:8080/api/auth/me
```

Sessions live in PostgreSQL and the cookie is `HttpOnly`, `SameSite=Lax`, and
`Secure` whenever `REDIXER_PUBLIC_BASE_URL` is HTTPS. Only the SHA-256 hash of
the token is stored, so a database leak does not expose usable sessions. Login
is also rate limited like the rest of `/api/*`, and an unknown username and a
wrong password return the same `401`.

Google sign-in uses the authorization-code flow with PKCE. Configure the three
Google variables described in [Configuration](#configuration) and register
`${REDIXER_PUBLIC_BASE_URL}/api/auth/google/callback` as the authorized redirect
URI in Google Cloud Console. The first Google login creates an account; if a
local account already has the same verified email, the identity is linked to it.
When Google is not configured, `/api/auth/google/start` returns `404` and the
dashboard still works with username/password.

Existing links from before accounts were introduced are assigned to a `legacy`
account that cannot log in. They keep redirecting but are not visible in any
dashboard.

### Create a link

```bash
curl -i -b cookies.txt -X POST http://localhost:8080/api/links \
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
PUBLIC_BASE_URL=https://redixer.example.com
# Optional: enables "Continue with Google".
GOOGLE_CLIENT_ID=<client-id>.apps.googleusercontent.com
GOOGLE_CLIENT_SECRET=<client-secret>
GOOGLE_REDIRECT_URL=https://redixer.example.com/api/auth/google/callback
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
| `REDIXER_SESSION_TTL_SECONDS` | `2592000` | Login session lifetime (30 days). |
| `REDIXER_GOOGLE_CLIENT_ID` | — | Google OAuth client ID. Enables Google sign-in when all three Google values are set. |
| `REDIXER_GOOGLE_CLIENT_SECRET` | — | Google OAuth client secret. Never logged. |
| `REDIXER_GOOGLE_REDIRECT_URL` | — | Must exactly match the authorized redirect URI in Google Cloud Console. |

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

Most queries use `sqlx::query!` / `query_as!`, so the build needs either a live
database or an offline query cache. Newer auth and ownership queries use the
runtime `sqlx::query` API so small changes do not require regenerating the
cache. The repository commits `.sqlx/`:

```bash
# With PostgreSQL running and migrations applied:
cargo sqlx prepare --workspace -- --all-targets
```

CI builds with `SQLX_OFFLINE=true` and does not need a database to compile.

## Project layout

```text
crates/
  api/    HTTP server (axum): auth, links, redirect, stats, QR, metrics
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
- [x] Phase 5 — k6 benchmarks with and without cache/queue.
- [x] Phase 6 — Frontend, QR codes, accounts (username/password + Google),
  final docs and demo.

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
- Rate limiting is per client IP and per Redis instance, not per account yet.
- Links created before accounts existed belong to a non-login `legacy` account.
- Click stats are eventually consistent and lag by up to one worker batch and
  block interval.
- The stream uses an approximate `MAXLEN`, so an extreme backlog can drop the
  oldest unread events. Raw `click_events` rows are not pruned yet.
- A single worker processes batches sequentially; running replicas requires
  distinct consumer names and a suitable claim idle time.
- Metrics and structured tracing are not implemented; those are Phase 4.

## License

MIT. See [LICENSE](LICENSE).
