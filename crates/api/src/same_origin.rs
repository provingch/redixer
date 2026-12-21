//! Rejects state-changing API requests that a browser sends from another site.
//!
//! The session cookie is `SameSite=Lax`, which already blocks most forged
//! requests. This covers the rest: sibling subdomains, which count as the same
//! site, and login requests, which need no cookie.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use url::Url;

use crate::error::ApiError;
use crate::state::AppState;

pub async fn enforce(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let changes_state = !matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    if changes_state && is_cross_origin(request.headers(), &state.config.public_base_url) {
        metrics::counter!("redixer_cross_origin_rejections_total").increment(1);
        // Enough to tell an attack from a wrong `PUBLIC_BASE_URL` or a proxy
        // that does not forward `Host`. No path, cookie or body is logged.
        tracing::warn!(
            method = %request.method(),
            origin = ?logged(request.headers(), "origin"),
            sec_fetch_site = ?logged(request.headers(), "sec-fetch-site"),
            host = ?logged(request.headers(), "host"),
            public_base_url = %state.config.public_base_url,
            "cross-origin write rejected; origin must match public_base_url or host"
        );
        return ApiError::CrossOrigin.into_response();
    }
    next.run(request).await
}

/// The client controls these values, so they are cut short. `?` in the log
/// escapes line breaks and control characters.
fn logged<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let value = headers.get(name)?.to_str().unwrap_or("<not ASCII>");
    Some(&value[..value.len().min(200)])
}

/// Either header is enough to reject. Clients that are not browsers send
/// neither and are allowed: they do not carry a victim's cookies.
fn is_cross_origin(headers: &HeaderMap, public_base_url: &str) -> bool {
    // `none` is a request started by the user, not by a page.
    let fetched_elsewhere = headers
        .get_all("sec-fetch-site")
        .iter()
        .any(|site| site != "same-origin" && site != "none");

    fetched_elsewhere
        || headers.get_all(header::ORIGIN).iter().any(|origin| {
            !origin
                .to_str()
                .is_ok_and(|origin| is_own_origin(origin, headers, public_base_url))
        })
}

/// Accepts the public origin and, when the service is reached through another
/// address such as `127.0.0.1` in development, the one in `Host`. A page cannot
/// choose the `Host` its requests carry.
///
/// `null`, sent by sandboxed frames and some redirects, does not parse as a URL
/// and is rejected.
fn is_own_origin(origin: &str, headers: &HeaderMap, public_base_url: &str) -> bool {
    let Ok(origin) = Url::parse(origin) else {
        return false;
    };
    let public = Url::parse(public_base_url).ok();
    if public
        .as_ref()
        .is_some_and(|public| public.origin() == origin.origin())
    {
        return true;
    }

    // On an HTTPS deployment, the plain HTTP version of the same host is not
    // trusted: anyone on the visitor's network can serve pages there.
    if public.is_some_and(|public| {
        public.scheme() == "https"
            && origin.scheme() == "http"
            && public.host_str() == origin.host_str()
    }) {
        return false;
    }

    // `Host` has no scheme, so it is read with the one of the origin.
    headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .and_then(|host| Url::parse(&format!("{}://{host}", origin.scheme())).ok())
        .is_some_and(|host| host.origin() == origin.origin())
}

#[cfg(test)]
mod tests {
    use super::is_cross_origin;
    use axum::http::{HeaderMap, HeaderName, HeaderValue};

    const PUBLIC: &str = "https://redixer.example/";

    fn cross_origin(base: &str, headers: &[(&'static str, &'static str)]) -> bool {
        let headers: HeaderMap = headers
            .iter()
            .map(|(name, value)| {
                (
                    HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            })
            .collect();
        is_cross_origin(&headers, base)
    }

    #[test]
    fn logged_headers_are_cut_short() {
        let mut headers = HeaderMap::new();
        assert_eq!(super::logged(&headers, "origin"), None);
        headers.insert("origin", HeaderValue::from_str(&"a".repeat(5000)).unwrap());
        assert_eq!(super::logged(&headers, "origin").unwrap().len(), 200);
        headers.insert("origin", HeaderValue::from_bytes(b"\xc3\xb1").unwrap());
        assert_eq!(super::logged(&headers, "origin"), Some("<not ASCII>"));
    }

    #[test]
    fn clients_without_browser_headers_are_allowed() {
        assert!(!cross_origin(PUBLIC, &[]));
        assert!(!cross_origin(PUBLIC, &[("host", "redixer.example")]));
    }

    #[test]
    fn sec_fetch_site_only_allows_the_own_origin_and_the_user() {
        for site in ["same-origin", "none"] {
            assert!(!cross_origin(PUBLIC, &[("sec-fetch-site", site)]), "{site}");
        }
        for site in ["cross-site", "same-site", "", "unknown"] {
            assert!(cross_origin(PUBLIC, &[("sec-fetch-site", site)]), "{site}");
        }
    }

    #[test]
    fn origin_must_match_the_public_url_or_the_host() {
        // The proxy may forward an internal `Host`.
        for headers in [
            &[("origin", "https://redixer.example")][..],
            &[
                ("origin", "https://redixer.example"),
                ("host", "127.0.0.1:8080"),
            ],
            &[
                ("origin", "http://127.0.0.1:8080"),
                ("host", "127.0.0.1:8080"),
            ],
        ] {
            assert!(!cross_origin(PUBLIC, headers), "{headers:?}");
        }
        for origin in [
            "https://evil.example",
            "https://sub.redixer.example",
            "https://redixer.example.evil.example",
            "https://redixer.example:8443",
            "http://redixer.example",
            "null",
            "",
        ] {
            let headers = [("origin", origin), ("host", "redixer.example")];
            assert!(cross_origin(PUBLIC, &headers), "{origin}");
        }
    }

    #[test]
    fn local_development_works_on_any_local_address() {
        let base = "http://localhost:8080";
        for (origin, host) in [
            ("http://localhost:8080", "localhost:8080"),
            ("http://127.0.0.1:8080", "127.0.0.1:8080"),
            ("http://localhost:5173", "localhost:5173"),
        ] {
            assert!(!cross_origin(base, &[("origin", origin), ("host", host)]));
        }
    }

    #[test]
    fn one_foreign_header_is_enough() {
        assert!(cross_origin(
            PUBLIC,
            &[
                ("origin", "https://redixer.example"),
                ("sec-fetch-site", "cross-site"),
            ],
        ));
        assert!(cross_origin(
            PUBLIC,
            &[
                ("origin", "https://evil.example"),
                ("sec-fetch-site", "same-origin"),
            ],
        ));
    }
}
