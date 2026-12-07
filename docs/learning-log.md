# Learning log

A running log of Rust concepts, design choices, and trade-offs encountered while
building redixer.

## Phase 1 — MVP (2026-12-06)

### Goal

Stand up a Cargo workspace, PostgreSQL schema, and axum API that can create a
short link and redirect from PostgreSQL.

### Rust concepts used

- **Workspace dependencies:** the root `Cargo.toml` declares versions once and
  crates opt in with `foo.workspace = true`. This keeps versions aligned across
  `core`, `api`, and the future `worker`.
- **Ownership and borrowing in handlers:** axum extracts `State<AppState>` and
  `Json<CreateLinkRequest>` by value, but repository functions borrow `&PgPool`
  and `&str`. The pool is cheap to clone because `PgPool` is internally
  reference-counted.
- **Error boundaries:** `redixer-core` and `redixer-api` use `thiserror` enums
  (`ValidationError`, `ConfigError`, `ApiError`), while the binary uses
  `anyhow::Context` for startup failures. `ApiError` implements `IntoResponse`
  so handlers can use `?` and still return JSON errors.
- **Async/await and Tokio:** handlers are `async fn`; `tokio::select!` combines
  Ctrl-C and SIGTERM for graceful shutdown; `tokio::time::timeout` bounds the
  health check query.
- **Axum routing and extractors:** static routes (`/health`, `/api/...`) win
  over the dynamic `/{code}` route. `Path<String>` extracts the code; `Json<T>`
  parses and serializes request/response bodies.
- **Serde and figment:** configuration is deserialized from `REDIXER_*`
  environment variables with field-level defaults. A manual `Debug` impl avoids
  logging database credentials.
- **Compile-time SQL:** `sqlx::query!` / `query_as!` validate SQL and result
  types during the build. The offline cache (`.sqlx/`) makes CI builds
  reproducible without a database.
- **Integration tests:** `testcontainers` starts a real PostgreSQL container (or
  `TEST_DATABASE_URL` supplies a local server) and `tower::ServiceExt::oneshot`
  drives the axum router without opening a TCP port.

### Trade-offs

- **Predictable codes:** base62(sequence) is collision-free for generated codes
  and easy to reason about, but reveals ordering/volume. Custom aliases are the
  current mitigation; a permutation is future work.
- **302 + `no-store`:** keeps redirects observable for analytics at the cost of
  more server requests than a cacheable 301.
- **Soft delete:** preserves codes for future analytics and avoids reuse, but
  rows accumulate and need a cleanup policy later.
- **No DNS resolution in URL validation:** avoids blocking I/O and TOCTOU
  surprises, but DNS rebinding remains a documented limitation.
- **Sequence gaps:** retries after alias collisions (and failed inserts) leave
  gaps in IDs. That is harmless and much simpler than coordinating a separate
  counter.
- **Committed offline SQL cache:** offline builds are fast and deterministic,
  but contributors must regenerate `.sqlx/` after changing queries.

### What I would revisit

- Add a small property test for base62 round-trip once a decoder exists.
- Consider a Feistel permutation over the sequence to make codes less
  enumerable without introducing random collisions.
- Measure redirect latency before and after Redis in Phase 5 rather than
  assuming the cache is always a win.

## Phase 2 — Redis cache and rate limiting (2026-12-06)

### Goal

Put Redis in front of the redirect read path without making it a new source of
truth, and protect the management API with an atomic rate limiter.

### Rust concepts used

- **Optional shared state:** `AppState` holds `Option<LinkCache>` and
  `Option<RateLimiter>`. If Redis cannot be reached at startup, the API still
  runs; handlers use `let Some(...) else { ... }` instead of panicking.
- **Cheap clones across async tasks:** `redis::aio::ConnectionManager` is
  internally multiplexed and reference-counted, so cloning it per request is the
  intended pattern and avoids a connection pool dependency.
- **Serde tagged enums:** `CachedEntry` serializes as `{"state":"link",...}` or
  `{"state":"deleted"}`, which makes the tombstone representation explicit and
  keeps forward-compatible parsing simple.
- **Error boundaries stay soft at the edge:** `CacheError` is defined locally,
  but redirect and delete handlers log it and continue. Only PostgreSQL errors
  reach `ApiError`/`IntoResponse`.
