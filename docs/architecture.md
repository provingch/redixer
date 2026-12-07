# Architecture

This document records the design decisions for redixer, including the trade-offs
we deliberately accepted for Phases 1 through 4.

## System overview

redixer is a Cargo workspace:

- `redixer-core`: domain models, click events, configuration, validation, errors,
  and short code generation. No HTTP or database dependencies.
- `redixer-api`: axum HTTP server. Owns PostgreSQL access, the Redis redirect
  cache, the rate limiter, the click stream writer, and the redirect path.
- `redixer-worker`: consumes click events from a Redis Stream consumer group and
  writes aggregates to PostgreSQL.

Request flow after Phase 3:

```text
POST /api/links
  client -> api -> rate limit (Redis Lua) -> 429 if exhausted
                 -> validate URL/alias/expiration
                 -> nextval(links_id_seq) -> base62 code
                 -> INSERT INTO links
                 -> 201 Created

GET /:code
  client -> api -> Redis GET (hit) ---------------------> XADD click -> 302
                 -> miss -> PostgreSQL
                    -> 404 if absent
                    -> 410 if expired
                    -> Redis SET NX with TTL
                 -> XADD click event -> 302 Found + Location
                                       + Cache-Control: no-store

worker
  XREADGROUP -> parse events -> aggregate in one transaction
             -> XACK after commit

GET /metrics
  prometheus -> api -> refresh queue gauges from Redis
                    -> render counters/histograms/gauges
```

The click write is a single Redis `XADD`; the redirect never waits for a
PostgreSQL analytics write.

## Data model

`links`:

| Column | Type | Notes |
| --- | --- | --- |
| `id` | `BIGINT` | Primary key, generated from `links_id_seq`. |
| `code` | `TEXT COLLATE "C"` | Unique, case-sensitive short code or alias. |
| `target_url` | `TEXT` | Validated `http`/`https` URL, at most 2048 characters. |
| `created_at` | `TIMESTAMPTZ` | Defaults to `now()`. |
| `expires_at` | `TIMESTAMPTZ` | Optional. Expired links return `410 Gone`. |
| `deleted_at` | `TIMESTAMPTZ` | Soft-delete marker; `NULL` means active. |

Analytics tables (Phase 3):

| Table | Key | Notes |
| --- | --- | --- |
| `click_events` | `event_id` | Redis Stream ID; raw events are the idempotency log. |
| `link_stats` | `code` | All-time `total_clicks` and `last_clicked_at`. |
| `link_daily_stats` | `(code, day)` | UTC daily counters. |

The analytics tables intentionally have no foreign key to `links`. Codes are
never reused, and keeping stats independent means a future physical cleanup of
old links cannot delete analytics history.

The `code` check constraint allows letters, digits, `-`, and `_`, with a maximum
of 32 characters. Generated codes are shorter than custom aliases at the start.

## Short codes: base62 from a sequence

Generated codes are the base62 encoding of `links_id_seq`. The sequence starts
at `62^5` (`916_132_832`), so the first generated code is `100000` and links get
six-character codes until the sequence reaches `62^6`.

Alphabet: `0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz`.

### Why this approach

- **No random collisions** between generated codes: sequence values are unique.
- **One lookup, no retry loop** in the common case.
- **Short codes**: six characters up to roughly 56.8 billion links.
- **Simple to reason about** while learning Rust.

### Trade-offs

- Codes are **predictable and enumerable**. Anyone can infer approximate link
  volume and creation order. Codes are public anyway, but this is an information
  leak. Mitigations: custom aliases today; a reversible permutation/Feistel
  network or random suffix in a future phase.
- A custom alias can occupy a code that the sequence will produce later. The
  insert detects the unique violation and retries with the next sequence value,
  up to five attempts. Sequence gaps are harmless.
- Reserved application paths (`health`, `api`, etc.) are rejected as custom
  aliases, and generated codes that match a reserved path are skipped.
- Codes are case-sensitive; `COLLATE "C"` keeps equality bytewise and stable.

## Redirect status: 302 instead of 301

We return `302 Found` and `Cache-Control: no-store`.

