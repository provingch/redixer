use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Duration, Utc};
use redis::aio::ConnectionManager;
use redis::streams::StreamPendingReply;
use redixer_core::events::CLICK_EVENT_FIELD;
use redixer_core::migrations::migrate;
use redixer_worker::{Worker, WorkerOptions, repository};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::redis::{REDIS_PORT, Redis};
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use testcontainers_modules::testcontainers::{ContainerAsync, ImageExt};

struct Services {
    pool: PgPool,
    redis_url: String,
    _postgres: Option<ContainerAsync<Postgres>>,
    _redis: Option<ContainerAsync<Redis>>,
}

impl Services {
    async fn start(with_redis: bool) -> Self {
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
                (
                    format!("postgres://postgres:postgres@{host}:{port}/postgres"),
                    Some(postgres),
                )
            }
        };

        let (redis_url, redis) = if with_redis {
            match std::env::var("TEST_REDIS_URL") {
                Ok(url) => (url, None),
                Err(_) => {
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
            }
        } else {
            (String::new(), None)
        };

        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect(&database_url)
            .await
            .expect("failed to connect to test postgres");
        migrate(&pool).await.expect("failed to run migrations");

        Self {
            pool,
            redis_url,
            _postgres: postgres,
            _redis: redis,
        }
    }
}

async fn connect_redis(url: &str) -> ConnectionManager {
    let client = redis::Client::open(url).expect("failed to parse redis url");
    ConnectionManager::new(client)
        .await
        .expect("failed to connect to redis")
}

fn unique_name(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before the Unix epoch")
        .as_nanos();
    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{nanos:x}-{suffix}")
}

async fn create_test_database(base_url: &str) -> String {
    let (server_url, _) = base_url
        .rsplit_once('/')
        .expect("TEST_DATABASE_URL must include a database name");
    let name = unique_name("redixer_worker_test").replace('-', "_");

    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&format!("{server_url}/postgres"))
        .await
        .expect("failed to connect to the maintenance database");
    let statement = format!(r#"CREATE DATABASE "{name}""#);
    sqlx::query(sqlx::AssertSqlSafe(statement))
        .execute(&admin)
        .await
        .expect("failed to create test database");
    admin.close().await;

    format!("{server_url}/{name}")
}

#[tokio::test]
async fn aggregate_clicks_is_idempotent() {
    let services = Services::start(false).await;
    let code = unique_name("idempotent");
    let now = Utc::now();
    let yesterday = now - Duration::days(1);

    let event_ids = vec!["1-0".to_owned(), "2-0".to_owned(), "3-0".to_owned()];
    let codes = vec![code.clone(), code.clone(), code.clone()];
    let clicked_at = vec![now, now, yesterday];

    let processed = repository::aggregate_clicks(&services.pool, &event_ids, &codes, &clicked_at)
        .await
        .expect("first aggregation should succeed");
    assert_eq!(processed, 3);

    // Replaying the same stream IDs must not double count.
    let processed = repository::aggregate_clicks(&services.pool, &event_ids, &codes, &clicked_at)
        .await
        .expect("replay should succeed");
    assert_eq!(processed, 0);

    let total: i64 = sqlx::query_scalar("SELECT total_clicks FROM link_stats WHERE code = $1")
        .bind(&code)
        .fetch_one(&services.pool)
        .await
        .expect("failed to read total clicks");
    assert_eq!(total, 3);

    let daily: Vec<(chrono::NaiveDate, i64)> =
        sqlx::query_as("SELECT day, clicks FROM link_daily_stats WHERE code = $1 ORDER BY day")
            .bind(&code)
            .fetch_all(&services.pool)
            .await
            .expect("failed to read daily clicks");

    assert_eq!(daily.len(), 2);
    assert_eq!(daily.iter().map(|(_, clicks)| clicks).sum::<i64>(), 3);
}

#[tokio::test]
async fn worker_processes_stream_events_and_acknowledges_them() {
    let services = Services::start(true).await;
    let connection = connect_redis(&services.redis_url).await;
    let stream = unique_name("stream");
    let group = unique_name("group");
    let consumer = unique_name("consumer");
    let code = unique_name("workerclick");

    let worker = Worker::new(
        connection.clone(),
        services.pool.clone(),
        WorkerOptions {
            stream_key: stream.clone(),
            consumer_group: group.clone(),
            consumer_name: consumer.clone(),
            batch_size: 10,
            block_ms: 100,
            claim_idle_ms: 1_000,
        },
    );
    worker
        .ensure_group()
        .await
        .expect("failed to create consumer group");

    let mut publisher = connection.clone();
    for _ in 0..2 {
        let event = redixer_core::ClickEvent::new(&code, Utc::now());
        let payload = serde_json::to_string(&event).expect("failed to encode event");
        let _: String = redis::cmd("XADD")
            .arg(&stream)
            .arg("*")
            .arg(CLICK_EVENT_FIELD)
            .arg(payload)
            .query_async(&mut publisher)
            .await
            .expect("failed to publish event");
    }

    assert_eq!(worker.poll_once().await.expect("first poll"), 2);
    assert_eq!(worker.poll_once().await.expect("second poll"), 0);

    let total: i64 = sqlx::query_scalar("SELECT total_clicks FROM link_stats WHERE code = $1")
        .bind(&code)
        .fetch_one(&services.pool)
        .await
        .expect("failed to read total clicks");
    assert_eq!(total, 2);

    let mut connection = connection;
    let pending: StreamPendingReply = redis::cmd("XPENDING")
        .arg(&stream)
        .arg(&group)
        .query_async(&mut connection)
        .await
        .expect("failed to read pending events");
    assert_eq!(pending.count(), 0);
}