- **Axum middleware with state:** `middleware::from_fn_with_state` is required
  because `from_fn` cannot extract `State`. The middleware is attached with
  `route_layer`, so it runs for `/api/*` routes but not for redirects or `/health`.
- **Connect info:** `into_make_service_with_connect_info::<SocketAddr>()` makes
  `ConnectInfo` available as a fallback when no proxy headers are present.
- **Redis scripts:** `redis::Script` runs the token bucket as one atomic Lua
  operation. Using Redis `TIME` inside the script avoids clock skew between API
  replicas.

### Trade-offs

- **Fail open:** Redis errors allow requests through and fall back to PostgreSQL.
  This keeps redirects and link management available during an outage, but rate
  limiting is temporarily suspended.
- **`SET NX` + tombstones:** closes the stale-fill race between a redirect and a
  concurrent delete. The cost is a small tombstone key per deletion for five
  minutes instead of a simple `DEL`.
- **TTL capped by expiration:** cached entries never outlive the link, but each
  fill computes the remaining lifetime. Very short-lived links may skip caching.
- **API-only limiting:** redirects are the hot path and are not rate limited;
  abuse protection there remains a reverse-proxy concern for now.
- **Per-client, not per-key:** the limiter keys on the forwarded client IP. API
  keys do not exist yet, so authenticated quotas are future work.
- **Shared test Redis:** cache tests use unique codes and rate-limit tests use
  unique client keys, so a local `TEST_REDIS_URL` can be reused without flushing
  a developer's Redis.

### What I would revisit

- Add a metrics counter for cache hit/miss and limiter rejections in Phase 4.
- Consider a single Lua script for the cache fill if invalidation races become
  more complex than `SET NX` can handle.
- Measure the fail-open path and the cache hit ratio under k6 in Phase 5.

## Phase 3 — click events and aggregation (2026-12-06)

### Goal

Record every successful redirect without putting PostgreSQL on the hot path, and
turn the recorded events into queryable click statistics.

### Rust concepts used

- **Redis Streams and consumer groups:** `XADD` publishes, `XREADGROUP` with `>`
  waits for new events, and `XREADGROUP` with `0` replays this consumer's pending
  list. `XAUTOCLAIM` recovers messages from consumers that died or were renamed.
  `XACK` happens only after the database transaction commits.
- **At-least-once plus idempotency:** the worker can see the same event twice.
  The raw `click_events` table uses the stream ID as its primary key, so a replay
  is ignored by `ON CONFLICT DO NOTHING`.
- **Data-modifying CTEs:** one SQL statement inserts the raw batch, updates
  `link_stats`, and updates `link_daily_stats`. Only the rows returned by the
  insert feed the aggregates, so redelivered events cannot double count.
- **Array parameters with `unnest`:** the worker passes `&[String]` and
  `&[DateTime<Utc>]` slices to PostgreSQL instead of issuing one insert per
  event, keeping a batch to a single roundtrip.
- **Optional state again:** `AppState.clicks` is `Option<ClickPublisher>`. When
  Redis is down the redirect path simply skips publishing.
- **Bounded batches and backoff:** the worker processes at most
  `REDIXER_WORKER_BATCH_SIZE` events at a time and sleeps briefly after a failed
  batch instead of hot-looping.
- **Graceful shutdown with `tokio::select!`:** the blocking `XREADGROUP` and the
  shutdown future race in the same loop. The worker finishes the batch it
  already read; anything read but not committed stays pending for the next run.
- **Testcontainers for both services:** API tests check that a redirect writes a
  stream event, while worker tests replay a batch to prove idempotency and run a
  real consumer group to verify `XACK`.

### Trade-offs

- **Eventual consistency:** stats lag behind redirects by up to one worker batch
  and block interval. This is acceptable for analytics and keeps the redirect
  fast.
- **Approximate stream trimming:** `MAXLEN ~` bounds memory cheaply but can drop
  the oldest unread events under an extreme backlog. A longer stream or a
  separate archival sink would trade memory for completeness.
- **One extra Redis roundtrip:** the redirect already reads Redis on a cache hit,
  and now also publishes. Keeping the event in Redis is still much cheaper than a
  synchronous PostgreSQL insert.
