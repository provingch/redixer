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