- `301 Moved Permanently` can be cached indefinitely by browsers and proxies.
  Cached redirects never reach the server, so click analytics would undercount
  and a changed destination would not take effect for those clients.
- `302` is temporary and, with `Cache-Control: no-store`, keeps redirects
  observable. This is the standard trade-off for analytics-oriented shorteners:
  more server traffic in exchange for accurate counting.
- `307`/`308` also exist, but they preserve the request method; our redirect is
  a `GET`, and `302` is the widely understood choice for this use case.

## Phase 2: cache-aside and rate limiting

### Redirect cache

Each code is cached under `redixer:link:{code}` as a small JSON value with two
states:

```json
{ "state": "link", "target_url": "https://example.com", "expires_at": null }
{ "state": "deleted" }
```

The redirect path reads Redis first. On a miss it queries PostgreSQL, then writes
the entry with `SET ... EX <ttl> NX`. The TTL is the smaller of
`REDIXER_CACHE_TTL_SECONDS` and the time left before the link expires, so an
expired link never survives in the cache past its deadline. Cache errors are
logged and the request continues against PostgreSQL.

`NX` is deliberate. A delete writes a tombstone, and a delayed cache fill from an
older database read must not overwrite it. The tombstone lasts five minutes,
which is enough to cover the read/fill window while keeping deleted keys bounded.
If the tombstone write itself fails, the stale redirect may survive until its
normal TTL; the database remains correct and a warning is logged.

### Rate limiting

`/api/*` is protected by an atomic token bucket implemented as a Lua script. The
script runs in Redis, so `HMGET`/`HSET` cannot race across API replicas:

- capacity and refill rate come from `REDIXER_RATE_LIMIT_*`;
- the clock is Redis `TIME`, not each API process's clock;
- a denied request returns `429 Too Many Requests` and `Retry-After`;
- the key is `redixer:rate:{client}` with a TTL derived from the refill rate.

The client key prefers `X-Real-IP`, then the first hop in `X-Forwarded-For`, then
`ConnectInfo<SocketAddr>` when the server is started with connect info. These
headers are trusted because the API binds to loopback behind nginx, which
overwrites `X-Real-IP`; exposing the API directly would let clients spoof them.
Redirects are intentionally excluded: they are the hot read path and the cache
already absorbs the load.

### Failure policy

Redis is treated as a best-effort dependency:

- no Redis at startup: the API runs with the cache, limiter, and click
  publisher disabled;
- cache read/write error: fall back to PostgreSQL;
- limiter error: allow the request and log a warning;
- `/health` reports `redis` as `up`, `down`, `timeout`, or `disabled` but only
  changes the HTTP status when PostgreSQL is unhealthy.

This favors availability and keeps redirects working during a Redis outage. The
cost is that rate limiting is temporarily suspended in that failure mode.

## Phase 3: click events and asynchronous aggregation

### Writing events

Every successful redirect appends one JSON event to the `redixer:clicks` stream:

```json
{ "code": "abc123", "clicked_at": "2026-12-06T20:30:00Z" }
```

`XADD` uses `MAXLEN ~ REDIXER_CLICK_STREAM_MAX_LEN`, so Redis trims in whole
macro-nodes and memory stays bounded. The approximate trim is a deliberate
trade-off: under an extreme backlog the oldest unread events may be dropped.
The redirect is still returned if `XADD` fails; a warning is logged and only the
analytics event is lost.

The write adds one Redis roundtrip to the redirect path, but no PostgreSQL work.
That keeps the database out of the hot path while preserving at-least-once
delivery through the stream.

### Consumer group and retries

The worker creates `redixer:clicks` and the `redixer-workers` group with
`MKSTREAM` on startup. Group creation is idempotent: `BUSYGROUP` is treated as
success.

Each iteration tries, in order:

1. `XAUTOCLAIM` messages abandoned by consumers idle for longer than
   `REDIXER_WORKER_CLAIM_IDLE_MS`.
2. `XREADGROUP ... 0` to retry this consumer's own pending messages from a
   previous crash.
3. `XREADGROUP ... >` with `BLOCK` to wait for new events.

