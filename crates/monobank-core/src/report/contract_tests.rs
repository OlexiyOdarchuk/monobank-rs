//! Rust against go-monobank-sdk's golden snapshots (`testdata/undocumented/snapshots/`
//! of go-monobank-sdk #233, copied unchanged into `tests/fixtures/reports/`). The inputs
//! are the ones of Go's `report_test.go`: the same bodies full of personal data, the
//! same models (here as Rust types), the same headers. The expected payload, signature,
//! title, reason and link shape are Go's, never this code's own output.

use std::collections::{BTreeMap, HashMap};

use http::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::payload::{Behaviour, Env, Place, Seen, Sending, Via, What};
use super::probe::{Findings, Mismatch, probe};
use super::shape::{self, Shape};
use super::tree::Node;
use super::vocab::{Action, JsonType};

const GOLDENS: [(&str, &str); 7] = [
    // Go's sample of a `ccy` that is no code: the spec's type, whatever the SDK reads.
    (
        "unparsed-ccy",
        include_str!("../../tests/fixtures/reports/unparsed-ccy.json"),
    ),
    // Ours too: a time that came as a number (#457), so `got.type` is not `string`.
    (
        "unknown-value-integer",
        include_str!("../../tests/fixtures/reports/unknown-value-integer.json"),
    ),
    // Ours, for go-monobank-sdk to copy: a field that describes a person, so the
    // report says nothing of its value (#457). Written from the issue, not from this
    // code's output.
    (
        "unknown-value-hidden",
        include_str!("../../tests/fixtures/reports/unknown-value-hidden.json"),
    ),
    (
        "unknown-value",
        include_str!("../../tests/fixtures/reports/unknown-value.json"),
    ),
    (
        "new-field",
        include_str!("../../tests/fixtures/reports/new-field.json"),
    ),
    (
        "unparsed",
        include_str!("../../tests/fixtures/reports/unparsed.json"),
    ),
    (
        "unexpected-status",
        include_str!("../../tests/fixtures/reports/unexpected-status.json"),
    ),
];

