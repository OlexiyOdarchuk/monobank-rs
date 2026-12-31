//! Reports of undocumented behaviour from the providers API: `client_info` and
//! `mono_id` share `GET /personal/client-info`, and an access end can be unreadable. The
//! warns name the endpoint and nothing of the body, and nothing is sent (a debug build
//! with a changed base URL).
//!
//! Its own test binary: the process warns once about each behaviour, and the subscriber
//! is installed for this thread only.

#![cfg(feature = "autoreport")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::fmt::{self, Write as _};
use std::sync::{Arc, Mutex};

use monobank_corporate::{Error, RequestId};
use support::{mount, setup};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};

/// Every field the spec documents for the two answers, one `{extra}` to report.
fn answer(extra: &str) -> String {
    format!(
        r#"{{"clientId":"c","name":"Мазепа Іван","permissions":"psd","isAdult":true,
        "accounts":[],"jars":[],"managedClients":[],"webHookUrl":"",
        "addressOfBirth":"a","addressOfRegistration":"a","birthDay":"2000-01-01",
        "documentType":"passport","email":"e","fName":"f","lName":"l","mName":"m",
        "gender":"man","inn":"1234567890","passportNumber":"1","passportSeries":"a",
        "phoneNumber":"1","somethingNew":{extra}}}"#
    )
}

#[derive(Clone, Default)]
struct Reports(Arc<Mutex<Vec<String>>>);

struct Line(String);

impl Visit for Line {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let _ = write!(self.0, " {}={value:?}", field.name());
    }
}

impl Subscriber for Reports {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }

    fn record(&self, _: &Id, _: &Record<'_>) {}

    fn record_follows_from(&self, _: &Id, _: &Id) {}

    fn event(&self, event: &Event<'_>) {
        if event.metadata().target() == "monobank::report" {
            let mut line = Line(String::new());
            event.record(&mut line);
            self.0.lock().unwrap().push(line.0);
        }
    }

    fn enter(&self, _: &Id) {}

    fn exit(&self, _: &Id) {}
}

#[tokio::test]
async fn client_info_and_mono_id_are_each_checked_without_each_others_fields() {
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let id = RequestId::new("request");

    // A new field of another type in each answer, so that the two reports differ.
    for _ in 0..2 {
        let (server, client) = setup().await;
        mount(&server, "GET", "/personal/client-info", 200, &answer("1")).await;
        client.client_info(&id).await.unwrap();
        let (server, client) = setup().await;
        mount(&server, "GET", "/personal/client-info", 200, &answer("{}")).await;
        client.mono_id(&id).await.unwrap();
    }

    let seen = reports.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:#?}");
    for report in &seen {
        assert!(report.contains("GET /personal/client-info"), "{report}");
        assert!(!report.contains("Мазепа"), "{report}");
        assert!(!report.contains("somethingNew"), "{report}");
        // Every documented field above that one of the models does not read is a
        // string, a boolean or an array: none of them is the new one.
        for documented in ["a string", "a boolean", "an array"] {
            assert!(
                !report.contains(&format!("holding {documented}")),
                "{report}"
            );
        }
    }
}

#[tokio::test]
async fn a_status_with_an_unreadable_end_is_reported_without_its_text() {
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/auth/request",
        200,
        r#"{"validUntil":"soonish","prolongStatus":"waitDecision"}"#,
    )
    .await;

    let status = client.access_status(&RequestId::new("request")).await;

    assert!(matches!(status, Err(Error::Decode(_))), "{status:?}");
    let seen = reports.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:#?}");
    assert!(seen[0].contains("GET /personal/auth/request"), "{seen:?}");
    assert!(!seen[0].contains("soonish"), "{seen:?}");
}

/// The unreadable end must not mark the field read after it as an enum: the report of
/// that field would then have a second signature for the same change at the bank.
#[tokio::test]
async fn an_unreadable_access_end_leaves_the_next_field_as_it_is() {
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/corp/grants",
        200,
        r#"{"grants":[{"expiresAt":"soonish","requestIdMask":5}]}"#,
    )
    .await;

    let err = client.grants(None, None).await.unwrap_err();

    assert!(matches!(err, Error::Decode(_)), "{err:?}");
    let seen = reports.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:#?}");
    assert!(seen[0].contains("grants[].requestIdMask"), "{seen:?}");
    assert!(!seen[0].contains("enum"), "{seen:?}");
}

/// The warns of reading one page of grants, or a client's info.
async fn warns_of(path: &str, body: &str) -> Vec<String> {
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let (server, client) = setup().await;
    mount(&server, "GET", path, 200, body).await;
    if path == "/personal/corp/grants" {
        client.grants(None, None).await.unwrap();
    } else {
        client
            .client_info(&RequestId::new("request"))
            .await
            .unwrap();
    }
    reports.0.lock().unwrap().clone()
}

#[tokio::test]
async fn an_unreadable_grant_date_is_reported_without_its_text() {
    let seen = warns_of(
        "/personal/corp/grants",
        r#"{"grants":[{"requestIdMask":"a","grantedAt":"yesterday"},{"requestIdMask":"b","grantedAt":null},{"requestIdMask":"c"}]}"#,
    )
    .await;

    assert_eq!(seen.len(), 1, "{seen:#?}");
    assert!(seen[0].contains("grants[].grantedAt"), "{seen:?}");
    assert!(!seen[0].contains("yesterday"), "{seen:?}");
}

/// The start of the link's `got` for a number: `"got": {"type":"integer"`.
const NUMBER: &str = "%22got%22%3A%20%7B%22type%22%3A%22integer%22";

#[tokio::test]
async fn a_number_for_a_time_is_reported_as_a_number() {
    for (path, body) in [
        (
            "/personal/corp/grants",
            r#"{"grants":[{"requestIdMask":"a","expiresAt":1801389600}]}"#,
        ),
        (
            "/personal/corp/grants",
            r#"{"grants":[{"requestIdMask":"a","grantedAt":1801389601}]}"#,
        ),
    ] {
        let seen = warns_of(path, body).await;

        assert_eq!(seen.len(), 1, "{seen:#?}");
        assert!(seen[0].contains(NUMBER), "{seen:?}");
        assert!(!seen[0].contains("18013896"), "{seen:?}");
    }
}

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
        let seen = warns_of("/personal/client-info", &body).await;

        assert_eq!(seen.len(), 1, "{body} {seen:#?}");
        assert!(seen[0].contains(place), "{seen:?}");
        let got = format!("%22got%22%3A%20%7B%22type%22%3A%22{kind}%22");
        assert!(seen[0].contains(&got), "{got} {seen:?}");
        assert!(!seen[0].contains(value), "{seen:?}");
    }
}
