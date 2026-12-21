#![allow(dead_code)]

use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt;
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use redixer_api::auth::SESSION_COOKIE;
use redixer_api::{build_router, connect_redis};
use redixer_core::Config;
use redixer_core::events::{DEFAULT_CLICK_CONSUMER_GROUP, DEFAULT_CLICK_STREAM_KEY};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use sqlx::Row;
use sqlx::postgres::PgPoolOptions;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::redis::{REDIS_PORT, Redis};
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::{ContainerAsync, ImageExt};
use tower::ServiceExt;

#[derive(Debug, Clone)]
pub struct TestOptions {
    /// Starts Redis (or connects to `TEST_REDIS_URL`) and enables the cache and
    /// rate limiter. Tests that do not need Redis skip the extra container.
    pub redis: bool,
    pub cache_ttl_seconds: u64,
    pub rate_limit_capacity: u32,
    pub rate_limit_refill_per_second: f64,
    /// Tests that assert on stream contents use a unique key so they do not
    /// share state through a developer's local Redis.
    pub click_stream_key: String,
}

impl Default for TestOptions {
    fn default() -> Self {
        Self {
            redis: false,
            cache_ttl_seconds: 3600,
            rate_limit_capacity: 30,
            rate_limit_refill_per_second: 0.5,
            click_stream_key: DEFAULT_CLICK_STREAM_KEY.to_owned(),
        }
    }
}

pub struct TestApp {
    router: axum::Router,
    pub pool: PgPool,
    /// Connection to the test Redis, when `TestOptions::redis` is enabled.
    pub redis: Option<redis::aio::ConnectionManager>,
    pub click_stream_key: String,
    /// Owner of links created through the default session.
    pub user_id: i64,
    /// Cookie header for a default test user, attached to every request unless
    /// the test supplies its own `Cookie` header.
    auth_cookie: String,
    _postgres: Option<ContainerAsync<Postgres>>,
    _redis: Option<ContainerAsync<Redis>>,
}

impl TestApp {
    pub async fn spawn() -> Self {
        Self::spawn_with(TestOptions::default()).await
    }

    /// Starts Redis with the default limits. Use `spawn_with` to tune them.
    pub async fn spawn_with_redis() -> Self {
        Self::spawn_with(TestOptions {
            redis: true,
            ..TestOptions::default()
        })
        .await
    }

    pub async fn spawn_with(options: TestOptions) -> Self {
        // `TEST_DATABASE_URL` lets contributors run the suite against a local
        // Postgres without Docker. Every test gets its own throwaway database.
        let (database_url, postgres) = match std::env::var("TEST_DATABASE_URL") {
            Ok(base_url) => (create_test_database(&base_url).await, None),
            Err(_) => {
                let postgres = Postgres::default()
                    .with_tag("17-alpine")
                    .start()
                    .await
                    .expect("failed to start postgres container");
                let host = postgres
                    .get_host()
                    .await
                    .expect("failed to read postgres host");
                let port = postgres
                    .get_host_port_ipv4(5432)
                    .await
                    .expect("failed to read postgres port");
                let url = format!("postgres://postgres:postgres@{host}:{port}/postgres");
                (url, Some(postgres))
            }
        };

        let (redis_url, redis_container) = if options.redis {
            let (url, container) = start_redis().await;
            (url, container)
        } else {
            ("redis://127.0.0.1:6379".to_owned(), None)
        };

        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect(&database_url)
            .await
            .expect("failed to connect to test postgres");

        redixer_core::migrations::migrate(&pool)
            .await
            .expect("failed to run migrations");

        let redis = if options.redis {
            Some(
                connect_redis(&redis_url)
                    .await
                    .expect("failed to connect to test redis"),
            )
        } else {
            None
        };

        let config = test_config(
            database_url,
            redis_url,
            options.click_stream_key.clone(),
            &options,
        );

        let router = build_router(pool.clone(), config, redis.clone(), Some(metrics_handle()));

        // Management endpoints require a session. Create one directly so each
        // test does not spend rate-limit tokens or argon2 time on login.
        let (token, user_id) = create_test_session(&pool).await;

        Self {
            router,
            pool,
            redis,
            click_stream_key: options.click_stream_key,
            user_id,
            auth_cookie: format!("{SESSION_COOKIE}={token}"),
            _postgres: postgres,
            _redis: redis_container,
        }
    }

    pub async fn get(&self, uri: &str) -> TestResponse {
        self.request(
            Request::builder()
                .uri(uri)
                .body(Body::empty())
                .expect("failed to build GET request"),
        )
        .await
    }

    pub async fn head(&self, uri: &str) -> TestResponse {
        self.request(
            Request::builder()
                .method("HEAD")
                .uri(uri)
                .body(Body::empty())
                .expect("failed to build HEAD request"),
        )
        .await
    }

