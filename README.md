<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/redixer-logo-horizontal-for-dark-bg.svg">
  <img alt="redixer" src="assets/redixer-logo-horizontal-for-light-bg.svg" width="360">
</picture>

# redixer

A high-performance URL shortener with asynchronous click analytics, written in Rust.

> **Status: Phase 1 — MVP.** Create links, redirect from PostgreSQL, and expose a
> health check. Redis caching, click analytics, observability, and benchmarks are
> planned in later phases.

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
- `GET /health` with a real PostgreSQL check.
- `POST /api/links` with optional custom alias and expiration.
- `GET /:code` with `302 Found` redirects.
- `GET /api/links/:code` and `DELETE /api/links/:code` (soft delete).
- Base62 short codes derived from a PostgreSQL sequence.
- URL validation: `http`/`https` only, length limit, blocked local/private hosts.
- Compile-time checked SQL with `sqlx`.
- Integration tests against real PostgreSQL through `testcontainers`.

## Architecture

```mermaid
flowchart LR
    Client[Client] -->|POST /api/links| API[redixer-api]
    Client -->|GET /:code| API
    API -->|read/write| PG[(PostgreSQL)]
    API -.->|cache-aside, Phase 2| Redis[(Redis)]
    API -.->|XADD click events, Phase 3| Stream[(Redis Stream)]
    Worker[redixer-worker] -.->|XREADGROUP, Phase 3| Stream
    Worker -.->|aggregate| PG
```

Phase 1 only uses the solid path: the API talks directly to PostgreSQL. Redis is
already part of the Compose stack so Phase 2 can start without infrastructure
changes.

See [docs/architecture.md](docs/architecture.md) for the design decisions behind
short codes, `302` redirects, soft deletes, and URL validation.

## Endpoints

| Method | Path | Description |
| --- | --- | --- |
| `GET` | `/` | Minimal landing page and create-link form. |
| `GET` | `/health` | Liveness/readiness check (queries PostgreSQL). |
| `POST` | `/api/links` | Create a short link. |
| `GET` | `/:code` | Redirect to the target URL. |
| `GET` | `/api/links/:code` | Link details. |
| `DELETE` | `/api/links/:code` | Soft-delete a link. |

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
| `REDIXER_BIND_ADDR` | `0.0.0.0:8080` | HTTP listen address. |
| `REDIXER_PUBLIC_BASE_URL` | `http://localhost:8080` | Base URL used to build short links. |
| `REDIXER_DATABASE_MAX_CONNECTIONS` | `10` | PostgreSQL pool size. |

`DATABASE_URL` is also expected by `sqlx-cli` for `cargo sqlx prepare` and
`sqlx migrate`; `.env.example` sets both to the same local database.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
```

Integration tests start a real PostgreSQL container with `testcontainers`, so
Docker must be running by default. Without Docker, point `TEST_DATABASE_URL` at a
local PostgreSQL server; each test creates a throwaway database:

```bash
TEST_DATABASE_URL=postgres://postgres@localhost:5432/postgres \
  cargo test --workspace --all-targets
```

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
- [ ] Phase 2 — Redis cache-aside, Lua rate limiting, cache invalidation.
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
- Phase 1 has no cache, rate limiting, analytics, or metrics; those are coming.

## License

MIT. See [LICENSE](LICENSE).
