pub mod account;
pub mod capabilities;
pub mod health;
pub mod home;
mod link_page;
pub mod links;
pub mod qr;
pub mod redirect;
pub mod stats;

use axum::Router;
use axum::middleware;
use axum::routing::{get, post};

use crate::metrics;
use crate::rate_limit;
use crate::state::AppState;

const FAVICON_SVG: &str = include_str!("../../public/favicon.svg");

async fn favicon() -> impl axum::response::IntoResponse {
    (
        [(axum::http::header::CONTENT_TYPE, "image/svg+xml")],
        FAVICON_SVG,
    )
}

async fn api_not_found() -> crate::error::ApiError {
    crate::error::ApiError::RouteNotFound
}

pub fn router(state: AppState) -> Router {
    // Only the management API is rate limited. Redirects are the hot read path
    // and stay outside this nested router.
    let api = Router::<AppState>::new()
        .route("/auth/register", post(account::register))
        .route("/auth/login", post(account::login))
        .route("/auth/logout", post(account::logout))
        .route("/auth/me", get(account::legacy_me))
        .route("/auth/google/start", get(account::google_start))
        .route("/auth/google/callback", get(account::google_callback))
        .route("/me", get(account::me))
        .route("/capabilities", get(capabilities::capabilities))
        .route("/openapi.json", get(crate::openapi::openapi))
        .route("/links", post(links::create_link))
        .route("/links", get(links::list_links))
        .route(
            "/links/{code}",
            get(links::get_link)
                .patch(links::update_link)
                .delete(links::delete_link),
        )
        .route("/links/{code}/stats", get(stats::link_stats))
        .route("/links/{code}/qr", get(qr::qr_code))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            rate_limit::enforce,
        ))
        // An explicit fallback is what `nest` uses for unmatched paths under
        // its prefix. Without it the parent's default fallback answers outside
        // this layer and the response would not be enveloped.
        .fallback(api_not_found)
        // Outside the rate limiter, so a page on another site cannot spend the
        // visitor's allowance.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::same_origin::enforce,
        ))
        // Applied to every response under `/api`, so extractor rejections and
        // service errors keep the error envelope.
        .layer(middleware::from_fn(crate::error::envelope_errors))
        // Outermost: every API response, successful or not, carries the id
        // that the server-side logs use for this request.
        .layer(middleware::from_fn(crate::request_id::attach));

    Router::<AppState>::new()
        .nest("/api", api)
        .route("/", get(home::home))
        .route("/health", get(health::health))
        .route("/metrics", get(metrics::metrics))
        .route("/favicon.ico", get(favicon))
        .route("/{code}", get(redirect::redirect))
        // Runs after routing, so `MatchedPath` is available for the route label.
        .layer(middleware::from_fn(metrics::record_http))
        .with_state(state)
}
