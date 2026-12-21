//! Account endpoints: local registration/login, sessions, and Google OAuth.
//!
//! All successful login paths end by creating the same server-side session and
//! setting the same `HttpOnly` cookie, so the rest of the API does not need to
//! care how the user authenticated.

use anyhow::{Context, bail};
use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum_extra::extract::CookieJar;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use url::Url;
use utoipa::ToSchema;

use crate::auth::{self, CurrentUser, OAUTH_COOKIE, SESSION_COOKIE, random_token, sha256_base64};
use crate::error::{ApiError, ErrorBody};
use crate::extract::{ApiJson, ApiQuery, reject_nul};
use crate::repository;
use crate::state::AppState;

const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v3/userinfo";
const MIN_PASSWORD_LEN: usize = 10;
const MAX_PASSWORD_LEN: usize = 128;
const MIN_USERNAME_LEN: usize = 3;
const MAX_USERNAME_LEN: usize = 32;

#[derive(Debug, Deserialize, ToSchema)]
pub struct CredentialsRequest {
    username: String,
    password: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UserResponse {
    id: i64,
    username: String,
}

impl From<repository::UserRecord> for UserResponse {
    fn from(user: repository::UserRecord) -> Self {
        Self {
            id: user.id,
            username: user.username,
        }
    }
}

fn validate_username(raw: &str) -> Result<String, ApiError> {
    let username = raw.trim();
    let length = username.chars().count();
    if !(MIN_USERNAME_LEN..=MAX_USERNAME_LEN).contains(&length) {
        return Err(ApiError::BadRequest(format!(
            "username must be between {MIN_USERNAME_LEN} and {MAX_USERNAME_LEN} characters"
        )));
    }
    if !username
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(ApiError::BadRequest(
            "username may only contain letters, numbers, hyphens and underscores".to_owned(),
        ));
    }
    Ok(username.to_owned())
}

fn validate_password(password: &str) -> Result<(), ApiError> {
    let length = password.chars().count();
    if !(MIN_PASSWORD_LEN..=MAX_PASSWORD_LEN).contains(&length) {
        return Err(ApiError::BadRequest(format!(
            "password must be between {MIN_PASSWORD_LEN} and {MAX_PASSWORD_LEN} characters"
        )));
    }
    Ok(())
}

fn issue_session(jar: CookieJar, token: String, ttl_seconds: u64, secure: bool) -> CookieJar {
    jar.add(auth::session_cookie(token, ttl_seconds, secure))
}