crate::string_enum! {
    /// Go's test `accountType`.
    pub enum AccountType {
        /// Black.
        Black = "black",
        /// White.
        White = "white",
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct Account {
    id: String,
    #[serde(rename = "type")]
    kind: AccountType,
    balance: i64,
    currency_code: i64,
    iban: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct ClientInfo {
    client_id: String,
    name: String,
    accounts: Vec<Account>,
}

/// Go's string fields take `null` and may be missing; Rust's say so.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct StatementItem {
    id: String,
    time: i64,
    amount: i64,
    comment: Option<String>,
    #[serde(default)]
    counter_iban: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InvoiceRequest {
    amount: i64,
    ccy: i64,
    merchant_paym_info: PaymInfo,
    metadata: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct PaymInfo {
    reference: String,
    destination: String,
}

crate::string_enum! {
    #[no_report_value]
    /// The gender of monoID's answer.
    pub enum Gender {
        /// Man.
        Man = "man",
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct MonoId {
    client_id: String,
    f_name: String,
    l_name: String,
    gender: Gender,
    inn: String,
}

const MONO_ID_BODY: &str = r#"{"clientId":"kKGVoZuHWzqVoZuH","fName":"Петро","lName":"Петренко","gender":"IvanPetrenko","inn":"1234567890"}"#;

/// A time read leniently, as the providers API reads a grant's.
fn unreadable<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    let value = Value::deserialize(deserializer)?;
    crate::__private::note_unreadable(&value);
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct GrantsAnswer {
    grants: Vec<GrantAnswer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct GrantAnswer {
    request_id_mask: String,
    name: String,
    #[serde(deserialize_with = "unreadable")]
    granted_at: (),
}

const GRANTS_BODY: &str = r#"{"grants":[{"requestIdMask":"kKGVoZuHWzqVoZuH","name":"Петренко Іван","grantedAt":1801389600}]}"#;

/// Go's `clientInfoBody`.
const CLIENT_INFO_BODY: &str = concat!(
    r#"{"clientId":"kKGVoZuHWzqVoZuH","name":"Петренко Іван","webHookUrl":"https://example.com/hook","#,
    r#""accounts":[{"id":"acc1","type":"black","balance":987654321,"currencyCode":980,"iban":"UA213223130000026007233566001"},"#,
    r#"{"id":"acc2","type":"newCard","balance":4567890123,"currencyCode":980,"iban":"UA213223130000026007233566001","#,
    r#""maskedPan":["537541******1234"]}]}"#
);

const STATEMENT_BODY: &str = concat!(
    r#"[{"id":"kKGVoZuHWzqVoZuH","time":1554466347,"amount":"-100","comment":"leak-comment-7f3a","#,
    r#""counterIban":"UA213223130000026007233566001"},{"id":"x","time":1,"amount":5,"comment":null}]"#
);

const INVOICE_ERROR_BODY: &str = r#"{"errCode":"leak-comment-7f3a","errText":"Петренко Іван"}"#;

/// The values the inputs carry; none may reach a payload, a link or a warn.
const PRIVATE: [&str; 14] = [
    "1801389600",
    "kKGVoZuHWzqVoZuH",
    "Петренко",
    "example.com",
    "987654321",
    "4567890123",
    "UA213223130000026007233566001",
    "537541",
    "1554466347",
    "-100",
    "leak-comment-7f3a",
    "IvanPetrenko",
    "order-987654321",
    "webHookUrl",
];

fn go_env() -> Env {
    Env {
        sdk: "go-monobank-sdk 2.4.0".to_owned(),
        os: "linux",
        arch: "amd64",
        date: "2026-12-18".to_owned(),
    }
}

fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.append(
            HeaderName::from_static(name),
            HeaderValue::from_static(value),
        );
    }
    map
}

fn personal_headers() -> HeaderMap {
    headers(&[
        ("content-type", "application/json; charset=utf-8"),
        ("date", "Thu, 18 Dec 2026 10:00:00 GMT"),
        ("x-leak-comment-7f3a", "IvanPetrenko"),
    ])
}

fn invoice_request() -> InvoiceRequest {
    InvoiceRequest {
        amount: 4200,
        ccy: 980,
        merchant_paym_info: PaymInfo {
            reference: "order-987654321".to_owned(),
            destination: "Петренко Іван".to_owned(),
        },
        metadata: BTreeMap::from([(
            "IvanPetrenko".to_owned(),
            "UA213223130000026007233566001".to_owned(),
        )]),
    }
}

fn read<T: serde::de::DeserializeOwned>(body: &str) -> (Findings, Shape, bool) {
    let tree = Node::read(body.as_bytes()).unwrap();
    let found = probe::<T>(&tree, &[]);
    let (shape, cut) = shape::of_tree(&tree, &found.schema);
    (found, shape, cut)
}

fn get(route: &'static str) -> Place<'static> {
    Place::Request {
        method: "GET",
        route,
    }
}

/// A statement as acquiring reads it: its `ccy` tells the probe that the spec types it
/// as an integer.
#[derive(Deserialize)]
#[allow(dead_code, reason = "only decoded")]
struct CcyList {
    list: Vec<CcyRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct CcyRow {
    invoice_id: String,
    status: String,
    amount: i64,
    #[serde(deserialize_with = "text_ccy")]
    ccy: (),
}

fn text_ccy<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    let value = Value::deserialize(deserializer)?;
    if value.is_string() {
        crate::__private::note_not_integer(&value);
    }
    Ok(())
}

/// One report per kind, as Go's `snapshotReports` builds them.
fn reports() -> HashMap<&'static str, Behaviour> {
    let options = ["retry", "rate-limiter"];
    let personal_headers = personal_headers();
    let personal = |attempt: u32, route: &'static str| Seen {
        place: get(route),
        options: &options,
        attempt,
        query: &[],
        request_body: None,
        status: 200,
        headers: &personal_headers,
        answer: 0,
        via: &Via::DIRECT,
    };
    let mut out = HashMap::new();

    let (found, body, cut) = read::<ClientInfo>(CLIENT_INFO_BODY);
    let (path, value) = found.unknown.first().cloned().unwrap();
    out.insert(
        "unknown-value",
        Behaviour::new(
            go_env(),
            What::UnknownValue { path, value },
            Action::DecodedAsUnknown,
            &personal(1, "/personal/client-info"),
            Some(body.clone()),
            cut,
        ),
    );
    let (path, got) = found
        .new_fields
        .iter()
        .find(|(path, _)| path == "accounts[].?")
        .cloned()
        .unwrap();
    out.insert(
        "new-field",
        Behaviour::new(
            go_env(),
            What::NewField { path, got },
            Action::DecodedAsUnknown,
            &personal(1, "/personal/client-info"),
            Some(body),
            cut,
        ),
    );

    let (found, hidden_body, hidden_cut) = read::<MonoId>(MONO_ID_BODY);
    let (path, value) = found.unknown.first().cloned().unwrap();
    out.insert(
        "unknown-value-hidden",
        Behaviour::new(
            go_env(),
            What::UnknownValue { path, value },
            Action::DecodedAsUnknown,
            &personal(1, "/personal/client-info"),
            Some(hidden_body),
            hidden_cut,
        ),
    );

    let (found, body, cut) = read::<GrantsAnswer>(GRANTS_BODY);
    let (path, value) = found.unknown.first().cloned().unwrap();
    let got = found.unknown_types[&(path.clone(), value.clone())];
    out.insert(
        "unknown-value-integer",
        Behaviour::new(
            go_env(),
            What::UnknownValue { path, value },
            Action::DecodedAsUnknown,
            &personal(1, "/personal/corp/grants"),
            Some(body),
            cut,
        )
        .came_as(got)
        .without_value(),
    );

    let (found, body, cut) = read::<CcyList>(concat!(
        r#"{"list":[{"invoiceId":"a","status":"success","amount":1,"ccy":980},"#,
        r#"{"invoiceId":"b","status":"success","amount":2,"ccy":"zzz"}]}"#
    ));
    out.insert(
        "unparsed-ccy",
        Behaviour::new(
            go_env(),
            What::Unparsed(found.mismatch),
            Action::ReturnedDecodeError,
            &Seen {
                place: get("/api/merchant/statement"),
                options: &options,
                attempt: 1,
                query: &["from", "to"],
                request_body: None,
                status: 200,
                headers: &personal_headers,
                answer: 0,
                via: &Via::DIRECT,
            },
            Some(body),
            cut,
        ),
    );

    let (found, body, cut) = read::<Vec<StatementItem>>(STATEMENT_BODY);
    out.insert(
        "unparsed",
        Behaviour::new(
            go_env(),
            What::Unparsed(found.mismatch),
            Action::ReturnedDecodeError,
            &personal(2, "/personal/statement/{account}/{from}/{to}"),
            Some(body),
            cut,
        ),
    );

    // Go's options here are `http-client` and `logger`; Rust has no `logger` option, so
    // only `http-client` is given (options are not in the signature or the link).
    let invoice_headers = headers(&[
        ("content-type", "application/json"),
        ("x-request-id", "kKGVoZuHWzqVoZuH"),
    ]);
    let request_body = shape::of_value(&invoice_request()).unwrap();
    let tree = Node::read(INVOICE_ERROR_BODY.as_bytes()).unwrap();
    let (body, cut) = shape::of_tree(&tree, &HashMap::new());
    out.insert(
        "unexpected-status",
        Behaviour::new(
            go_env(),
            What::UnexpectedStatus(tree.json_type()),
            Action::ReturnedApiError,
            &Seen {
                place: Place::Request {
                    method: "POST",
                    route: "/api/merchant/invoice/create",
                },
                options: &["http-client"],
                attempt: 1,
                query: &["IvanPetrenko"],
                request_body: Some(&request_body),
                status: 409,
                headers: &invoice_headers,
                answer: 0,
                via: &Via::DIRECT,
            },
            Some(body),
            cut,
        ),
    );
    out
}

fn golden(kind: &str) -> Value {
    let (_, text) = GOLDENS.iter().find(|(k, _)| *k == kind).unwrap();
    serde_json::from_str(text).unwrap()
}

/// The link's fields, decoded.
fn link_fields(url: &str) -> HashMap<String, String> {
    url::Url::parse(url)
        .unwrap()
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

#[test]
fn every_kind_gives_go_s_payload_and_signature() {
    for (kind, report) in reports() {
        let snapshot = golden(kind);
        let mut expected = snapshot["payload"].clone();
        if kind == "unexpected-status" {
            expected["options"] = serde_json::json!(["http-client"]);
        }
        let payload: Value = serde_json::from_str(report.payload()).unwrap();
        assert_eq!(payload, expected, "{kind}");
        assert_eq!(
            report.signature(),
            snapshot["signature"].as_str().unwrap(),
            "{kind}"
        );
    }
}

#[test]
fn the_payload_is_compact_json_in_the_shared_field_order() {
    let reports = reports();
    let payload = reports["unknown-value"].payload();
    assert!(payload.starts_with(concat!(
        r#"{"v":1,"sdk":"go-monobank-sdk 2.4.0","platform":{"os":"linux","arch":"amd64"},"#,
        r#""date":"2026-12-18","kind":"unknown-value","where":"GET /personal/client-info","#,
        r#""options":["rate-limiter","retry"],"request":{"client":"personal","query":[],"#,
        r#""body":null,"attempt":1},"webhook":null,"response":{"status":200,"#,
        r#""contentType":"application/json","headers":["Content-Type","Date"],"#,
        r#""otherHeaders":1,"rateLimitHeaders":false,"retryAfter":false,"body":"#
    )));
    assert!(payload.ends_with(concat!(
        r#","bodyCut":false},"expected":{"enum":true,"path":"accounts[].type","type":"string"},"#,
        r#""got":{"class":"camelCase","length":7,"type":"string"},"action":"decoded-as-unknown"}"#
    )));
}

#[test]
fn the_signature_is_the_hash_of_the_agreed_text() {
    // Go's `TestSignature`.
    use sha2::{Digest as _, Sha256};
    let text = concat!(
        r#"v1|unknown-value|GET /personal/client-info|{"enum":true,"path":"accounts[].type","type":"string"}|"#,
        r#"{"class":"camelCase","length":7,"type":"string"}|decoded-as-unknown"#
    );
    let hex: String = Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let reports = reports();
    assert_eq!(reports["unknown-value"].signature(), hex);
    assert_ne!(hex, reports["new-field"].signature());

    // What changes between processes and builds stays out of it.
    let other = Env {
        sdk: "monobank-rs 1.2.3".to_owned(),
        os: "macos",
        arch: "aarch64",
        date: "2027-01-02".to_owned(),
    };
    let server = headers(&[("server", "x")]);
    let (found, body, cut) =
        read::<ClientInfo>(r#"{"accounts":[{"type":"newCard","extra":{"a":[1,2]}}]}"#);
    let (path, value) = found.unknown.first().cloned().unwrap();
    let report = Behaviour::new(
        other,
        What::UnknownValue { path, value },
        Action::DecodedAsUnknown,
        &Seen {
            place: get("/personal/client-info"),
            options: &["timeout"],
            attempt: 3,
            query: &[],
            request_body: None,
            status: 200,
            headers: &server,
            answer: 0,
            via: &Via::DIRECT,
        },
        Some(body),
        cut,
    );
    assert_eq!(report.signature(), hex);
}

#[test]
fn the_link_fills_the_form_as_go_s_does() {
    for (kind, report) in reports() {
        let snapshot = golden(kind);
        let issue = &snapshot["issue"];
        let url = report.issue_url();
        let fields = link_fields(&url);
        assert!(url.len() <= super::MAX_ISSUE_URL);
        assert!(url.starts_with(
            "https://github.com/OlexiyOdarchuk/monobank-rs/issues/new?template=undocumented.yml&"
        ));
        for name in ["template", "title", "kind", "where", "reason", "shape"] {
            assert_eq!(fields[name], issue[name].as_str().unwrap(), "{kind} {name}");
        }
        assert_eq!(fields["sdk"], "go-monobank-sdk 2.4.0");
        assert_eq!(fields["platform"], "linux amd64");
    }
}

/// `text` with the query of every link in it decoded and added, so a value cannot hide
/// in percent-encoding (the warn holds the link too).
fn decoded(text: &str) -> String {
    let mut out = text.to_owned();
    for word in text.split_whitespace() {
        if let Ok(url) = url::Url::parse(word.trim_end_matches(['.', ')']))
            && word.starts_with("https://")
        {
            for (k, v) in url.query_pairs() {
                out.extend(["\n", &*k, "=", &*v]);
            }
        }
    }
    out
}

#[test]
fn no_value_reaches_a_payload_a_link_or_a_warn() {
    for (kind, report) in reports() {
        for text in [
            report.payload().to_owned(),
            report.issue_url(),
            report.warn(Sending::Off),
        ] {
            let text = decoded(&text);
            for private in PRIVATE {
                assert!(!text.contains(private), "{kind}: {private} in {text}");
            }
        }
        // The local link may show the unknown value `newCard`, a plain word; the
        // payload never does.
        assert!(!report.payload().contains("newCard"), "{kind}");
    }
}

#[test]
fn the_warn_has_the_link_and_the_hint() {
    let reports = reports();
    let report = &reports["unknown-value"];
    let off = report.warn(Sending::Off);
    assert!(off.contains(&report.reason()));
    assert!(off.contains(&report.issue_url()));
    assert!(off.contains("nothing has been sent"));
    assert!(off.contains("Turn on the `autoreport` feature"));
    assert!(off.contains(super::payload::README));
    let on = report.warn(Sending::On);
    // The limits may stop the sending, so the line promises nothing (the words of
    // go-monobank-sdk).
    assert!(on.ends_with(&format!(
        "\nThe `autoreport` feature is on, so the SDK may send this report, within its \
         limits (names and types only, no values), see {}.",
        super::payload::README
    )));
    assert!(!on.contains("nothing has been sent"));
    // On, but held back: the warn says why, and that nothing went out.
    let held = report.warn(Sending::Held("a debug build"));
    assert!(
        held.contains("The `autoreport` feature is on, but this report is not sent: a debug build")
    );
    assert!(held.contains("nothing has been sent"));
    assert!(held.contains(&report.issue_url()));
}

#[cfg(feature = "autoreport")]
fn release(mut report: Behaviour) -> Behaviour {
    report.env = Env {
        sdk: "monobank-rs 1.0.0".to_owned(),
        os: "linux",
        arch: "x86_64",
        date: "2026-12-18".to_owned(),
    };
    report
}

/// The maintainer's decisions of 2026-12-23: nothing is sent from a debug build, from a
/// process cargo started (`cargo test --release`, `cargo run --release`: it sets
/// `CARGO` and `CARGO_MANIFEST_DIR`), or from a client whose base URL is overridden
/// (tests and mock servers), besides the version rules; and, as a custom HTTP client
/// may hold a proxy the SDK cannot see, nothing from one either.
#[cfg(feature = "autoreport")]
#[test]
fn reports_are_held_back_from_tests_and_builds_that_are_no_release() {
    use super::send::{Build, held};
    let shipped = Build {
        debug: false,
        under_cargo: false,
    };
    let debug = Build {
        debug: true,
        under_cargo: false,
    };
    let cargo = Build {
        debug: false,
        under_cargo: true,
    };
    for (kind, report) in reports() {
        let mut report = release(report);
        assert_eq!(held(&report, shipped), None, "{kind}");
        assert_eq!(held(&report, debug), Some("a debug build"), "{kind}");
        assert_eq!(
            held(&report, cargo),
            Some("the process was started by cargo"),
            "{kind}"
        );
        // A receiver with no client of its own, under `cargo test --release`.
        report.via = Via::DIRECT;
        assert_eq!(
            held(&report, cargo),
            Some("the process was started by cargo"),
            "{kind}"
        );
        for (options, why) in [
            (
                &["retry", "base-url"][..],
                "the client's base URL is overridden",
            ),
            (
                &["insecure-base-url"][..],
                "the client's base URL is overridden",
            ),
            (
                &["http-client"][..],
                "the client's HTTP client is adjusted by the app",
            ),
        ] {
            report.via = Via::of(options, None, false);
            assert_eq!(held(&report, shipped), Some(why), "{kind} {options:?}");
        }
        // A receiver whose secret the application gives: held for that, unless its
        // client says more.
        let app = "the receiver's secret comes from the application, so the event may not \
                   be the bank's";
        report.via = Via::DIRECT.with_key_of_the_app();
        assert_eq!(held(&report, shipped), Some(app), "{kind}");
        report.via = Via::of(&["base-url"], None, false).with_key_of_the_app();
        assert_eq!(
            held(&report, shipped),
            Some("the client's base URL is overridden"),
            "{kind}"
        );
        report.via = Via::of(&["proxy", "retry", "timeout"], None, false);
        assert_eq!(held(&report, shipped), None, "{kind}");
        for version in ["monobank-rs 0.0.0", "monobank-rs 1.0.0-rc.1"] {
            report.env.sdk = version.to_owned();
            assert_eq!(
                held(&report, shipped),
                Some("not a release version"),
                "{kind}"
            );
            // The version decides first.
            assert_eq!(
                held(&report, debug),
                Some("not a release version"),
                "{kind}"
            );
        }
    }
}

fn client_info_seen(headers: &HeaderMap) -> Seen<'_> {
    Seen {
        place: get("/personal/client-info"),
        options: &[],
        attempt: 1,
        query: &[],
        request_body: None,
        status: 200,
        headers,
        answer: 0,
        via: &Via::DIRECT,
    }
}

#[test]
fn an_unknown_value_sends_its_class_and_length_only() {
    let personal_headers = personal_headers();
    let seen = client_info_seen(&personal_headers);
    let unknown = |value: &str| {
        Behaviour::new(
            go_env(),
            What::UnknownValue {
                path: "accounts[].type".to_owned(),
                value: value.to_owned(),
            },
            Action::DecodedAsUnknown,
            &seen,
            None,
            false,
        )
    };
    let base = unknown("newCard");
    for (value, class, length, shown) in [
        ("ї".repeat(3), "other", 3, "?"),
        ("ї".repeat(65), "other", 64, "?"),
        (
            "UA213223130000026007233566001".to_owned(),
            "UPPERCASE",
            29,
            "?",
        ),
        ("NEW_CARD".to_owned(), "SCREAMING_SNAKE_CASE", 8, "NEW_CARD"),
    ] {
        let report = unknown(&value);
        let payload: Value = serde_json::from_str(report.payload()).unwrap();
        assert_eq!(
            payload["got"],
            serde_json::json!({"class": class, "length": length, "type": "string"})
        );
        assert!(!report.payload().contains(&value));
        assert_eq!(report.value, shown);
        assert_ne!(report.signature(), base.signature());
        let link = link_fields(&report.issue_url());
        assert!(link["shape"].contains(&format!(r#""value":"{shown}""#)));
    }
}

#[test]
fn a_webhook_report_has_no_request_and_no_status() {
    let delivery = headers(&[("content-type", "application/json"), ("x-sign", "PRIVATE")]);
    let body =
        r#"{"type":"StatementItem","data":{"account":"PRIVATE","statementItem":{"amount":1.5}}}"#;
    let tree = Node::read(body.as_bytes()).unwrap();
    let (shape, cut) = shape::of_tree(&tree, &HashMap::new());
    let report = Behaviour::new(
        go_env(),
        What::Unparsed(Some(Mismatch {
            path: "data.statementItem.amount".to_owned(),
            expected: JsonType::INTEGER,
            got: JsonType::NUMBER,
            is_enum: false,
            in_map: false,
            missing: false,
            hidden: false,
        })),
        Action::Answered200ToOnUnparsed,
        &Seen {
            place: Place::Webhook("webhook:statement"),
            options: &[],
            attempt: 1,
            query: &[],
            request_body: None,
            status: 0,
            headers: &delivery,
            answer: 200,
            via: &Via::DIRECT,
        },
        Some(shape),
        cut,
    );
    let payload: Value = serde_json::from_str(report.payload()).unwrap();
    assert_eq!(payload["request"], Value::Null);
    assert_eq!(
        payload["webhook"],
        serde_json::json!({"signature":"valid","answer":200})
    );
    assert_eq!(payload["response"]["status"], Value::Null);
    assert_eq!(payload["response"]["otherHeaders"], 1);
    assert_eq!(
        report.reason(),
        "webhook:statement delivered an event, and data.statementItem.amount was a number \
         where the SDK expects an integer; answered 200 and passed the event to OnUnparsed."
    );
    assert_eq!(
        report.title(),
        "Undocumented behaviour: unparsed webhook:statement (data.statementItem.amount)"
    );
    let shape = &link_fields(&report.issue_url())["shape"];
    assert!(shape.starts_with("{\n  \"webhook\": {\"signature\":\"valid\",\"answer\":200},\n"));
    assert!(!report.payload().contains("PRIVATE"));
}

#[test]
fn counts_are_clamped_and_names_sorted() {
    let mut map = HeaderMap::new();
    for at in 0..20 {
        map.append(
            HeaderName::from_bytes(format!("x-other-{at}").as_bytes()).unwrap(),
            HeaderValue::from_static("v"),
        );
    }
    let report = Behaviour::new(
        go_env(),
        What::UnexpectedStatus(JsonType::OBJECT),
        Action::ReturnedApiError,
        &Seen {
            place: get("/personal/client-info"),
            options: &["retry", "rate-limiter", "retry", "not-an-option"],
            attempt: 300,
            query: &["to", "from", "PRIVATE"],
            request_body: None,
            status: 409,
            headers: &map,
            answer: 0,
            via: &Via::DIRECT,
        },
        None,
        false,
    );
    let payload: Value = serde_json::from_str(report.payload()).unwrap();
    assert_eq!(payload["request"]["attempt"], 100);
    assert_eq!(
        payload["options"],
        serde_json::json!(["rate-limiter", "retry"])
    );
    assert_eq!(
        payload["request"]["query"],
        serde_json::json!(["from", "to"])
    );
    assert_eq!(payload["response"]["otherHeaders"], 20);
    assert_eq!(payload["response"]["contentType"], "other");
}

#[test]
fn an_unlisted_route_is_warned_about_but_never_sent() {
    let empty = HeaderMap::new();
    let mut seen = client_info_seen(&empty);
    seen.place = get("/personal/PRIVATE");
    seen.status = 409;
    let env = Env {
        sdk: "monobank-rs 1.0.0".to_owned(),
        ..Env::current()
    };
    let report = Behaviour::new(
        env,
        What::UnexpectedStatus(JsonType::OBJECT),
        Action::ReturnedApiError,
        &seen,
        None,
        false,
    );
    assert_eq!(report.place, "endpoint:unlisted");
    assert!(
        report
            .reason()
            .starts_with("An endpoint the SDK does not list answered 409")
    );
    assert_eq!(super::validate::check(&report), Err("where"));
}

#[test]
fn only_reports_inside_the_vocabulary_may_be_sent() {
    let reports = reports();
    // Go's environment is not Rust's: the SDK's name fails first.
    assert_eq!(
        super::validate::check(&reports["unknown-value"]),
        Err("sdk")
    );
    for (kind, mut report) in reports {
        report.env = Env {
            sdk: "monobank-rs 1.0.0".to_owned(),
            os: "linux",
            arch: "x86_64",
            date: "2026-12-18".to_owned(),
        };
        assert_eq!(super::validate::check(&report), Ok(()), "{kind}");
        report.env.sdk = "monobank-rs 1.0.0-rc.1".to_owned();
        assert_eq!(super::validate::check(&report), Err("sdk"), "{kind}");
        // The workspace's version between releases: a build from git, as Go's "(devel)".
        report.env.sdk = "monobank-rs 0.0.0".to_owned();
        assert_eq!(super::validate::check(&report), Err("sdk"), "{kind}");
    }
}

#[test]
fn a_field_that_describes_a_person_has_nothing_of_its_value_in_a_report() {
    let empty = HeaderMap::new();
    let report = |path: &str| {
        let env = Env {
            sdk: "monobank-rs 1.0.0".to_owned(),
            os: "linux",
            arch: "x86_64",
            ..go_env()
        };
        Behaviour::new(
            env,
            What::UnknownValue {
                path: path.to_owned(),
                value: "newCard".to_owned(),
            },
            Action::DecodedAsUnknown,
            &client_info_seen(&empty),
            None,
            false,
        )
    };
    for path in [
        "gender",
        "documentType",
        "accounts[].gender",
        "accounts.documentType",
        "gender[]",
    ] {
        let report = report(path);
        let payload: Value = serde_json::from_str(report.payload()).unwrap();
        assert_eq!(
            payload["got"],
            serde_json::json!({"type":"string"}),
            "{path}"
        );
        let link = link_fields(&report.issue_url());
        assert!(
            link["shape"].ends_with("\n  \"got\": {\"type\":\"string\"}\n}"),
            "{path}: {}",
            link["shape"]
        );
        let warn = decoded(&report.warn(Sending::Off));
        for told in ["newCard", "camelCase", "characters"] {
            assert!(!warn.contains(told), "{path}: {told} in {warn}");
        }
        assert_eq!(super::validate::check(&report), Ok(()), "{path}");
    }
    // The sender's check holds back such a field with a class and a length, and any other
    // field without them.
    let mut told = report("type");
    told.path = "gender".to_owned();
    assert_eq!(super::validate::check(&told), Err("got"));
    let mut untold = report("gender");
    untold.path = "type".to_owned();
    assert_eq!(super::validate::check(&untold), Err("got"));
    // Any other field, a name that only ends alike included, keeps the class and length.
    for path in [
        "type",
        "genderKind",
        "accounts.transgender",
        "genderKind.type",
    ] {
        let report = report(path);
        let payload: Value = serde_json::from_str(report.payload()).unwrap();
        assert_eq!(
            payload["got"],
            serde_json::json!({"class":"camelCase","length":7,"type":"string"}),
            "{path}"
        );
    }
}

/// A hidden field always shows as a string.
mod hidden_fields {
    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only decoded")]
    struct Person {
        gender: Gender,
        #[serde(default)]
        document_type: Vec<Gender>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only decoded")]
    struct People {
        #[serde(default)]
        people: Vec<Person>,
        #[serde(default)]
        by_id: HashMap<String, Person>,
    }

    /// Reads any `gender`, as a model that keeps the raw value would.
    #[derive(Deserialize)]
    #[allow(dead_code, reason = "only decoded")]
    struct Raw {
        gender: Value,
        kind: AccountType,
    }

    /// A model that knows neither hidden field.
    #[derive(Deserialize)]
    #[allow(dead_code, reason = "only decoded")]
    struct Other {
        id: String,
    }

    /// The JSON values a hidden field may come as, `null` among them.
    const CAME: [&str; 5] = ["17", r#"{"zip":17}"#, "[17]", "true", "null"];

    fn report(what: What, shape: Shape) -> Behaviour {
        let empty = HeaderMap::new();
        Behaviour::new(
            go_env(),
            what,
            Action::ReturnedDecodeError,
            &client_info_seen(&empty),
            Some(shape),
            false,
        )
    }

    /// Nothing the link, the warn or the payload say names another type than a string.
    fn only_strings(report: &Behaviour, told: &[&str]) {
        let link = link_fields(&report.issue_url());
        let shape = &link["shape"];
        let warn = decoded(&report.warn(Sending::Off));
        for word in told {
            for text in [report.payload(), shape, &warn] {
                assert!(!text.contains(word), "{word} in {text}");
            }
        }
    }

    fn payload(report: &Behaviour) -> Value {
        serde_json::from_str(report.payload()).unwrap()
    }

    const TYPES: [&str; 3] = ["integer", "boolean", "zip"];

    #[test]
    fn a_hidden_field_that_does_not_decode_is_a_string() {
        for came in CAME {
            for (body, path, shape) in [
                (
                    format!(r#"{{"people":[{{"gender":{came}}}]}}"#),
                    "people[].gender",
                    serde_json::json!({"people":[{"gender":"string"}]}),
                ),
                (
                    format!(r#"{{"byId":{{"k":{{"gender":{came}}}}}}}"#),
                    "byId",
                    serde_json::json!({"byId":{"?":{"gender":"string"}}}),
                ),
            ] {
                let (found, tree, _) = read::<People>(&body);
                let report = report(What::Unparsed(found.mismatch), tree);
                let payload = payload(&report);
                assert_eq!(
                    payload["got"],
                    serde_json::json!({"type":"string"}),
                    "{body}"
                );
                assert_eq!(payload["expected"]["path"], path, "{body}");
                assert_eq!(payload["response"]["body"], shape, "{body}");
                only_strings(&report, &TYPES[..2]);
                let place = match path {
                    "byId" => "a value in byId",
                    path => path,
                };
                let told = format!(", and {place} was a value, which the SDK could not read;");
                assert!(report.reason().contains(&told), "{}", report.reason());
            }
        }
    }

    #[test]
    fn a_hidden_field_beside_the_one_that_failed_is_a_string() {
        for came in CAME {
            // `gender` reads `came` as `documentType`'s element does not fit.
            let body = format!(r#"{{"gender":{came},"kind":17}}"#);
            let (found, tree, _) = read::<Raw>(&body);
            let report = report(What::Unparsed(found.mismatch), tree);
            assert_eq!(
                payload(&report)["response"]["body"],
                serde_json::json!({"gender":"string","kind":"integer"}),
                "{body}"
            );
        }
    }

    #[test]
    fn a_hidden_field_the_model_lacks_is_a_new_string() {
        // A `null` is no new field, hidden or not.
        for came in CAME.into_iter().filter(|came| *came != "null") {
            for name in ["gender", "documentType"] {
                let body = format!(r#"{{"id":"x","{name}":{came}}}"#);
                let (found, tree, _) = read::<Other>(&body);
                let (path, got) = found.new_fields.first().cloned().unwrap();
                let report = report(What::NewField { path, got }, tree);
                let payload = payload(&report);
                assert_eq!(
                    payload["got"],
                    serde_json::json!({"type":"string"}),
                    "{body}"
                );
                assert_eq!(
                    payload["response"]["body"],
                    serde_json::json!({"id":"string","?":"string"}),
                    "{body}"
                );
                only_strings(&report, &TYPES);
            }
        }
    }

    #[test]
    fn a_hidden_field_of_an_error_body_is_a_string() {
        for came in CAME {
            let body = format!(r#"{{"gender":{came},"a":[{{"documentType":{came}}}]}}"#);
            let tree = Node::read(body.as_bytes()).unwrap();
            let (shape, _) = shape::of_tree(&tree, &HashMap::new());
            let written = shape.to_json();
            // Without a model every key is `?`, so the two share one place.
            assert!(
                !written.contains("integer") && !written.contains("boolean"),
                "{written}"
            );
            assert!(!written.contains("null"), "{written}");
        }
        let tree = Node::read(br#"{"gender":{"zip":17}}"#).unwrap();
        let (shape, _) = shape::of_tree(&tree, &HashMap::new());
        assert_eq!(shape.to_json(), r#"{"?":"string"}"#);
    }

    /// Nothing about what is inside a hidden field is told, however deep or however the
    /// field is named: by the model or by a map's key.
    #[test]
    fn what_is_inside_a_hidden_field_is_hidden_too() {
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct Inside {
            #[serde(rename = "type")]
            kind: AccountType,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        #[allow(dead_code, reason = "only decoded")]
        struct Deep {
            #[serde(default)]
            document_type: Vec<Inside>,
            #[serde(default)]
            fields: HashMap<String, AccountType>,
            #[serde(default)]
            metadata: HashMap<String, Inside>,
        }
        for (body, path) in [
            (r#"{"documentType":[{"type":"zip"}]}"#, "documentType[]"),
            (r#"{"fields":{"gender":"zip"}}"#, "fields.gender"),
            (r#"{"fields":{"Gender":"zip"}}"#, "fields.gender"),
            (
                r#"{"metadata":{"gender":{"type":"zip"}}}"#,
                "metadata.gender",
            ),
        ] {
            let (found, tree, _) = read::<Deep>(body);
            let (at, value) = found.unknown.first().cloned().unwrap();
            assert_eq!(at, path, "{body}");
            let told = report(What::UnknownValue { path: at, value }, tree);
            assert_eq!(
                payload(&told)["got"],
                serde_json::json!({"type":"string"}),
                "{body}"
            );
            only_strings(&told, &["zip", "lowercase"]);
        }
        for body in [
            r#"{"documentType":[{"type":17}]}"#,
            r#"{"fields":{"gender":17}}"#,
            r#"{"metadata":{"documentType":{"type":17}}}"#,
        ] {
            let (found, tree, _) = read::<Deep>(body);
            let told = report(What::Unparsed(found.mismatch), tree);
            assert_eq!(
                payload(&told)["got"],
                serde_json::json!({"type":"string"}),
                "{body}"
            );
            assert!(told.is_hidden(), "{body}");
            only_strings(&told, &["integer"]);
        }
        // What does not fit inside a hidden field is told as the field itself: its own
        // type in the model, and no path past it.
        for (body, path, expected) in [
            (r#"{"documentType":[{"type":17}]}"#, "documentType", "array"),
            (r#"{"documentType":[17]}"#, "documentType", "array"),
            (r#"{"documentType":17}"#, "documentType", "array"),
        ] {
            let (found, _, _) = read::<Deep>(body);
            let mismatch = found.mismatch.unwrap();
            assert_eq!(mismatch.path, path, "{body}");
            assert_eq!(mismatch.expected.name(), expected, "{body}");
            assert_eq!(mismatch.got, JsonType::STRING, "{body}");
            assert!(!mismatch.missing, "{body}");
        }
    }

    /// A hidden name in any letter case.
    #[test]
    fn a_hidden_name_is_known_in_any_letter_case() {
        for path in ["Gender", "list[].DOCUMENTTYPE[]", "a.documenttype.b"] {
            assert!(crate::report::vocab::describes_a_person(path), "{path}");
        }
        let tree = Node::read(br#"{"GENDER":17,"DocumentType":{"zip":1}}"#).unwrap();
        let (shape, _) = shape::of_tree(&tree, &HashMap::new());
        assert_eq!(shape.to_json(), r#"{"?":"string"}"#);
    }

    #[test]
    fn a_hidden_value_stays_a_string_when_told_what_it_came_as() {
        let what = What::UnknownValue {
            path: "gender".to_owned(),
            value: "17".to_owned(),
        };
        let report = report(what, Shape::default()).came_as(JsonType::INTEGER);
        assert_eq!(
            payload(&report)["got"],
            serde_json::json!({"type":"string"})
        );
    }

    #[test]
    fn a_new_field_inside_a_hidden_field_is_not_told_of() {
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct Inside {
            id: String,
        }
        #[derive(Deserialize)]
        #[allow(dead_code, reason = "only decoded")]
        struct Outer {
            gender: Inside,
        }
        let (found, _, _) = read::<Outer>(r#"{"gender":{"id":"x","amount":17}}"#);
        assert!(found.new_fields.is_empty(), "{:?}", found.new_fields);
    }

    /// The check before sending, so that a fault in building a report sends nothing.
    #[test]
    fn a_report_that_shows_more_than_a_string_may_not_be_sent() {
        let releasable = |path: &str| {
            let what = What::UnknownValue {
                path: path.to_owned(),
                value: "x".to_owned(),
            };
            let empty = HeaderMap::new();
            let seen = client_info_seen(&empty);
            let action = Action::DecodedAsUnknown;
            let mut report = Behaviour::new(go_env(), what, action, &seen, None, false);
            report.env = Env {
                sdk: "monobank-rs 1.0.0".to_owned(),
                os: "linux",
                arch: "x86_64",
                date: "2026-12-18".to_owned(),
            };
            report.response_body = None;
            report
        };
        let check = |report: &Behaviour| crate::report::validate::check(report);
        let wrong = [
            serde_json::json!("integer"),
            serde_json::json!("null"),
            serde_json::json!("string|null"),
            serde_json::json!({}),
            serde_json::json!({"type":"string"}),
            serde_json::json!(["string"]),
        ];
        for value in &wrong {
            for body in [
                serde_json::json!({ "gender": value }),
                serde_json::json!({"accounts":[{"type":"string","documentType":value}]}),
                serde_json::json!({"accounts":{"?":{"gender":value}}}),
            ] {
                let mut report = releasable("accounts[].type");
                report.response_body = Some(Shape::described(&body));
                assert_eq!(check(&report), Err("response"), "{body}");
                let mut report = releasable("accounts[].type");
                report.request_body = Some(Shape::described(&body));
                assert_eq!(check(&report), Err("request"), "{body}");
            }
        }
        let fine = serde_json::json!({"accounts":[{"gender":"string","documentType":"string"}]});
        let mut report = releasable("accounts[].type");
        report.response_body = Some(Shape::described(&fine));
        report.request_body = Some(Shape::described(&fine));
        assert_eq!(check(&report), Ok(()));
    }

    #[test]
    fn a_hidden_field_that_came_as_another_type_may_not_be_sent() {
        // The paths are replaced by ones of the vocabulary.
        for (body, field) in [
            (r#"{"people":[{"gender":17}]}"#, "accounts[].gender"),
            // The path stops at the map; the report still knows the field.
            (r#"{"byId":{"k":{"gender":17}}}"#, "accounts"),
        ] {
            let (found, _, _) = read::<People>(body);
            let mut report = report(What::Unparsed(found.mismatch), Shape::default());
            report.env = Env {
                sdk: "monobank-rs 1.0.0".to_owned(),
                os: "linux",
                arch: "x86_64",
                date: "2026-12-18".to_owned(),
            };
            report.response_body = None;
            report.request_body = None;
            field.clone_into(&mut report.path);
            report.expected = JsonType::STRING;
            assert_eq!(crate::report::validate::check(&report), Ok(()), "{field}");
            report.got = JsonType::INTEGER;
            assert_eq!(
                crate::report::validate::check(&report),
                Err("got"),
                "{field}"
            );
        }
    }

    #[test]
    fn a_hidden_field_of_a_request_is_a_string() {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Request {
            gender: Option<i64>,
            document_type: Vec<i64>,
            extra: Value,
        }
        for gender in [Some(17), None] {
            let request = Request {
                gender,
                document_type: vec![17],
                extra: serde_json::json!({"gender":{"zip":true}}),
            };
            assert_eq!(
                shape::of_value(&request).unwrap().to_json(),
                r#"{"gender":"string","documentType":"string","extra":{"?":"string"}}"#
            );
        }
    }
}
