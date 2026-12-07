pub mod health;
pub mod home;
pub mod links;
pub mod redirect;

use axum::Router;
use axum::routing::{get, post};

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::<AppState>::new()
        .route("/", get(home::home))
        .route("/health", get(health::health))
        .route("/api/links", post(links::create_link))
        .route(
            "/api/links/{code}",
            get(links::get_link).delete(links::delete_link),
        )
        .route("/{code}", get(redirect::redirect))
}
