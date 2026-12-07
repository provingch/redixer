# Architecture

This document records the design decisions for redixer, including the trade-offs
we deliberately accepted for Phases 1 and 2.

## System overview

redixer is a Cargo workspace:

- `redixer-core`: domain models, configuration, validation, errors, and short
  code generation. No HTTP or database dependencies.
- `redixer-api`: axum HTTP server. Owns PostgreSQL access, the Redis redirect
  cache, the rate limiter, and the redirect path.
- `redixer-worker` (Phase 3): consumes click events from a Redis Stream and
  writes aggregates to PostgreSQL.

Request flow after Phase 2:

```text
POST /api/links
  client -> api -> rate limit (Redis Lua) -> 429 if exhausted
                 -> validate URL/alias/expiration
                 -> nextval(links_id_seq) -> base62 code
                 -> INSERT INTO links
                 -> 201 Created

GET /:code
  client -> api -> Redis GET (hit) ---------------------> 302
                 -> miss -> PostgreSQL
                    -> 404 if absent
                    -> 410 if expired
                    -> Redis SET NX with TTL
                 -> 302 Found + Location + Cache-Control: no-store
```

Phase 3 adds click events and asynchronous aggregation:

```text
GET /:code
  client -> api -> cache/redirect as above
                 -> XADD click event (no await on DB writes)
                 -> 302
```

## Data model (Phase 1)

`links`:

| Column | Type | Notes |
| --- | --- | --- |
| `id` | `BIGINT` | Primary key, generated from `links_id_seq`. |
| `code` | `TEXT COLLATE "C"` | Unique, case-sensitive short code or alias. |
| `target_url` | `TEXT` | Validated `http`/`https` URL, at most 2048 characters. |
| `created_at` | `TIMESTAMPTZ` | Defaults to `now()`. |
| `expires_at` | `TIMESTAMPTZ` | Optional. Expired links return `410 Gone`. |
| `deleted_at` | `TIMESTAMPTZ` | Soft-delete marker; `NULL` means active. |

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

- no Redis at startup: the API runs with the cache and limiter disabled;
- cache read/write error: fall back to PostgreSQL;
- limiter error: allow the request and log a warning;
- `/health` reports `redis` as `up`, `down`, `timeout`, or `disabled` but only
  changes the HTTP status when PostgreSQL is unhealthy.

This favors availability and keeps redirects working during a Redis outage. The
cost is that rate limiting is temporarily suspended in that failure mode.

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
URL, bind address, public base URL, pool size, cache TTL, and rate limits; the
database URL is required. The custom `Debug` implementation redacts both the
database and Redis URLs because they can contain credentials.

Migrations are embedded with `sqlx::migrate!` and run at API startup. That keeps
the MVP easy to run and makes test setup deterministic.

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
- **Phase 3:** click events in Redis Streams, consumer group, retries, `ack`,
  graceful shutdown, aggregation tables, stats endpoint.
- **Phase 4:** structured tracing, Prometheus histograms/counters, queue lag,
  Grafana dashboard.
- **Phase 5:** k6 benchmarks for hot cache, cold cache, and link creation;
  compare no-cache vs Redis and sync vs queued click writes.
- **Phase 6:** frontend, QR codes, API keys, final README, demo GIF, social
  preview.
