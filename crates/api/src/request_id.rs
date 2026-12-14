//! Request identifiers.
//!
//! Every response served by the API carries an `x-request-id` header, and
//! server errors echo the same value in `details.request_id`. A client can
//! quote that id in a bug report and it can be matched against the log line
//! without exposing the internal error to the caller.

use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use rand::RngCore;

pub const HEADER: HeaderName = HeaderName::from_static("x-request-id");

tokio::task_local! {
    static CURRENT: String;
}

/// The id assigned to the request currently being served, if the middleware
/// is installed. Used by the error renderer and the logging calls.
pub fn current() -> Option<String> {
    CURRENT.try_with(Clone::clone).ok()
}

/// Assigns an id before the handler runs and adds it to the response headers.
pub async fn attach(request: Request, next: Next) -> Response {
    let id = generate();
    let mut response = CURRENT.scope(id.clone(), next.run(request)).await;

    if let Ok(value) = HeaderValue::from_str(&id) {
        response.headers_mut().insert(HEADER, value);
    }

    response
}

fn generate() -> String {
    let mut bytes = [0_u8; 16];
    rand::rng().fill_bytes(&mut bytes);

    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_hex_and_unique() {
        let first = generate();
        let second = generate();

        assert_eq!(first.len(), 32);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }
}
