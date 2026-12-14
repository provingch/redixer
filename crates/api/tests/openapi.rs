mod common;

use std::collections::BTreeSet;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use redixer_api::build_router;
use redixer_api::openapi::ApiDoc;
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use utoipa::OpenApi;

/// Builds the real router without starting PostgreSQL or Redis: route
/// registration does not need live services.
fn test_router() -> axum::Router {
    let url = "postgres://postgres:postgres@127.0.0.1:1/postgres";
    let pool = PgPoolOptions::new().connect_lazy(url).expect("lazy pool");
    let options = common::TestOptions::default();
    build_router(
        pool,
        common::test_config(
            url.to_owned(),
            "redis://127.0.0.1:6379".to_owned(),
            options.click_stream_key.clone(),
            &options,
        ),
        None,
        None,
    )
}

fn documented_routes() -> BTreeSet<String> {
    let document = <ApiDoc as OpenApi>::openapi();
    let mut routes = BTreeSet::new();

    for (path, item) in &document.paths.paths {
        if item.get.is_some() {
            routes.insert(format!("GET {path}"));
        }
        if item.post.is_some() {
            routes.insert(format!("POST {path}"));
        }
        if item.put.is_some() {
            routes.insert(format!("PUT {path}"));
        }
        if item.patch.is_some() {
            routes.insert(format!("PATCH {path}"));
        }
        if item.delete.is_some() {
            routes.insert(format!("DELETE {path}"));
        }
    }
    routes
}

#[tokio::test]
async fn openapi_document_matches_registered_routes() {
    let registered = common::registered_routes(&test_router());
    let documented = documented_routes();

    let undocumented: Vec<_> = registered
        .iter()
        .filter(|route| route.contains(" /api/"))
        .filter(|route| !documented.contains(*route))
        .collect();
    assert!(
        undocumented.is_empty(),
        "undocumented API handlers: {undocumented:?}"
    );
    let exclusions = ["GET /metrics", "GET /", "GET /favicon.ico"];
    let expected: BTreeSet<_> = registered
        .iter()
        .filter(|route| !exclusions.contains(&route.as_str()))
        .cloned()
        .collect();
    assert_eq!(
        expected, documented,
        "registered (excluding operational routes): {expected:?}\ndocumented: {documented:?}"
    );

    for excluded in exclusions {
        assert!(
            !documented.contains(excluded),
            "{excluded} must not be in the API document"
        );
    }
}

#[tokio::test]
async fn openapi_endpoint_serves_json_and_there_is_no_swagger_ui() {
    let router = test_router();
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/openapi.json")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");

    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .expect("content type")
            .starts_with("application/json")
    );
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body")
        .to_bytes();
    let document: Value = serde_json::from_slice(&bytes).expect("OpenAPI document is JSON");

    assert_eq!(document["info"]["title"], "Redixer API");
    assert!(document["paths"]["/health"]["get"].is_object());
    assert!(document["paths"]["/{code}"]["get"]["responses"]["302"].is_object());
    assert!(document["paths"]["/api/openapi.json"]["get"].is_object());
    for excluded in ["/metrics", "/", "/favicon.ico"] {
        assert!(
            document["paths"].get(excluded).is_none(),
            "{excluded} must not be in the API document"
        );
    }

    let swagger = router
        .oneshot(
            Request::builder()
                .uri("/api/swagger-ui")
                .body(Body::empty())
                .expect("request"),
        )
        .await
        .expect("response");
    assert_eq!(swagger.status(), StatusCode::NOT_FOUND);
}