    /// Sends a GET with an extra header, used by rate-limit tests to isolate
    /// each test behind a distinct client key.
    pub async fn get_with_header(&self, uri: &str, name: &str, value: &str) -> TestResponse {
        self.request(
            Request::builder()
                .uri(uri)
                .header(name, value)
                .body(Body::empty())
                .expect("failed to build GET request"),
        )
        .await
    }

    pub async fn post_json(&self, uri: &str, body: &serde_json::Value) -> TestResponse {
        self.request(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("failed to build POST request"),
        )
        .await
    }

    /// Sends a POST with an arbitrary body and content type, for rejection tests.
    pub async fn post_raw(&self, uri: &str, body: &str, content_type: &str) -> TestResponse {
        self.request(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body.to_owned()))
                .expect("failed to build POST request"),
        )
        .await
    }

    pub async fn delete(&self, uri: &str) -> TestResponse {
        self.request(
            Request::builder()
                .method("DELETE")
                .uri(uri)
                .body(Body::empty())
                .expect("failed to build DELETE request"),
        )
        .await
    }

    /// Sends a request with any method, headers and body.
    pub async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> TestResponse {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.request(
            request
                .body(Body::from(body.to_owned()))
                .expect("failed to build request"),
        )
        .await
    }

    pub async fn get_with_cookie(&self, uri: &str, cookie: &str) -> TestResponse {
        self.request(
            Request::builder()
                .uri(uri)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .expect("failed to build GET request"),
        )
        .await
    }

    pub async fn post_json_with_cookie(
        &self,
        uri: &str,
        cookie: &str,
        body: &serde_json::Value,
    ) -> TestResponse {
        self.request(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .header(header::COOKIE, cookie)
                .body(Body::from(body.to_string()))
                .expect("failed to build POST request"),
        )
        .await
    }

    pub async fn delete_with_cookie(&self, uri: &str, cookie: &str) -> TestResponse {
        self.request(
            Request::builder()
                .method("DELETE")
                .uri(uri)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .expect("failed to build DELETE request"),
        )
        .await
    }

    /// Creates an independent account and returns its `Cookie` header.
    pub async fn create_account(&self, username: &str) -> String {
        let response = self
            .post_json(
                "/api/auth/register",
                &serde_json::json!({ "username": username, "password": "correct-horse-battery" }),
            )
            .await;
        assert_eq!(
            response.status,
            StatusCode::CREATED,
            "registration failed for {username}"
        );
        let cookie = response
            .header("set-cookie")
            .expect("registration did not set a cookie");
        cookie.split(';').next().unwrap_or(cookie).to_owned()
    }

    async fn request(&self, mut request: Request<Body>) -> TestResponse {
        if !self.auth_cookie.is_empty() && !request.headers().contains_key(header::COOKIE) {
            request.headers_mut().insert(
                header::COOKIE,
                axum::http::HeaderValue::from_str(&self.auth_cookie)
                    .expect("invalid test cookie header"),
            );
        }

        let response = self
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("request failed");
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("failed to read response body")
            .to_bytes();

        TestResponse {
            status,
            headers,
            body: body.to_vec(),
        }
    }
}

/// Builds the same configuration used by `TestApp` without starting services.
/// The route-inventory test only needs a router and can use a lazy pool.
pub fn test_config(
    database_url: String,
    redis_url: String,
    click_stream_key: String,
    options: &TestOptions,
) -> Config {
    Config {
        database_url,
        redis_url,
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        public_base_url: "http://localhost:8080".to_owned(),
        database_max_connections: 5,
        cache_ttl_seconds: options.cache_ttl_seconds,
        rate_limit_capacity: options.rate_limit_capacity,
        rate_limit_refill_per_second: options.rate_limit_refill_per_second,
        click_stream_key,
        click_consumer_group: DEFAULT_CLICK_CONSUMER_GROUP.to_owned(),
        click_stream_max_len: 100_000,
        worker_consumer_name: "test-worker".to_owned(),
        worker_batch_size: 100,
        worker_block_ms: 5_000,
        worker_claim_idle_ms: 60_000,
        session_ttl_seconds: 60 * 60,
        google_client_id: String::new(),
        google_client_secret: String::new(),
        google_redirect_url: String::new(),
    }
}

