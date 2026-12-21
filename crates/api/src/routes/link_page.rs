//! Pages shown to people who open a link that does not work.

use axum::http::{HeaderMap, header};
use axum::response::{Html, IntoResponse};

const TEMPLATE: &str = include_str!("../../public/link-error.html");

/// A page with fixed text. It never includes the code or any link data, so
/// there is nothing to escape and nothing to leak.
#[derive(Debug, Clone, Copy)]
pub struct LinkPage {
    title: &'static str,
    message: &'static str,
}

pub const NOT_FOUND: LinkPage = LinkPage {
    title: "No encontramos este enlace",
    message: "Puede que la dirección esté mal escrita o que el enlace se haya eliminado.",
};

pub const GONE: LinkPage = LinkPage {
    title: "Este enlace ya no está disponible",
    message: "Si todavía lo necesitás, consultá con quien te lo compartió.",
};

impl LinkPage {
    pub fn render(self) -> impl IntoResponse {
        let html = TEMPLATE
            .replace("{{title}}", self.title)
            .replace("{{message}}", self.message);

        (
            [
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            Html(html),
        )
    }
}

/// Whether the client asked for HTML in preference to JSON.
///
/// `text/html` must be named: a missing header or a bare `*/*`, which is what
/// curl and most HTTP libraries send, keeps the JSON body. On a tie, an
/// explicit JSON type wins and a wildcard loses.
pub fn prefers_html(headers: &HeaderMap) -> bool {
    let mut html = 0.0;
    // Quality and specificity of the best range that matches JSON.
    let mut json = (0, 0.0);

    for range in headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
    {
        let mut parts = range.split(';').map(str::trim);
        let media_type = parts.next().unwrap_or_default().to_ascii_lowercase();
        let quality = parts
            .filter_map(|parameter| parameter.split_once('='))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("q"))
            .map_or(1.0, |(_, value)| value.trim().parse::<f32>().unwrap_or(0.0));

        let specificity = match media_type.as_str() {
            "text/html" => {
                html = quality;
                continue;
            }
            "application/json" => 3,
            "application/*" => 2,
            "*/*" => 1,
            _ => continue,
        };
        if specificity > json.0 {
            json = (specificity, quality);
        }
    }

    let (specificity, json) = json;
    html > json || (html > 0.0 && html == json && specificity < 3)
}

#[cfg(test)]
mod tests {
    use super::prefers_html;
    use axum::http::{HeaderMap, HeaderValue, header};

    fn accepts(values: &[&'static str]) -> bool {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::ACCEPT, HeaderValue::from_static(value));
        }
        prefers_html(&headers)
    }

    #[test]
    fn html_is_only_chosen_when_the_client_prefers_it() {
        for accept in [
            "text/html",
            "TEXT/HTML; charset=utf-8",
            // Firefox, Chrome and Safari.
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            "text/html, */*",
            "application/json;q=0.5, text/html;q=0.6",
            "*/*;q=0.1, text/html;q=0.2",
        ] {
            assert!(accepts(&[accept]), "{accept}");
        }
        for accept in [
            "",
            "*/*",
            "text/*",
            "application/json",
            "application/json, text/html",
            "text/html, application/json",
            "text/html;q=0",
            "text/html;q=0.5, application/json",
            "text/html;q=0.5, */*",
            "text/html;q=nope",
            "image/avif,image/webp,*/*;q=0.8",
        ] {
            assert!(!accepts(&[accept]), "{accept}");
        }
        assert!(!accepts(&[]));
        assert!(accepts(&["application/json;q=0.5", "text/html"]));
    }
}
