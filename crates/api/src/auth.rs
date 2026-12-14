//! Authentication primitives: password hashing, sessions, and the
//! `CurrentUser` extractor used by the management API.
//!
//! Sessions are opaque random tokens. Only their SHA-256 hash is stored in
//! PostgreSQL, and the browser holds the raw token in an `HttpOnly` cookie.
//! Password hashes use Argon2id.

use std::sync::LazyLock;

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cookie::time::Duration as CookieDuration;
use rand::RngCore;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};

use crate::error::ApiError;
use crate::state::AppState;

pub const SESSION_COOKIE: &str = "rdx_sess";
pub const OAUTH_COOKIE: &str = "rdx_oauth";

/// The authenticated account attached to a request.
#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub id: i64,
    pub username: String,
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_request_parts(parts, state)
            .await
            .map_err(|_| ApiError::Unauthorized)?;
        let token = jar
            .get(SESSION_COOKIE)
            .map(|cookie| cookie.value().to_owned())
            .ok_or(ApiError::Unauthorized)?;

        session_user(&state.pool, &token)
            .await?
            .ok_or(ApiError::Unauthorized)
    }
}

/// Generates a URL-safe random token with 256 bits of entropy.
pub fn random_token() -> String {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

/// SHA-256 for PKCE challenges.
pub fn sha256_base64(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(value.as_bytes()))
}

/// Stores a new session and returns the raw token for the cookie.
pub async fn create_session(
    pool: &PgPool,
    user_id: i64,
    ttl_seconds: u64,
) -> Result<String, sqlx::Error> {
    let token = random_token();
    let token_hash = hash_token(&token);

    sqlx::query(
        r#"
        INSERT INTO sessions (token_hash, user_id, expires_at)
        VALUES ($1, $2, now() + make_interval(secs => $3))
        "#,
    )
    .bind(&token_hash)
    .bind(user_id)
    .bind(ttl_seconds as f64)
    .execute(pool)
    .await?;

    Ok(token)
}

/// Resolves a raw token to its user, ignoring expired sessions.
pub async fn session_user(pool: &PgPool, token: &str) -> Result<Option<CurrentUser>, sqlx::Error> {
    let token_hash = hash_token(token);

    let row = sqlx::query(
        r#"
        SELECT u.id, u.username
        FROM sessions s
        JOIN users u ON u.id = s.user_id
        WHERE s.token_hash = $1 AND s.expires_at > now()
        "#,
    )
    .bind(&token_hash)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|row| CurrentUser {
        id: row.get("id"),
        username: row.get("username"),
    }))
}

/// Deletes a session. Unknown tokens are ignored.
pub async fn delete_session(pool: &PgPool, token: &str) -> Result<(), sqlx::Error> {
    let token_hash = hash_token(token);
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(&token_hash)
        .execute(pool)
        .await?;
    Ok(())
}

/// Hashes a password with Argon2id and a fresh random salt.
///
/// Argon2 is intentionally CPU-heavy. The current request volume is low enough
/// to run it inline; a `spawn_blocking` wrapper is the next step if login load
/// grows.
pub fn hash_password(password: &str) -> Result<String, ApiError> {
    let mut salt_bytes = [0_u8; 16];
    rand::rng().fill_bytes(&mut salt_bytes);
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|error| {
        tracing::error!(error = %error, "failed to encode password salt");
        ApiError::Internal
    })?;

    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| {
            tracing::error!(error = %error, "failed to hash password");
            ApiError::Internal
        })
}

/// Constant-time-ish verification; returns `false` for malformed hashes.
pub fn verify_password(password_hash: &str, password: &str) -> bool {
    PasswordHash::new(password_hash).is_ok_and(|parsed| {
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

/// A hash built once with the same `Argon2::default()` parameters as real
/// passwords. It only exists to keep failed logins as expensive as successful
/// ones; its password is never accepted.
static DUMMY_PASSWORD_HASH: LazyLock<String> = LazyLock::new(|| {
    hash_password("redixer-dummy-password-not-accepted-for-any-account")
        .expect("failed to build the dummy Argon2 hash")
});

/// Runs password verification on every login attempt.
///
/// Missing users and Google-only accounts have no stored hash, so they are
/// verified against the dummy hash instead and the result is discarded. The
/// metric makes that branch observable without timing measurements.
pub fn verify_password_for_login(password_hash: Option<&str>, password: &str) -> bool {
    let Some(password_hash) = password_hash else {
        metrics::counter!("redixer_login_dummy_verifications_total").increment(1);
        let _ = verify_password(&DUMMY_PASSWORD_HASH, password);
        return false;
    };

    verify_password(password_hash, password)
}

/// Builds the session cookie. `Secure` is enabled for HTTPS deployments.
pub fn session_cookie(token: String, ttl_seconds: u64, secure: bool) -> Cookie<'static> {
    let mut cookie = Cookie::new(SESSION_COOKIE, token);
    cookie.set_http_only(true);
    cookie.set_secure(secure);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/");
    cookie.set_max_age(CookieDuration::seconds(ttl_seconds as i64));
    cookie
}

/// Short-lived cookie that carries OAuth `state` and the PKCE verifier.
pub fn oauth_cookie(payload: String, secure: bool) -> Cookie<'static> {
    let mut cookie = Cookie::new(OAUTH_COOKIE, payload);
    cookie.set_http_only(true);
    cookie.set_secure(secure);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/");
    cookie.set_max_age(CookieDuration::seconds(600));
    cookie
}

pub fn clear_cookie(name: &'static str, secure: bool) -> Cookie<'static> {
    let mut cookie = Cookie::new(name, "");
    cookie.set_http_only(true);
    cookie.set_secure(secure);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/");
    cookie.set_max_age(CookieDuration::ZERO);
    cookie
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_hash_uses_a_real_argon2_hash_but_never_accepts_it() {
        let parsed = PasswordHash::new(&DUMMY_PASSWORD_HASH).expect("dummy hash is valid PHC");
        assert_eq!(parsed.algorithm.as_str(), "argon2id");

        let real = hash_password("a-real-password").expect("failed to hash");
        let real_params = PasswordHash::new(&real).expect("real hash is valid");
        assert_eq!(parsed.params.to_string(), real_params.params.to_string());

        // The branch runs the same verifier but always rejects the attempt.
        assert!(!verify_password_for_login(
            None,
            "redixer-dummy-password-not-accepted-for-any-account"
        ));
    }
}