- **No foreign key from analytics to links:** codes are never reused, and stats
  stay valid if old links are cleaned up, but the database cannot enforce that a
  stats row refers to a real link.
- **UTC daily buckets:** one stable boundary independent of server timezone,
  but it may not match a user's local day.
- **Sequential worker batches:** simple and predictable, but a single worker is
  the throughput limit. Scaling out requires distinct consumer names and a
  sensible claim idle time.

### What I would revisit

- Add a retention job for `click_events` and an aggregate table for periods
  longer than a day.
- Expose stream length, pending count, and oldest pending age as metrics in
  Phase 4; those are the signals that show the worker falling behind.
- Consider publishing from a small in-process buffer if the extra Redis roundtrip
  shows up in the Phase 5 benchmarks.
- Add a unique consumer suffix when running more than one worker replica, and
  test `XAUTOCLAIM` explicitly against a killed consumer.

## Phase 4 — observability (2026-12-06)

### Goal

Make the hot path and the asynchronous pipeline observable without adding
latency to redirects or a second service to operate: structured request spans,
Prometheus metrics, click-stream backlog, and a dashboard.

### Rust concepts used

- **Facade vs. exporter:** `metrics` is a global facade; `metrics-exporter-prometheus`
  installs the recorder once and returns a `PrometheusHandle`. Recording sites do
  not need the handle, and the `/metrics` handler can clone it cheaply.
- **Handles are cheap and cloneable:** `PrometheusHandle` and
  `redis::aio::ConnectionManager` are internally shared, so state clones for
  middleware and handlers stay cheap.
- **Middleware and `MatchedPath`:** `middleware::from_fn` runs after routing, so
  the request extensions already contain the matched route template. Reading
  `MatchedPath` at that point avoids a custom path-normalization pass.
- **Spans with `Instrument`:** the middleware creates a `tracing` span, then
  instruments the downstream future so every event inside the request carries
  the method and route. The same elapsed timer feeds both the histogram and the
  slow-request warning.
- **Dynamic label values are owned:** the `metrics` macros require label values
  that live for the duration of the recorder call; passing cloned `String`s was
  the straightforward fix and avoids `'static` gymnastics.
- **One recorder per process:** the exporter can only be installed once. Tests
  install it lazily through a `OnceLock` and share the handle, then assert that
  metric names are present instead of asserting exact counters that accumulate
  across tests.
- **Scrape-time I/O:** queue gauges are refreshed inside the `/metrics` handler.
  That keeps the worker free of an HTTP server and keeps Redis reads out of the
  redirect path.

### Trade-offs

- **No worker metrics endpoint:** one scrape target is simpler, but worker
  throughput is inferred from stream gauges and logs rather than measured
  directly. A future phase can add a second exporter if worker-level metrics
  become necessary.
- **Bounded labels:** `route` is the template, not the concrete path, so we trade
  per-link or per-client drill-down for predictable cardinality. Those details
  still exist in logs and in the link stats API.
- **Refreshing gauges on scrape:** values are current at scrape time but only
  then; a very short scrape interval adds more Redis reads. The commands are
  read-only and cheap relative to redirect traffic.
- **Fail-open monitoring:** a Redis failure skips the queue gauges and logs a
  warning. Metrics remain partial instead of failing the scrape, matching the
  service's availability-first policy.
- **`/metrics` on the public port:** the API binds to loopback behind nginx, so
  the path is not reachable from the internet unless the proxy exposes it. If it
  is exposed, it should be restricted at the proxy; it contains operational
  counts, not secrets.
- **In-process exporter:** no sidecar or agent process, but metrics are lost on
  restart and the API process bears the (small) render cost at scrape time.

### What I would revisit

- Add worker-side counters for batches processed, aggregation latency, and
  malformed events if a second scrape target becomes acceptable.
- Add `RUST_LOG` JSON formatting for log aggregation and compare it with the
  current human-readable output.
- Restrict `/metrics` in the production nginx config and put Prometheus in front
  of the Grafana dashboard for a fully live demo.
- Use the Phase 5 benchmarks to quantify the middleware and metrics overhead on
  the redirect path.
