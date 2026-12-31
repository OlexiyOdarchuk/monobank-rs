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

use monobank_corporate::{AccessEnd, AuthStatus, Error, RequestId};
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
async fn an_unreadable_access_end_is_reported_without_its_text() {
    let reports = Reports::default();
    let _guard = tracing::subscriber::set_default(reports.clone());
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/personal/auth/request",
        200,
        r#"{"validUntil":"soonish"}"#,
    )
    .await;

    let status = client
        .access_status(&RequestId::new("request"))
        .await
        .unwrap();

    let AuthStatus::Granted(grant) = status else {
        panic!("{status:?}");
    };
    assert_eq!(grant.valid_until, AccessEnd::Unknown("soonish".to_owned()));
    let seen = reports.0.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "{seen:#?}");
    assert!(seen[0].contains("GET /personal/auth/request"), "{seen:?}");
    assert!(seen[0].contains("validUntil"), "{seen:?}");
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
