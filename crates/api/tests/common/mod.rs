#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use redixer_api::{build_router, connect_redis};
use redixer_core::Config;
use redixer_core::events::{DEFAULT_CLICK_CONSUMER_GROUP, DEFAULT_CLICK_STREAM_KEY};
use sqlx::PgPool;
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

        redixer_api::MIGRATOR
            .run(&pool)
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

        let config = Config {
            database_url,
            redis_url,
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            public_base_url: "http://localhost:8080".to_owned(),
            database_max_connections: 5,
            cache_ttl_seconds: options.cache_ttl_seconds,
            rate_limit_capacity: options.rate_limit_capacity,
            rate_limit_refill_per_second: options.rate_limit_refill_per_second,
            click_stream_key: options.click_stream_key.clone(),
            click_consumer_group: DEFAULT_CLICK_CONSUMER_GROUP.to_owned(),
            click_stream_max_len: 100_000,
            worker_consumer_name: "test-worker".to_owned(),
            worker_batch_size: 100,
            worker_block_ms: 5_000,
            worker_claim_idle_ms: 60_000,
        };

        let router = build_router(pool.clone(), config, redis.clone(), Some(metrics_handle()));

        Self {
            router,
            pool,
            redis,
            click_stream_key: options.click_stream_key,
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

    async fn request(&self, request: Request<Body>) -> TestResponse {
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

/// Installs the Prometheus recorder once per test binary. Counters accumulate
/// across tests in the same binary, so assertions should check for presence
/// rather than exact values.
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

    pub fn text(&self) -> String {
        String::from_utf8(self.body.clone()).expect("response body is not valid UTF-8")
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}
