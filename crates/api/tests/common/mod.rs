#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use redixer_api::build_router;
use redixer_core::Config;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::{ContainerAsync, ImageExt};
use tower::ServiceExt;

pub struct TestApp {
    router: axum::Router,
    pub pool: PgPool,
    _postgres: Option<ContainerAsync<Postgres>>,
}

impl TestApp {
    pub async fn spawn() -> Self {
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

        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect(&database_url)
            .await
            .expect("failed to connect to test postgres");

        redixer_api::MIGRATOR
            .run(&pool)
            .await
            .expect("failed to run migrations");

        let config = Config {
            database_url,
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            public_base_url: "http://localhost:8080".to_owned(),
            database_max_connections: 5,
        };

        let router = build_router(pool.clone(), config);

        Self {
            router,
            pool,
            _postgres: postgres,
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
}
