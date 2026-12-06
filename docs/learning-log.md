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