After the aggregation transaction commits, the worker sends `XACK` for every
delivered event. If the process dies between commit and `XACK`, Redis redelivers
the batch; the raw `click_events` primary key absorbs the duplicates. Malformed
events are acknowledged immediately so a poison message cannot block the group
forever.

### Aggregation

A batch is inserted and aggregated in one SQL statement using data-modifying
CTEs and `unnest` arrays:

- insert raw events with `ON CONFLICT (event_id) DO NOTHING`;
- add only newly inserted events to `link_stats`;
- add only newly inserted events to `link_daily_stats`, grouped by UTC day.

One transaction means the raw log and both aggregates stay consistent. The
worker uses a bounded batch (`REDIXER_WORKER_BATCH_SIZE`) and processes batches
sequentially; scaling out means giving each instance a distinct consumer name and
keeping `REDIXER_WORKER_CLAIM_IDLE_MS` comfortably above normal processing time.

### Stats API

`GET /api/links/{code}/stats?days=7` returns all-time totals plus a fixed-length
daily series:

```json
{
  "code": "abc123",
  "total_clicks": 42,
  "last_clicked_at": "2026-12-06T20:30:00Z",
  "days": 7,
  "window_clicks": 12,
  "daily": [{ "date": "2026-12-06", "clicks": 3 }]
}
```

`days` is bounded to `1..=90`; days without clicks are filled with zero. The
response is eventually consistent: it only includes events the worker has
already committed, so a click may take up to one batch/block interval to appear.
Deleted and unknown links both return `404`, matching the rest of the management
API. Daily buckets use UTC so the boundary does not depend on the server's local
timezone.

### Failure policy for analytics

- Redis unavailable on the redirect path: the redirect still succeeds.
- Worker cannot reach Redis: it logs and retries with a one-second backoff; the
  Compose restart policy covers startup failures.
- Worker cannot reach PostgreSQL: the batch stays pending and is retried instead
  of being acknowledged.
- Stream overflow: approximate `MAXLEN` may drop the oldest unread events.

Analytics is therefore best-effort and at-least-once, while the redirect path is
kept available. Raw events are retained indefinitely today; a retention job can
delete rows older than the reporting window using the `clicked_at` index.

## Phase 4: observability

### Metrics pipeline

The API installs a `metrics-exporter-prometheus` recorder at startup and renders
the scrape output at `GET /metrics`. Handlers and middleware record through the
lightweight `metrics` facade, so instrumentation stays a few atomic operations
and does not pull a metrics object through every layer.

Instrumentation is split by concern:

- **HTTP middleware:** one custom `axum` middleware wraps every routed request,
  records `redixer_http_requests_total` and
  `redixer_http_request_duration_seconds`, and emits the request span.
- **Redirect handler:** cache hits, misses, errors, not-found, expired, and click
  publish outcomes.
- **Management handlers and limiter:** link creation/deletion, rate-limit
  rejections, and limiter errors.
- **Scrape handler:** click-stream gauges, refreshed on demand.

The `route` label comes from axum's `MatchedPath`, so it is the route template
(`/api/links/{code}`) rather than the concrete path. Codes, client IPs, and URLs
are deliberately never used as labels. That keeps series cardinality bounded even
under many links and clients; the trade-off is that per-link drill-down is not
available from metrics alone.

No `tower-http` metrics layer is used. A small middleware tied to our span and
slow-request policy was simpler than configuring a generic layer and avoided an
extra dependency.

### Queue lag without a worker endpoint

The worker does not expose its own HTTP server. Instead, the API's
`QueueMonitor` reads the click stream when `/metrics` is scraped:

- `XLEN` for the stream length;
- `XINFO GROUPS` for the group's `pending` and `lag`;
- `XPENDING` for the oldest pending stream ID, aged against the current clock.

This keeps one scrape target and one place to reach Redis. The cost is that the
API must be able to run those read-only commands and that queue gauges are only
as fresh as the scrape interval. A missing stream or consumer group is treated as
an empty queue (all zeroes) because it only means nothing has been published or
delivered yet.

