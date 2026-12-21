mod common;

use axum::http::StatusCode;
use common::TestApp;

#[tokio::test]
async fn reports_capabilities_without_authentication() {
    let app = TestApp::spawn().await;

    let response = app.get("/api/capabilities").await;

    assert_eq!(response.status, StatusCode::OK);
    let body = response.json();
    assert_eq!(body["public_base_url"], "http://localhost:8080");

    // Implemented and covered by tests.
    for flag in [
        "password_login",
        "link_create",
        "alias",
        "expiry_date",
        "soft_delete",
        "stats_daily",
        "list_query",
        "dynamic_qr",
        "link_name",
        "link_status",
        "scan_limit",
    ] {
        assert_eq!(body["features"][flag], true, "{flag} should be supported");
    }

    // Planned, not implemented yet.
    for flag in [
        "rich_analytics",
        "public_stats",
        "tags",
        "csv_import",
        "smart_routing",
        "abuse_reporting",
    ] {
        assert_eq!(
            body["features"][flag], false,
            "{flag} must not be advertised"
        );
    }

    // OAuth is unconfigured in tests, so the flag is computed as false.
    assert_eq!(body["features"]["google_login"], false);

    assert_eq!(body["limits"]["url_max_length"], 2048);
    assert_eq!(body["limits"]["alias_min_length"], 3);
    assert_eq!(body["limits"]["alias_max_length"], 32);
    assert_eq!(body["limits"]["name_max_length"], 100);
    assert_eq!(body["limits"]["max_scans_max"], 1_000_000_000);
    assert_eq!(body["limits"]["stats_default_days"], 7);
    assert_eq!(body["limits"]["stats_max_days"], 90);
    assert_eq!(body["limits"]["list_default_limit"], 20);
    assert_eq!(body["limits"]["list_max_limit"], 100);
    assert_eq!(body["limits"]["search_max_length"], 200);
}