/// Reads the registered `METHOD path` pairs from axum's `Debug` output.
///
/// Axum does not expose a stable route inventory, so the test parses the same
/// representation that its `Debug` implementation prints. Only methods with an
/// actual handler are collected; the auto-generated HEAD handler is ignored.
pub fn registered_routes(router: &axum::Router) -> BTreeSet<String> {
    let debug = format!("{router:?}");
    let start = debug
        .find("path_router: PathRouter {")
        .expect("router debug has no path_router");
    let end = debug
        .find(", fallback_router:")
        .expect("router debug has no fallback_router");
    let section = &debug[start..end];
    let node_at = section
        .find(", node:")
        .expect("path_router debug has no node");
    let routes_section = &section[..node_at];
    let paths_section = &section[node_at..];

    let mut paths = HashMap::new();
    for chunk in paths_section.split("RouteId(").skip(1) {
        let close = chunk.find(')').expect("unterminated RouteId in node");
        let id = &chunk[..close];
        let rest = &chunk[close + 1..];
        let first_quote = rest.find('"').expect("route path is not quoted");
        let after_first = &rest[first_quote + 1..];
        let last_quote = after_first
            .find('"')
            .expect("route path has no closing quote");
        paths.insert(id, &after_first[..last_quote]);
    }

    let mut routes = BTreeSet::new();
    for chunk in routes_section.split("RouteId(").skip(1) {
        let close = chunk.find(')').expect("unterminated RouteId in routes");
        let id = &chunk[..close];
        let path = *paths
            .get(id)
            .unwrap_or_else(|| panic!("no path registered for RouteId({id})"));
        let body = &chunk[close + 1..];
        for (field, method) in [
            ("get", "GET"),
            ("post", "POST"),
            ("put", "PUT"),
            ("patch", "PATCH"),
            ("delete", "DELETE"),
        ] {
            if body.contains(&format!("{field}: Route")) {
                routes.insert(format!("{method} {path}"));
            }
        }
    }
    routes
}

/// The Prometheus recorder is process-global, so tests install it once and
/// share the handle. The metrics test asserts that the endpoint renders; other
/// tests simply carry the handle without scraping it.
fn metrics_handle() -> PrometheusHandle {
    static HANDLE: OnceLock<PrometheusHandle> = OnceLock::new();
    HANDLE
        .get_or_init(|| {
            PrometheusBuilder::new()
                .install_recorder()
                .expect("failed to install test Prometheus recorder")
        })
        .clone()
}

async fn start_redis() -> (String, Option<ContainerAsync<Redis>>) {
    if let Ok(url) = std::env::var("TEST_REDIS_URL") {
        return (url, None);
    }

    let redis = Redis::default()
        .with_tag("7-alpine")
        .start()
        .await
        .expect("failed to start redis container");
    let host = redis.get_host().await.expect("failed to read redis host");
    let port = redis
        .get_host_port_ipv4(REDIS_PORT)
        .await
        .expect("failed to read redis port");

    (format!("redis://{host}:{port}"), Some(redis))
}

/// Generates a code that stays unique across test databases and across runs
/// that share a local `TEST_REDIS_URL`.
pub fn unique_code(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before the Unix epoch")
        .as_millis();
    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);

    format!("{prefix}{millis:x}{suffix:x}")
}

/// Client keys are free-form in the limiter; a unique value keeps parallel
/// tests from sharing a token bucket on a local Redis instance.
pub fn unique_client_key() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("test-client-{}-{suffix}", std::process::id())
}

/// Creates a user and a session directly in PostgreSQL, bypassing argon2 and
/// the login rate limiter. Returns the raw session token and the user id.
async fn create_test_session(pool: &PgPool) -> (String, i64) {
    let token = unique_code("session");
    let token_hash = Sha256::digest(token.as_bytes()).to_vec();
    let username = unique_code("tester");

    let user_id: i64 =
        sqlx::query("INSERT INTO users (username, google_sub) VALUES ($1, $2) RETURNING id")
            .bind(&username)
            .bind(format!("google-{token}"))
            .fetch_one(pool)
            .await
            .expect("failed to create test user")
            .get("id");

    sqlx::query(
        "INSERT INTO sessions (token_hash, user_id, expires_at) \
         VALUES ($1, $2, now() + interval '1 day')",
    )
    .bind(token_hash)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("failed to create test session");

    (token, user_id)
}

async fn create_test_database(base_url: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let (server_url, _) = base_url
        .rsplit_once('/')
        .expect("TEST_DATABASE_URL must include a database name");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before the Unix epoch")
        .as_nanos();
    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = format!("redixer_test_{}_{nanos}_{suffix}", std::process::id());

    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&format!("{server_url}/postgres"))
        .await
        .expect("failed to connect to the maintenance database");
    // `name` is generated internally and only contains digits and underscores.
    let statement = format!(r#"CREATE DATABASE "{name}""#);
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .execute(&admin)
        .await
        .expect("failed to create test database");
    admin.close().await;

    format!("{server_url}/{name}")
}

pub struct TestResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl TestResponse {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).expect("response body is not valid JSON")
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}