Queue reads never touch the redirect path. If Redis is unavailable, the scrape
logs a warning, skips the queue gauges, and still returns the HTTP and application
counters. This matches the fail-open policy used elsewhere: monitoring is not a
reason to make the service unavailable.

### Tracing

Every request runs inside a `http_request` span with `method` and `route`. At
`RUST_LOG=debug` the middleware emits a completion event with `status` and
`latency_ms`; at `WARN` it emits a slow-request event when the request takes
500 ms or more. The worker already logs structured fields for batch sizes,
malformed events, and database failures.

`/metrics` has no authentication and lives on the same loopback-bound port as the
API. It is operational data rather than a secret, but a deployment can restrict
the path at the reverse proxy (or scrape it over a private network) if needed.

### Dashboard

`docs/grafana-dashboard.json` is a versioned dashboard with the Prometheus data
source as a variable. It covers redirect throughput and cache hit ratio, HTTP
latency percentiles, link lifecycle, click publishing and rate limiting, and
stream length/pending/lag/oldest-pending-age. Keeping it in the repository means
the dashboard evolves with metric names instead of drifting in a Grafana
instance.

## URL validation and SSRF hardening

At creation time we validate:

- scheme must be `http` or `https`;
- length at most 2048 characters;
- no embedded credentials (`user:pass@`);
- host must exist;
- `localhost`, `*.localhost`, `*.local`, `*.internal`, `*.home.arpa`, `*.lan`,
  and common wildcard-DNS helpers (`.nip.io`, `.sslip.io`, `.xip.io`,
  `.localtest.me`) are blocked;
- IP literals in loopback, private, link-local, unique-local, CGNAT,
  documentation, benchmarking, multicast, and reserved ranges are blocked;
- non-canonical numeric IPv4 forms (`2130706433`, `0x7f000001`) are blocked.

We intentionally **do not resolve DNS**. Resolution adds latency and a
validation-time/use-time gap; the redirector never fetches the target URL, so
the relevant risk is limited to a user clicking a link. DNS rebinding is still a
documented limitation. A future allowlist or resolution check could tighten it.

## Deletion

Deletes are soft (`deleted_at`), not physical:

- future analytics rows can keep referencing the code;
- a deleted code is never reused, which avoids accidental hijacking;
- redirects and detail lookups filter `deleted_at IS NULL`.

A background cleanup job for expired links can be added later without changing
the API contract.

## Configuration

`figment` reads `REDIXER_*` environment variables. Defaults exist for the Redis
URL, bind address, public base URL, pool size, cache TTL, rate limits, click
stream, and worker batch/retry settings; the database URL is required. The custom
`Debug` implementation redacts both the database and Redis URLs because they can
contain credentials.

Migrations are embedded with `sqlx::migrate!` and run at API and worker startup.
Both processes use the same embedded set, and sqlx's migration lock makes a
concurrent first start safe. That keeps the MVP easy to run and makes test setup
deterministic.

## Compile-time SQL

Queries use `sqlx` macros. To build without a live database, the repository
commits `.sqlx/`, generated with:

```bash
cargo sqlx prepare --workspace -- --all-targets
```

CI sets `SQLX_OFFLINE=true`. Integration tests still run against a real
PostgreSQL instance (a container by default, or `TEST_DATABASE_URL`), so
schema/query drift is caught by `cargo test`.

## Planned phases

- **Phase 2 (done):** cache-aside in Redis with TTL, tombstone invalidation on
  delete, atomic Lua token-bucket rate limiting by client IP.
- **Phase 3 (done):** click events in Redis Streams, consumer group, pending
  reclaim, `XACK` after commit, graceful shutdown, aggregation tables, stats
  endpoint.
- **Phase 4 (done):** `metrics` facade with a Prometheus exporter, custom request
  middleware, redirect/cache/limiter/link counters, scrape-time queue gauges,
  structured request spans, and a Grafana dashboard.
- **Phase 5:** k6 benchmarks for hot cache, cold cache, and link creation;
  compare no-cache vs Redis and sync vs queued click writes.
- **Phase 6:** frontend, QR codes, API keys, final README, demo GIF, social
  preview.
