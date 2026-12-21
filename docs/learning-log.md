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

## Phase 6 — accounts, sessions, and Google sign-in (2026-12-08)

### Goal

Replace the demo API-key gate with real accounts: username/password and Google
sign-in, server-side sessions, and links owned by the account that created them.

### Rust concepts used

- **Custom extractors:** `CurrentUser` implements `FromRequestParts<AppState>`.
  Session resolution happens once per request, and handlers declare the
  authenticated account as an ordinary argument. Missing or expired sessions
  reject with `ApiError::Unauthorized` before the handler runs.
- **Typed cookies:** `axum-extra`'s `CookieJar` reads and writes the session
  cookie. The raw token is random and `HttpOnly`; only its SHA-256 hash reaches
  PostgreSQL, so a database leak does not yield usable sessions.
- **Argon2id password hashing:** `argon2` generates a per-password salt and a
  PHC string. Verification parses that string and compares in constant time.
- **Manual OAuth 2.0 + PKCE:** the authorization-code flow is small enough to
  implement with `reqwest` and `url`. `state` and the PKCE verifier travel in a
  short-lived `HttpOnly` cookie; the callback checks `state`, exchanges the code
  with the verifier, and requires `email_verified`.
- **One session model for both login paths:** local login and the Google
  callback both call `auth::create_session`, so the rest of the API never learns
  how the account authenticated.
- **Ownership in SQL, not in Rust:** every management query filters by
  `owner_id`, and `soft_delete` returns `rows_affected` to distinguish "deleted"
  from "not yours". The handler maps both "missing" and "not yours" to `404` so
  the API does not reveal other accounts' codes.
- **Runtime `sqlx::query` for auth code:** auth queries changed often during
  development, and each macro change requires regenerating the offline cache.
  The runtime API keeps the query text local and defers type checks to the
  database; the older, stable queries keep compile-time checks.
- **Test harness auth:** the shared `TestApp` creates a user and a session
  directly in PostgreSQL and attaches the cookie to every request. Tests that
  need isolation create a second account through the real registration endpoint.

### Trade-offs

- **Sessions in PostgreSQL, not Redis:** auth keeps working when Redis is down,
  matching the fail-open design of the cache and click stream. It costs one
  indexed lookup per authenticated request instead of a Redis roundtrip.
- **Argon2 runs inline:** login volume is low, and a blocking thread pool would
  add moving parts. `spawn_blocking` is the next step if login traffic grows.
- **Email linking is conservative:** a Google identity links to an existing
  account only when the stored email matches exactly, and an email already linked
  to another `google_sub` is rejected instead of merged.
- **Legacy data:** pre-account links belong to a `legacy` user with an
  unusable credential. They keep redirecting but cannot be managed from the
  dashboard.
- **`SameSite=Lax` instead of a CSRF token:** cross-site form POSTs do not carry
  the cookie, which covers the mutating endpoints today. A separate CSRF token
  becomes necessary if the cookie ever needs `SameSite=None`.
- **No session cleanup job yet:** expired sessions are ignored on lookup but stay
  in the table until a periodic delete is added.

### What I would revisit

- Move Argon2 to `spawn_blocking` with a bounded pool if login latency or CPU
  becomes visible in metrics.
- Add an email column to local registration, plus password reset, so more
  accounts can link Google identities.
- Delete expired sessions on a schedule and cap sessions per user.
- Add a CSRF token if the frontend ever moves to a different origin.
- Hide or disable the Google button when the server reports that OAuth is not
  configured, instead of letting the redirect return `404`.

## B1a — API contract, capabilities and OpenAPI (2026-12-14)

### Goal

Turn the existing HTTP surface into an explicit, testable contract without
touching PostgreSQL queries or migrations: a structured error envelope, a
capabilities object for the frontend, a server-generated request id, and a
generated OpenAPI document.

### Rust concepts used

- **Middleware layering:** the request-id layer is outermost so every `/api`
  response carries the header; the envelope layer sits inside it so handler
  errors and axum fallbacks get the same JSON shape. A nested router needs an
  explicit fallback to keep unmatched `/api/*` paths inside those layers.
- **`LazyLock` for the dummy hash:** the Argon2 hash used for failed logins is
  computed once with the same default parameters as real hashes. A metrics
  counter proves the branch ran; the test does not depend on wall-clock timing.
- **`utoipa` derive macros:** `#[utoipa::path]` and `ToSchema` keep path
  metadata next to the handlers and generate the OpenAPI document at compile
  time. The `/api/auth/me` alias needed a documented wrapper because one Rust
  function cannot implement `Path` twice with different paths.
- **Router introspection in tests:** axum's `Debug` representation lists route
  ids and methods. The integration test parses that representation and compares
  it with `ApiDoc::openapi()`, so a new undocumented `/api` handler fails CI.
- **Capabilities as a frozen frontend contract:** every `features` key has a
  meaning and an activation phase in `docs/api-contract.md`; flags only turn
  `true` in the commit that implements and tests the behaviour.

### Trade-offs

- **Generated document, handwritten prose:** utoipa prevents schema drift but
  the endpoint table and capability meanings still need review. The route test
  covers structure, not wording.
- **Parsing `Debug` output:** axum exposes no stable route inventory, so the
  test depends on a textual format. The parser is isolated in the test harness
  and fails loudly if the format changes.
- **No Swagger UI:** serving only JSON keeps the dependency surface small and
  avoids exposing an interactive console in production.
- **`google_login` is only environment-aware:** the flag cannot verify that the
  redirect URI is registered in Google Cloud; that operator step remains manual.
- **No SQL changes:** B1a reuses existing queries. Pagination waits for B1b and
  new columns for B2 (see D1 and D4 in `docs/decisions.md`).

### What I would revisit

- Replace the `Debug`-based route inventory if axum ever exposes a public
  introspection API.
- Add a docs test that checks the capability keys in the contract table match
  the serialized `Features` struct.
- Revisit the dummy-hash counter once login volume is measured in production.

## B1b — Paginated listing (2026-12-21)

`GET /api/links` returns a page with its total and accepts `q` and `status`.
There is no schema migration.

### What I learned

- **Collation can disable an index:** joining a `COLLATE "C"` column with a
  default-collation column made PostgreSQL scan all of `link_stats`. Results were
  correct, so only `EXPLAIN` showed it.
- **Measure before adding an index:** the slow part was the join, not the order.
  Rewriting the query helped far more than the partial index.
- **`LIKE` needs escaping even with bound parameters:** binding prevents SQL
  injection, but `%` and `_` inside the value are still wildcards.
- **NUL is valid UTF-8 but not valid PostgreSQL text:** `q=%00` would have been a
  500 without an explicit check.

### Trade-offs

- **Offset pagination:** simple and enough for a dashboard, but deep pages cost
  more, and links created while paging shift the results.
- **Two queries:** the total and the page are not read from one snapshot.
- **Search reads all of the owner's links:** acceptable at this size; a trigram
  index is the next step for much larger accounts.
- **Embedded dashboard:** it loads up to 100 links, so its search, CSV export and
  click totals cover only those; the labels say so.