#[utoipa::path(
    post,
    path = "/api/auth/register",
    tags = ["account"],
    request_body = CredentialsRequest,
    responses(
        (status = 201, description = "Account created and session cookie issued", body = UserResponse),
        (status = 400, description = "Invalid credentials payload", body = ErrorBody),
        (status = 403, description = "Request sent by a page on another origin", body = ErrorBody),
        (status = 409, description = "Username already taken", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn register(
    State(state): State<AppState>,
    jar: CookieJar,
    ApiJson(payload): ApiJson<CredentialsRequest>,
) -> Result<Response, ApiError> {
    let username = validate_username(&payload.username)?;
    validate_password(&payload.password)?;

    let password_hash = auth::hash_password(&payload.password)?;
    let user = repository::create_user(&state.pool, &username, &password_hash).await?;

    let token =
        auth::create_session(&state.pool, user.id, state.config.session_ttl_seconds).await?;
    let jar = issue_session(
        jar,
        token,
        state.config.session_ttl_seconds,
        state.config.cookie_secure(),
    );

    Ok((StatusCode::CREATED, jar, Json(UserResponse::from(user))).into_response())
}

#[utoipa::path(
    post,
    path = "/api/auth/login",
    tags = ["account"],
    request_body = CredentialsRequest,
    responses(
        (status = 200, description = "Signed in and session cookie issued", body = UserResponse),
        (status = 400, description = "Invalid credentials payload", body = ErrorBody),
        (status = 401, description = "Invalid username or password", body = ErrorBody),
        (status = 403, description = "Request sent by a page on another origin", body = ErrorBody),
        (status = 429, description = "Rate limit exceeded", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn login(
    State(state): State<AppState>,
    jar: CookieJar,
    ApiJson(payload): ApiJson<CredentialsRequest>,
) -> Result<Response, ApiError> {
    // Registration restricts usernames further; login only needs a safe lookup.
    reject_nul("username", &payload.username)?;

    let candidate = repository::find_user_by_username(&state.pool, payload.username.trim()).await?;

    // Always run Argon2, including for unknown users and Google-only accounts.
    let verified = auth::verify_password_for_login(
        candidate
            .as_ref()
            .and_then(|user| user.password_hash.as_deref()),
        &payload.password,
    );
    let Some(user) = candidate.filter(|_| verified) else {
        return Err(ApiError::InvalidCredentials);
    };

    let token =
        auth::create_session(&state.pool, user.id, state.config.session_ttl_seconds).await?;
    let jar = issue_session(
        jar,
        token,
        state.config.session_ttl_seconds,
        state.config.cookie_secure(),
    );

    Ok((jar, Json(UserResponse::from(user))).into_response())
}

#[utoipa::path(
    post,
    path = "/api/auth/logout",
    tags = ["account"],
    responses(
        (status = 204, description = "Session removed"),
        (status = 403, description = "Request sent by a page on another origin", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn logout(State(state): State<AppState>, jar: CookieJar) -> Result<Response, ApiError> {
    if let Some(cookie) = jar.get(SESSION_COOKIE) {
        auth::delete_session(&state.pool, cookie.value()).await?;
    }

    let jar = jar.add(auth::clear_cookie(
        SESSION_COOKIE,
        state.config.cookie_secure(),
    ));
    Ok((jar, StatusCode::NO_CONTENT).into_response())
}

#[utoipa::path(
    get,
    path = "/api/me",
    tags = ["account"],
    responses(
        (status = 200, description = "Current account", body = UserResponse),
        (status = 401, description = "Authentication required", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn me(user: CurrentUser) -> Json<UserResponse> {
    Json(UserResponse {
        id: user.id,
        username: user.username,
    })
}

/// Legacy alias kept for existing clients; `GET /api/me` is the documented path.
#[utoipa::path(
    get,
    path = "/api/auth/me",
    tags = ["account"],
    responses(
        (status = 200, description = "Current account", body = UserResponse),
        (status = 401, description = "Authentication required", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn legacy_me(user: CurrentUser) -> Json<UserResponse> {
    me(user).await
}

// ---------------------------------------------------------------------------
// Google OAuth 2.0 (authorization code + PKCE)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct GoogleCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct OAuthState {
    state: String,
    verifier: String,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
}

#[derive(Debug, Deserialize)]
struct UserInfo {
    sub: String,
    email: Option<String>,
    #[serde(default)]
    email_verified: bool,
}

/// Redirects the browser to Google with state and PKCE values stored in a
/// short-lived `HttpOnly` cookie.
#[utoipa::path(
    get,
    path = "/api/auth/google/start",
    tags = ["account"],
    responses(
        (status = 307, description = "Redirect to Google with state and PKCE"),
        (status = 404, description = "Google sign-in is not configured", body = ErrorBody),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn google_start(State(state): State<AppState>) -> Result<Response, ApiError> {
    if !state.config.google_oauth_enabled() {
        return Err(ApiError::NotFound);
    }

    let state_value = random_token();
    let verifier = random_token();
    let challenge = sha256_base64(&verifier);

    let payload = serde_json::to_vec(&OAuthState {
        state: state_value.clone(),
        verifier,
    })
    .map_err(|error| {
        tracing::error!(error = %error, "failed to serialize oauth state");
        ApiError::Internal
    })?;
    let encoded = URL_SAFE_NO_PAD.encode(payload);

    let mut url = Url::parse(GOOGLE_AUTH_URL).map_err(|_| ApiError::Internal)?;
    url.query_pairs_mut()
        .append_pair("client_id", &state.config.google_client_id)
        .append_pair("redirect_uri", &state.config.google_redirect_url)
        .append_pair("response_type", "code")
        .append_pair("scope", "openid email profile")
        .append_pair("state", &state_value)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("access_type", "online")
        .append_pair("prompt", "select_account");

    let jar = CookieJar::new().add(auth::oauth_cookie(encoded, state.config.cookie_secure()));

    Ok((jar, Redirect::temporary(url.as_str())).into_response())
}

/// Validates the callback, exchanges the code, creates the session, and sends
/// the browser back to the app. Failures redirect with a generic flag so the
/// UI can show a message without leaking provider details.
#[utoipa::path(
    get,
    path = "/api/auth/google/callback",
    tags = ["account"],
    params(
        ("code" = Option<String>, Query, description = "Authorization code returned by Google"),
        ("state" = Option<String>, Query, description = "State value returned by Google"),
        ("error" = Option<String>, Query, description = "Error flag returned by Google"),
    ),
    responses(
        (status = 303, description = "Redirect to the app, with ?auth_error=google on failure"),
        (status = 500, description = "Unexpected failure", body = ErrorBody),
    )
)]
pub async fn google_callback(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<GoogleCallbackQuery>,
    jar: CookieJar,
) -> Response {
    let secure = state.config.cookie_secure();

    match complete_google(&state, &jar, &query).await {
        Ok(session_token) => {
            let jar = issue_session(jar, session_token, state.config.session_ttl_seconds, secure)
                .add(auth::clear_cookie(OAUTH_COOKIE, secure));

            (jar, Redirect::to("/")).into_response()
        }
        Err(error) => {
            tracing::warn!(error = %error, "google sign-in failed");
            let jar = jar.add(auth::clear_cookie(OAUTH_COOKIE, secure));
            (jar, Redirect::to("/?auth_error=google")).into_response()
        }
    }
}

async fn complete_google(
    state: &AppState,
    jar: &CookieJar,
    query: &GoogleCallbackQuery,
) -> anyhow::Result<String> {
    if !state.config.google_oauth_enabled() {
        bail!("google oauth is not configured");
    }
    if let Some(error) = &query.error {
        bail!("google returned an error: {error}");
    }

    let code = query
        .code
        .as_deref()
        .context("missing authorization code")?;
    let returned_state = query.state.as_deref().context("missing oauth state")?;

    let cookie = jar
        .get(OAUTH_COOKIE)
        .context("missing oauth state cookie")?;
    let decoded = URL_SAFE_NO_PAD
        .decode(cookie.value())
        .context("invalid oauth state cookie")?;
    let expected: OAuthState =
        serde_json::from_slice(&decoded).context("invalid oauth state payload")?;

    if expected.state != returned_state {
        bail!("oauth state mismatch");
    }

    let client = reqwest::Client::new();

    let token_response = client
        .post(GOOGLE_TOKEN_URL)
        .form(&[
            ("code", code),
            ("client_id", &state.config.google_client_id),
            ("client_secret", &state.config.google_client_secret),
            ("redirect_uri", &state.config.google_redirect_url),
            ("grant_type", "authorization_code"),
            ("code_verifier", &expected.verifier),
        ])
        .send()
        .await
        .context("failed to reach google token endpoint")?;

    if !token_response.status().is_success() {
        bail!("google token endpoint returned {}", token_response.status());
    }
    let token: TokenResponse = token_response
        .json()
        .await
        .context("invalid google token response")?;

    let userinfo_response = client
        .get(GOOGLE_USERINFO_URL)
        .bearer_auth(&token.access_token)
        .send()
        .await
        .context("failed to reach google userinfo endpoint")?;

    if !userinfo_response.status().is_success() {
        bail!(
            "google userinfo endpoint returned {}",
            userinfo_response.status()
        );
    }
    let info: UserInfo = userinfo_response
        .json()
        .await
        .context("invalid google userinfo response")?;

    if !info.email_verified {
        bail!("google account email is not verified");
    }
    let email = info
        .email
        .as_deref()
        .context("google account has no email")?;
    let base_username = google_username(email);

    let user = repository::upsert_google_user(&state.pool, &info.sub, Some(email), &base_username)
        .await
        .map_err(|error| anyhow::anyhow!("failed to upsert google user: {error}"))?;

    let session =
        auth::create_session(&state.pool, user.id, state.config.session_ttl_seconds).await?;

    Ok(session)
}

/// Derives a safe username from the Google email local part.
fn google_username(email: &str) -> String {
    let local = email.split('@').next().unwrap_or("user");
    let base: String = local
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(24)
        .collect();

    if base.chars().count() >= MIN_USERNAME_LEN {
        base
    } else {
        "user".to_owned()
    }
}
