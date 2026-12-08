use axum::response::Html;

/// Serves the frontend from `crates/api/public/index.html`, embedded at compile
/// time.
///
/// It includes username/password and Google sign-in, link creation, a per-account
/// list with status (active/expired), per-link click stats, and a responsive
/// light/dark theme.
const HOME: &str = include_str!("../../public/index.html");

pub async fn home() -> Html<&'static str> {
    Html(HOME)
}
