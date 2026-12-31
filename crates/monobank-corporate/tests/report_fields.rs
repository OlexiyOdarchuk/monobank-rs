//! The report of an optional field of another form. Its own test binary: the process looks
//! for new fields in the answers of `client_info` once, which `report_logs.rs` waits for.

#![cfg(feature = "autoreport")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

#[path = "support/reports.rs"]
mod reports;
mod support;

use monobank_corporate::RequestId;
use reports::Reports;
use support::{mount, setup};

/// An optional field of another form reads as missing, and the report says which one and
/// the JSON type it came as: nothing of the value, not even its length.
#[tokio::test]
async fn an_optional_field_of_another_form_is_reported_by_name_and_type() {
    let account = |field: &str| {
        format!(r#"{{"clientId":"c","accounts":[{{"id":"a","currencyCode":980,{field}}}]}}"#)
    };
    for (body, place, kind, value) in [
        (
            r#"{"clientId":"c","name":80671234567}"#.to_owned(),
            "name",
            "integer",
            "80671234567",
        ),
        (
            account(r#""iban":["UA213"]"#),
            "accounts[].iban",
            "array",
            "UA213",
        ),
        (
            account(r#""balance":"77123""#),
            "accounts[].balance",
            "string",
            "77123",
        ),
        (
            r#"{"clientId":"c","accounts":[{"id":"a","currencyCode":1000}]}"#.to_owned(),
            "accounts[].currencyCode",
            "integer",
            "1000",
        ),
        (
            r#"{"clientId":"c","managedClients":[{"clientId":"m","tin":[3141592653]}]}"#.to_owned(),
            "managedClients[].tin",
            "array",
            "3141592653",
        ),
        (
            r#"{"clientId":"c","permissions":["psf"]}"#.to_owned(),
            "permissions",
            "array",
            "psf",
        ),
    ] {
        let reports = Reports::default();
        let _guard = tracing::subscriber::set_default(reports.clone());
        let (server, client) = setup().await;
        mount(&server, "GET", "/personal/client-info", 200, &body).await;
        client
            .client_info(&RequestId::new("request"))
            .await
            .unwrap();
        let seen = reports.0.lock().unwrap().clone();

        assert_eq!(seen.len(), 1, "{body} {seen:#?}");
        assert!(seen[0].contains(place), "{seen:?}");
        let got = format!("%22got%22%3A%20%7B%22type%22%3A%22{kind}%22");
        assert!(seen[0].contains(&got), "{got} {seen:?}");
        assert!(!seen[0].contains(value), "{seen:?}");
    }
}

/// A blank currency says as little as a missing one.
#[tokio::test]
async fn a_blank_currency_is_not_reported() {
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let (server, client) = setup().await;
    let body = r#"{"clientId":"c","accounts":[{"id":"a","currencyCode":""}]}"#;
    mount(&server, "GET", "/personal/client-info", 200, body).await;
    let info = client
        .client_info(&RequestId::new("request"))
        .await
        .unwrap();
    assert_eq!(info.accounts[0].currency_code, None);
    let seen = reports.0.lock().unwrap().clone();
    assert!(seen.is_empty(), "{seen:?}");
}
