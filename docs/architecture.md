# Architecture

This document records the design decisions for redixer, including the trade-offs
we deliberately accepted for Phases 1 through 3.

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
                    -> 410 if paused, expired or over the scan limit
                    -> Redis SET with TTL unless newer
                 -> XADD click event -> 302 Found + Location
                                       + Cache-Control: no-store

worker
  XREADGROUP -> parse events -> aggregate in one transaction
             -> XACK after commit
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
| `deleted_at` | `TIMESTAMPTZ` | Soft-delete marker; `NULL` means not deleted. |
| `name` | `TEXT` | Optional display name, 1 to 100 characters. |
| `status` | `TEXT` | `active` or `paused`; defaults to `active`. |
| `updated_at` | `TIMESTAMPTZ` | Last edit; equal to `created_at` until then. |
| `version` | `BIGINT` | Grows with every edit; orders cache writes. |
| `max_scans` | `BIGINT` | Optional scan limit; `NULL` means no limit. |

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

Each code is cached under `redixer:link:v3:{code}` as a small JSON value with two
states:

```json
{ "state": "link", "version": 3, "target_url": "https://example.com", "status": "active", "expires_at": null, "max_scans": null, "known_scans": 0 }
{ "state": "deleted" }
```

The prefix names the format. A release that changes the format changes the
prefix, so it never reads entries written by another one.

The redirect path reads Redis first. On a miss it queries PostgreSQL and stores
the result; an edit stores the new version directly. The TTL is
`REDIXER_CACHE_TTL_SECONDS`, or the time left before the link expires if that is
shorter, but at least one minute. The redirect always checks the state and the
expiry date itself. Cache errors are logged and the request continues against
PostgreSQL.

A small Lua script does every write. It keeps the current entry if it is a
tombstone or has the same or a newer version, so a slow reader cannot bring back
a destination that was edited or deleted meanwhile. The version comes from the
row and grows with every edit. A delete writes a tombstone that lasts five
minutes, which is enough to cover the read/fill window while keeping deleted keys
bounded.

If the cache write after an edit or a delete fails, the request still succeeds:
the database is correct, but the previous redirect may survive until its TTL.

### Scan limit

Links with `max_scans` have a counter in `redixer:scans:{code}`. It is not part of
the redirect cache: clearing the cache keeps it. A Lua script compares and counts
in one step, starting from the total in PostgreSQL. See decision D10.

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

### Cross-origin writes

A middleware on `/api/*` rejects any request that is not `GET`, `HEAD` or
`OPTIONS` when `Origin` or `Sec-Fetch-Site` says another origin sent it. The
session cookie is `SameSite=Lax`, which covers most forged requests but not
sibling subdomains or login requests. Requests without those headers do not come
from a current browser and are allowed.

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
deterministic. A database migrated by a newer release is accepted with a warning,
so rolling back the binaries does not require reverting the schema; see the
[deployment runbook](deployment.md).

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
- **Phase 4:** structured tracing, Prometheus histograms/counters, queue lag,
  Grafana dashboard.
- **Phase 5:** k6 benchmarks for hot cache, cold cache, and link creation;
  compare no-cache vs Redis and sync vs queued click writes.
- **Phase 6:** frontend, QR codes, API keys, final README, demo GIF, social
  preview.
