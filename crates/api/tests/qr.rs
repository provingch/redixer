mod common;

use axum::http::StatusCode;
use common::{TestApp, unique_code};
use serde_json::{Value, json};

/// Rasterizes the SVG and reads it back like a scanner would.
///
/// The renderer draws one `M{x} {y}h{w}v{h}H{x}V{y}` rectangle per dark run.
/// Parsing fails loudly if that format ever changes.
fn decode_qr(svg: &str) -> String {
    let attribute = |name: &str| {
        let start = svg.find(name).expect("missing SVG attribute") + name.len();
        &svg[start..start + svg[start..].find('"').expect("unterminated attribute")]
    };
    let size: usize = attribute(" width=\"").parse().expect("invalid width");

    let mut dark = vec![false; size * size];
    for rect in attribute(" d=\"").split('M').skip(1) {
        let numbers: Vec<usize> = rect
            .split(|c: char| !c.is_ascii_digit())
            .filter(|part| !part.is_empty())
            .map(|part| part.parse().expect("invalid path number"))
            .collect();
        let [x, y, width, height, ..] = numbers[..] else {
            panic!("unexpected path segment: {rect}");
        };
        for row in y..y + height {
            dark[row * size + x..row * size + x + width].fill(true);
        }
    }

    let mut image = rqrr::PreparedImage::prepare_from_greyscale(size, size, |x, y| {
        if dark[y * size + x] { 0 } else { 255 }
    });
    let grids = image.detect_grids();
    assert_eq!(grids.len(), 1, "expected exactly one QR code");
    grids[0].decode().expect("QR code is not readable").1
}

/// Follows the `qr_url` of a response, as a client would.
async fn scan(app: &TestApp, link: &Value) -> String {
    let path = link["qr_url"]
        .as_str()
        .expect("qr_url is not a string")
        .strip_prefix("http://localhost:8080")
        .expect("qr_url does not use the public base URL");
    let response = app.get(path).await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.header("content-type"), Some("image/svg+xml"));
    decode_qr(&response.text())
}

#[tokio::test]
async fn qr_encodes_the_short_url_of_an_alias() {
    let app = TestApp::spawn().await;
    let alias = unique_code("qr");
    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com/destination", "alias": alias }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);

    let content = scan(&app, &created.json()).await;
    assert_eq!(content, format!("http://localhost:8080/{alias}"));

    let detail = app.get(&format!("/api/links/{alias}")).await.json();
    assert_eq!(scan(&app, &detail).await, content);
}

#[tokio::test]
async fn qr_encodes_the_short_url_of_a_generated_code() {
    let app = TestApp::spawn().await;
    let created = app
        .post_json(
            "/api/links",
            &json!({ "url": "https://example.com/destination" }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    let link = created.json();

    let content = scan(&app, &link).await;
    assert_eq!(content, link["short_url"].as_str().unwrap());

    // Scanning leads to the redirect, so the click can be counted.
    let path = content.strip_prefix("http://localhost:8080").unwrap();
    let redirect = app.get(path).await;
    assert_eq!(redirect.status, StatusCode::FOUND);
    assert_eq!(
        redirect.header("location"),
        Some("https://example.com/destination")
    );
}
