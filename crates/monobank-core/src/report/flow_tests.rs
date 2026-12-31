//! Reports as calls make them: the transport against a mock server, with bodies full of
//! personal data. The process remembers every signature it warned about, and the tests
//! run in one process, so each test uses a value or a route of its own.

use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::payload::{Behaviour, Place, Seen, Sending, Via};
use super::state::NOTICED;
use crate::{Answer, ApiRequest, Call, Error, NoAuth, StatusCode, Transport};

crate::string_enum! {
    /// An account type.
    pub enum AccountType {
        /// Black.
        Black = "black",
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct Account {
    id: String,
    #[serde(rename = "type")]
    kind: AccountType,
    balance: i64,
    iban: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(dead_code, reason = "only decoded")]
struct ClientInfo {
    client_id: String,
    name: String,
    accounts: Vec<Account>,
}

/// Values that must never reach a report.
const PRIVATE: [&str; 6] = [
    "kKGVoZuHWzqVoZuH",
    "Петренко",
    "UA213223130000026007233566001",
    "987654321",
    "leak-comment-7f3a",
    "4149",
];

fn client_info(account_type: &str, balance: &str) -> String {
    format!(
        r#"{{"clientId":"kKGVoZuHWzqVoZuH","name":"Петренко Іван","UA213223130000026007233566001":"leak-comment-7f3a",
        "accounts":[{{"id":"acc-4149","type":"{account_type}","balance":{balance},"iban":"UA213223130000026007233566001",
        "maskedPan":["537541******4149"]}}]}}"#
    )
}

async fn server(route: &str, status: u16, body: &str, content_type: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(
            ResponseTemplate::new(status)
                .insert_header("content-type", content_type)
                .insert_header("x-private-4149", "leak-comment-7f3a")
                .set_body_string(body),
        )
        .mount(&server)
        .await;
    server
}

fn transport(server: &MockServer) -> Transport {
    Transport::builder("https://api.monobank.ua")
        .base_url(server.uri())
        .retry(crate::RetryPolicy::none())
        .build()
        .unwrap()
}

/// The reports noticed for `place` and `kind`, checked to hold no private value.
fn noticed(place: &str, kind: &str) -> Vec<Behaviour> {
    let reports: Vec<Behaviour> = NOTICED
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.place == place && r.kind.as_str() == kind)
        .cloned()
        .collect();
    for report in &reports {
        let link: String = url::Url::parse(&report.issue_url())
            .unwrap()
            .query_pairs()
            .map(|(k, v)| format!("{k}={v}\n"))
            .collect();
        for text in [report.payload(), &link, &report.warn(Sending::Off)] {
            for private in PRIVATE {
                assert!(!text.contains(private), "{private} in {text}");
            }
        }
    }
    reports
}

fn payload(report: &Behaviour) -> Value {
    serde_json::from_str(report.payload()).unwrap()
}

#[tokio::test]
async fn an_unknown_value_is_reported_and_the_call_succeeds() {
    let route = "/personal/client-info";
    let server = server(
        route,
        200,
        &client_info("platinumCard", "987654321"),
        "application/json",
    )
    .await;
    let answer = transport(&server)
        .execute::<ClientInfo>(ApiRequest::get(route), &NoAuth)
        .await
        .unwrap();
    assert_eq!(
        answer.body.accounts[0].kind,
        AccountType::Unknown("platinumCard".to_owned())
    );
    let reports = noticed("GET /personal/client-info", "unknown-value");
    let report = reports
        .iter()
        .find(|r| r.value == "platinumCard")
        .expect("a report");
    let payload = payload(report);
    assert_eq!(payload["expected"]["path"], "accounts[].type");
    assert_eq!(payload["got"]["class"], "camelCase");
    assert_eq!(payload["got"]["length"], 12);
    assert_eq!(payload["request"]["client"], "personal");
    assert_eq!(payload["options"], serde_json::json!(["base-url", "retry"]));
    assert_eq!(
        payload["response"]["body"],
        serde_json::json!({"clientId":"string","name":"string","accounts":[
            {"id":"string","type":"string","balance":"integer","iban":"string","?":["string"]}],
            "?":"string"})
    );
    assert!(!report.payload().contains("platinumCard"));
}

crate::string_enum! {
    #[no_report_value]
    /// An enum whose unknown values are reported without the value.
    pub enum Quiet {
        /// Known.
        Known = "known",
    }
}

#[tokio::test]
async fn an_enum_can_be_reported_without_its_value() {
    #[derive(Debug, Deserialize)]
    struct Model {
        gender: Quiet,
    }
    // Its own route: new fields are looked for once per route in the process.
    let route = "/api/merchant/wallet";
    let server = server(route, 200, r#"{"gender":"quietword"}"#, "application/json").await;
    let answer = transport(&server)
        .execute::<Model>(ApiRequest::get(route), &NoAuth)
        .await
        .unwrap();
    // The caller still gets it.
    assert_eq!(answer.body.gender, Quiet::Unknown("quietword".to_owned()));
    let reports = noticed("GET /api/merchant/wallet", "unknown-value");
    let report = reports
        .iter()
        .find(|r| payload(r)["expected"]["path"] == "gender")
        .expect("a report");
    for text in [
        report.payload(),
        &report.issue_url(),
        &report.warn(Sending::Off),
    ] {
        assert!(!text.contains("quietword"), "{text}");
    }
}

/// An answer the bank documents for another call is no news about the bank.
#[tokio::test]
async fn an_answer_without_the_calls_data_is_not_reported() {
    #[derive(Debug, Deserialize)]
    #[allow(dead_code, reason = "only decoded")]
    struct Model {
        kind: Option<AccountType>,
    }
    let route = "/personal/corp/grants";
    let server = server(route, 200, r#"{"kind":"missingword"}"#, "application/json").await;
    let call = Call::<Model>::json(ApiRequest::get(route))
        .and_then::<()>(|_| Err(Error::MissingData("the data")));
    let error = transport(&server)
        .execute_call(call, &NoAuth)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::MissingData(_)), "{error:?}");
    assert!(noticed("GET /personal/corp/grants", "unknown-value").is_empty());
}

/// A call that decodes its answers itself (`Call::new_at`, as corporate's access
/// status: 200 is the model, an expected 401 an error text) reports what the model
/// does not read once it names the model, and checks no other status against it.
#[tokio::test]
async fn a_call_with_its_own_parse_step_reports_on_its_model() {
    use crate::{Answer, Call, StatusCode};

    fn call(route: &'static str) -> Call<Option<ClientInfo>> {
        let request = ApiRequest::get(route).expect(&[StatusCode::OK, StatusCode::UNAUTHORIZED]);
        Call::new_at(request, |answer: &Answer<'_>, _| {
            if answer.status() == StatusCode::OK {
                Ok(Some(serde_json::from_slice(answer.body()).unwrap()))
            } else {
                Ok(None)
            }
        })
        .with_model_on::<ClientInfo>(StatusCode::OK)
    }

    let route = "/personal/auth/request";
    let mock = server(
        route,
        200,
        &client_info("goldCard", "1"),
        "application/json",
    )
    .await;
    let info = transport(&mock)
        .execute_call(call(route), &NoAuth)
        .await
        .unwrap();
    assert_eq!(
        info.unwrap().accounts[0].kind,
        AccountType::Unknown("goldCard".to_owned())
    );
    let reports = noticed("GET /personal/auth/request", "unknown-value");
    assert!(reports.iter().any(|r| r.value == "goldCard"), "{reports:?}");

    // A 401 is not the model: nothing about it is checked against it.
    let route = "/personal/corp/settings";
    let mock = server(
        route,
        401,
        r#"{"errorDescription":"X-Request-Id unauthorized","goldCard":1}"#,
        "application/json",
    )
    .await;
    let none = transport(&mock)
        .execute_call(call(route), &NoAuth)
        .await
        .unwrap();
    assert!(none.is_none());
    let place = "GET /personal/corp/settings";
    assert!(noticed(place, "unparsed").is_empty());
    assert!(noticed(place, "new-field").is_empty());
}

#[tokio::test]
async fn a_body_that_does_not_decode_is_reported_with_the_decode_error() {
    // Statement is a different route from the other tests: its signatures are its own.
    let route = "/personal/statement/{account}/{from}/{to}";
    let filled = "/personal/statement/acc-4149/1/2";
    let server = server(
        filled,
        200,
        &format!("[{}]", client_info("black", "1.5")),
        "application/json",
    )
    .await;
    let request = ApiRequest::get(route)
        .param("account", "acc-4149")
        .param("from", "1")
        .param("to", "2");
    let error = transport(&server)
        .execute::<Vec<ClientInfo>>(request, &NoAuth)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Decode(_)), "{error:?}");
    let reports = noticed("GET /personal/statement/{account}/{from}/{to}", "unparsed");
    let report = reports.first().expect("a report");
    let payload = payload(report);
    assert_eq!(
        payload["expected"],
        serde_json::json!({"path":"[].accounts[].balance","type":"integer"})
    );
    assert_eq!(payload["got"], serde_json::json!({"type":"number"}));
    assert_eq!(payload["action"], "returned-decode-error");
    assert_eq!(
        report.reason(),
        "GET /personal/statement/{account}/{from}/{to} answered 200, and [].accounts[].balance \
         was a number where the SDK expects an integer; returned a decode error."
    );
}

#[tokio::test]
async fn an_unlisted_status_is_reported_and_excluded_ones_are_not() {
    // `GET /api/merchant/invoice/status` documents 200, 400, 403, 404, 405, 429, 500.
    let route = "/api/merchant/invoice/status";
    let place = "GET /api/merchant/invoice/status";
    let body = r#"{"PRIVATE":"leak-comment-7f3a","errCode":4149}"#;
    for (status, body, content_type) in [
        (401, body, "application/json"),
        (403, body, "application/json"),
        (429, body, "application/json"),
        (502, body, "application/json"),
        (409, "<html>Петренко</html>", "text/html"),
        (409, "", "application/json"),
        // Listed, in a known format (`errCode`).
        (400, body, "application/json"),
    ] {
        let server = server(route, status, body, content_type).await;
        let error = transport(&server)
            .execute::<Value>(ApiRequest::get(route), &NoAuth)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::Api(_)), "{error:?}");
        assert!(noticed(place, "unexpected-status").is_empty(), "{status}");
    }
    let server = server(route, 409, body, "application/json").await;
    let _ = transport(&server)
        .execute::<Value>(ApiRequest::get(route), &NoAuth)
        .await;
    let reports = noticed(place, "unexpected-status");
    assert_eq!(reports.len(), 1);
    let payload = payload(&reports[0]);
    assert_eq!(payload["response"]["status"], 409);
    assert_eq!(
        payload["response"]["body"],
        serde_json::json!({"?":"integer|string"})
    );
    assert_eq!(payload["got"], serde_json::json!({"type":"object"}));
    assert_eq!(payload["request"]["client"], "acquiring");
}

#[tokio::test]
async fn a_listed_status_in_an_unknown_format_is_reported() {
    let route = "/api/merchant/invoice/receipt";
    let place = "GET /api/merchant/invoice/receipt";
    let server = server(
        route,
        400,
        r#"{"PRIVATE":["leak-comment-7f3a"]}"#,
        "application/json",
    )
    .await;
    let _ = transport(&server)
        .execute::<Value>(ApiRequest::get(route), &NoAuth)
        .await;
    let reports = noticed(place, "unexpected-status");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(
        payload(&reports[0])["response"]["body"],
        serde_json::json!({"?":["string"]})
    );
}

/// A route whose spec names no 4xx at all answers a mistake in the request with a 400
/// (#457): only that status in a known error format is expected there.
#[tokio::test]
async fn a_400_in_a_known_format_is_expected_where_no_4xx_is_listed() {
    let known = r#"{"errCode":4149}"#;
    let get = async |route: &'static str, filled: &str, status, body: &str| {
        let server = server(filled, status, body, "application/json").await;
        let request = match route.contains('{') {
            true => ApiRequest::get(route).param("accountId", "x"),
            false => ApiRequest::get(route),
        };
        let error = transport(&server).execute::<Value>(request, &NoAuth).await;
        assert!(matches!(error, Err(Error::Api(_))), "{error:?}");
        noticed(&format!("GET {route}"), "unexpected-status")
    };
    // `GET /bank/sync` documents 200 alone.
    assert!(get("/bank/sync", "/bank/sync", 400, known).await.is_empty());
    let another = get("/bank/sync", "/bank/sync", 409, known).await;
    assert_eq!(another.len(), 1, "{another:?}");
    assert_eq!(payload(&another[0])["response"]["status"], 409);
    // In no known format, a 400 is reported as before.
    let route = "/v2/accounts/{accountId}/transactions";
    let filled = "/v2/accounts/x/transactions";
    let unknown = get(route, filled, 400, r#"{"other":["x"]}"#).await;
    assert_eq!(unknown.len(), 1, "{unknown:?}");
    assert_eq!(payload(&unknown[0])["response"]["status"], 400);
    // `GET /bank/currency` documents a 4xx (429), but not 400: nothing changes there.
    let listed = get("/bank/currency", "/bank/currency", 400, known).await;
    assert_eq!(listed.len(), 1, "{listed:?}");
}

/// A time the decoder could not read says which JSON type it came as (#457), and
/// nothing of its text, however short.
#[tokio::test]
async fn an_unreadable_value_is_reported_with_the_type_it_came_as() {
    /// Stands for a time field of an API crate's lenient decoder.
    #[derive(serde::Deserialize)]
    #[serde(transparent)]
    struct Lenient(#[serde(deserialize_with = "lenient")] ());
    fn lenient<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
        let value = Value::deserialize(deserializer)?;
        crate::__private::note_unreadable(&value);
        Ok(())
    }
    #[derive(serde::Deserialize)]
    struct Model {
        #[serde(rename = "date")]
        _date: Vec<Lenient>,
    }

    let route = "/api/merchant/pubkey";
    let body = r#"{"date":[17,true,1.5,[41],{"id":"x41"}]}"#;
    let server = server(route, 200, body, "application/json").await;
    // Twice: one answer reports at most four new values.
    for _ in 0..2 {
        transport(&server)
            .execute::<Model>(ApiRequest::get(route), &NoAuth)
            .await
            .unwrap();
    }
    let reports = noticed("GET /api/merchant/pubkey", "unknown-value");
    let types: Vec<Value> = reports
        .iter()
        .map(|report| payload(report)["got"]["type"].clone())
        .collect();
    assert_eq!(types, ["integer", "boolean", "number", "array", "object"]);
    for report in &reports {
        let link = url::Url::parse(&report.issue_url()).unwrap();
        let shape = link
            .query_pairs()
            .find(|(name, _)| name == "shape")
            .unwrap()
            .1;
        let got = shape.lines().find(|line| line.contains("\"got\"")).unwrap();
        assert!(got.ends_with(r#""value":"?"}"#), "{got}");
        let warn = report.warn(Sending::Off);
        assert!(warn.contains("date[] was a value, which the SDK"), "{warn}");
    }
}

/// Only the docs portal documents the subscriptions; its statuses count as the spec's.
#[tokio::test]
async fn a_route_of_the_portal_reports_only_an_unlisted_status() {
    let route = "/api/merchant/subscription/list";
    let place = "GET /api/merchant/subscription/list";
    for (status, expected) in [(405, 0), (409, 1)] {
        let server = server(route, status, r#"{"errCode":4149}"#, "application/json").await;
        let error = transport(&server)
            .execute::<Value>(ApiRequest::get(route), &NoAuth)
            .await;
        assert!(matches!(error, Err(Error::Api(_))), "{error:?}");
        let reports = noticed(place, "unexpected-status");
        assert_eq!(reports.len(), expected, "{status}: {reports:?}");
    }
}

#[tokio::test]
async fn a_404_on_a_path_with_an_id_is_not_reported() {
    let route = "/personal/statement/{account}/{from}/{to}";
    let filled = "/personal/statement/x/3/4";
    let server = server(filled, 404, r#"{"other":"x"}"#, "application/json").await;
    let request = ApiRequest::get(route)
        .param("account", "x")
        .param("from", "3")
        .param("to", "4");
    let _ = transport(&server).execute::<Value>(request, &NoAuth).await;
    let place = "GET /personal/statement/{account}/{from}/{to}";
    assert!(noticed(place, "unexpected-status").is_empty());
}

#[tokio::test]
async fn new_fields_are_looked_for_only_with_autoreport_and_once_per_endpoint() {
    let route = "/personal/client-info";
    let body = client_info("black", "1");
    let server = server(route, 200, &body, "application/json").await;
    let transport = transport(&server);
    for _ in 0..2 {
        transport
            .execute::<ClientInfo>(ApiRequest::get(route), &NoAuth)
            .await
            .unwrap();
    }
    let reports = noticed("GET /personal/client-info", "new-field");
    if cfg!(feature = "autoreport") {
        let paths: HashMap<String, Value> = reports
            .iter()
            .map(|r| {
                let p = payload(r);
                (
                    p["expected"]["path"].as_str().unwrap().to_owned(),
                    p["got"].clone(),
                )
            })
            .collect();
        assert_eq!(paths["?"], serde_json::json!({"type":"string"}));
        assert_eq!(paths["accounts[].?"], serde_json::json!({"type":"array"}));
        assert_eq!(reports.len(), 2);
    } else {
        assert!(reports.is_empty());
    }
}

#[test]
fn a_signed_webhook_body_that_does_not_decode_is_reported_with_the_answer() {
    let mut headers = http::HeaderMap::new();
    headers.insert("x-sign", "c2lnbmVkLTQxNDk=".parse().unwrap());
    let body = client_info("black", r#""987654321""#);
    super::webhook::<ClientInfo>(
        "webhook:acquiring",
        &Via::DIRECT,
        &headers,
        body.as_bytes(),
        400,
        Some(super::Action::Answered400),
        false,
    );
    let reports = noticed("webhook:acquiring", "unparsed");
    assert_eq!(reports.len(), 1);
    let payload = payload(&reports[0]);
    assert_eq!(payload["request"], Value::Null);
    assert_eq!(
        payload["webhook"],
        serde_json::json!({"signature":"valid","answer":400})
    );
    assert_eq!(payload["response"]["status"], Value::Null);
    assert_eq!(
        payload["expected"],
        serde_json::json!({"path":"accounts[].balance","type":"integer"})
    );
    assert_eq!(payload["got"], serde_json::json!({"type":"string"}));
    assert_eq!(payload["action"], "answered-400");
}

#[test]
fn an_unknown_webhook_type_stays_out_of_the_payload_and_may_show_in_the_link() {
    let headers = http::HeaderMap::new();
    let body = r#"{"type":"PetrenkoTransfer","data":{"account":"UA213223130000026007233566001"}}"#;
    super::webhook_unknown_type(
        "webhook:installment",
        &Via::DIRECT,
        &headers,
        body.as_bytes(),
        "type",
        "PetrenkoTransfer",
    );
    let reports = noticed("webhook:installment", "unknown-value");
    assert_eq!(reports.len(), 1);
    let payload = payload(&reports[0]);
    assert_eq!(
        payload["expected"],
        serde_json::json!({"enum":true,"path":"type","type":"string"})
    );
    assert_eq!(
        payload["got"],
        serde_json::json!({"class":"PascalCase","length":16,"type":"string"})
    );
    assert_eq!(payload["action"], "answered-200-to-OnUnknownType");
    // The payload never holds the value; the local link may, as a short plain word
    // (#127, 2026-12-18), for the developer to read before submitting.
    assert!(!reports[0].payload().contains("Petrenko"));
    assert!(reports[0].warn(Sending::Off).contains("PetrenkoTransfer"));
}

crate::string_enum! {
    /// An enum with no value the tests below send.
    pub enum Shade {
        /// Black.
        Black = "black",
    }
}

#[derive(serde::Deserialize)]
struct Shades {
    #[serde(rename = "type")]
    _kinds: Vec<Shade>,
}

/// The values the warns about `place` name, in the order they were reported.
async fn shades(route: &'static str, body: &str, place: &str) -> Vec<String> {
    let server = server(route, 200, body, "application/json").await;
    transport(&server)
        .execute::<Shades>(ApiRequest::get(route), &NoAuth)
        .await
        .unwrap();
    noticed(place, "unknown-value")
        .iter()
        .map(|report| {
            let link = url::Url::parse(&report.issue_url()).unwrap();
            let shape = link
                .query_pairs()
                .find(|(name, _)| name == "shape")
                .unwrap()
                .1;
            let value = shape.rsplit_once(r#""value":""#).unwrap().1;
            value.split_once('"').unwrap().0.to_owned()
        })
        .collect()
}

/// The bank documents empty fields (monoID's, for one), so an empty string is no news,
/// and neither is one of white space only.
#[tokio::test]
async fn an_empty_enum_value_is_not_reported() {
    let route = "/api/merchant/submerchant/list";
    let place = "GET /api/merchant/submerchant/list";
    let seen = shades(route, r#"{"type":["",""]}"#, place).await;
    assert!(seen.is_empty(), "{seen:?}");
    let seen = shades(route, r#"{"type":[""," ","\t \n","\u00a0"]}"#, place).await;
    assert!(seen.is_empty(), "{seen:?}");

    super::webhook_unknown_type(
        "webhook:business",
        &Via::DIRECT,
        &http::HeaderMap::new(),
        br#"{"type":" "}"#,
        "type",
        " ",
    );
    super::webhook_unknown_type(
        "webhook:business",
        &Via::DIRECT,
        &http::HeaderMap::new(),
        br#"{"type":""}"#,
        "type",
        "",
    );
    let empty = noticed("webhook:business", "unknown-value")
        .iter()
        .filter(|report| payload(report)["got"]["length"].as_u64() <= Some(1))
        .count();
    assert_eq!(empty, 0);
}

/// At most four per answer, not counting those already reported: the rest of an answer
/// that stays the same are heard of the next times.
#[tokio::test]
async fn at_most_four_new_unknown_values_are_reported_per_answer() {
    let route = "/api/merchant/statement";
    let place = "GET /api/merchant/statement";
    let body = r#"{"type":["one","two","three","four","five","six","seven","eight","nine"]}"#;
    let first = ["one", "two", "three", "four"];
    assert_eq!(shades(route, body, place).await, first);
    let second = shades(route, body, place).await;
    assert_eq!(second[4..], ["five", "six", "seven", "eight"]);
    let third = shades(route, body, place).await;
    assert_eq!(third[8..], ["nine"]);
    assert_eq!(shades(route, body, place).await.len(), 9);
}

/// A behaviour already reported costs no shape and no text again.
#[tokio::test]
async fn a_known_behaviour_is_not_built_again() {
    #[derive(serde::Deserialize)]
    struct Model {
        #[serde(rename = "type")]
        _kind: Shade,
    }
    #[derive(serde::Deserialize)]
    struct Unfit {
        #[serde(rename = "amount")]
        _amount: i64,
    }
    let built = || (super::shape::built(), super::payload::rendered());
    let unknown = server(
        "/api/merchant/qr/details",
        200,
        r#"{"type":"blue"}"#,
        "application/json",
    )
    .await;
    let unfit = server(
        "/api/merchant/employee/list",
        200,
        r#"{"amount":"x"}"#,
        "application/json",
    )
    .await;
    let unlisted = server(
        "/api/merchant/split-receiver/list",
        409,
        r#"{"errCode":1}"#,
        "application/json",
    )
    .await;
    let calls = async || {
        let _ = transport(&unknown)
            .execute::<Model>(ApiRequest::get("/api/merchant/qr/details"), &NoAuth)
            .await;
        let _ = transport(&unfit)
            .execute::<Unfit>(ApiRequest::get("/api/merchant/employee/list"), &NoAuth)
            .await;
        let _ = transport(&unlisted)
            .execute::<Value>(
                ApiRequest::get("/api/merchant/split-receiver/list"),
                &NoAuth,
            )
            .await;
    };

    let before = built();
    calls().await;
    let first = built();
    assert!(
        first.0 > before.0 && first.1 > before.1,
        "{before:?} {first:?}"
    );
    calls().await;
    assert_eq!(built(), first);
}

/// A decode error that names no place is read for once a minute: reading a large body
/// for it again each time costs more than it tells.
#[tokio::test]
async fn a_body_without_a_place_is_not_read_for_every_answer() {
    #[derive(serde::Deserialize)]
    struct Model {
        #[serde(rename = "amount")]
        _amount: i64,
    }
    let route = "/api/merchant/wallet";
    let server = server(route, 200, "not json", "application/json").await;
    let call = async || {
        let _ = transport(&server)
            .execute::<Model>(ApiRequest::get(route), &NoAuth)
            .await;
    };
    let before = super::tree::reads();
    call().await;
    assert_eq!(super::tree::reads(), before + 1);
    call().await;
    assert_eq!(super::tree::reads(), before + 1);
}

/// So is valid JSON in which the probe finds nothing that does not fit.
#[test]
fn a_body_in_which_no_field_is_found_is_not_read_for_every_delivery() {
    #[derive(serde::Deserialize)]
    struct Model {
        #[serde(rename = "amount")]
        _amount: i64,
    }
    let call = || {
        super::webhook::<Model>(
            "webhook:installment",
            &Via::DIRECT,
            &http::HeaderMap::new(),
            br#"{"amount":1}"#,
            400,
            Some(super::Action::Answered400),
            false,
        );
    };
    let before = super::tree::reads();
    call();
    call();
    assert_eq!(super::tree::reads(), before + 1);
}

/// Those already reported do not count towards the four, so what one answer costs is
/// bounded by how many of its values are looked at.
#[test]
fn only_the_first_unknown_values_of_an_answer_are_looked_at() {
    // Words a report may show, so that each value is a report of its own.
    let word = |at: u8| {
        format!(
            "q{}{}",
            char::from(b'a' + at / 26),
            char::from(b'a' + at % 26)
        )
    };
    let values: Vec<String> = (0..=255)
        .map(word)
        .chain(["zzz", "zzy"].map(str::to_owned))
        .collect();
    let body = serde_json::json!({ "type": values }).to_string();
    for _ in 0..80 {
        super::webhook::<Shades>(
            "webhook:acquiring",
            &Via::DIRECT,
            &http::HeaderMap::new(),
            body.as_bytes(),
            200,
            None,
            true,
        );
    }
    let reports = noticed("webhook:acquiring", "unknown-value");
    assert_eq!(reports.len(), 256);
}

/// A body that ends in the middle of a value is the network's doing, not the bank's.
#[test]
fn a_body_that_breaks_off_gives_no_report() {
    #[derive(serde::Deserialize)]
    struct Model {
        #[serde(rename = "amount")]
        _amount: i64,
    }
    let call = |body: &[u8]| {
        super::webhook::<Model>(
            "webhook:corporate",
            &Via::DIRECT,
            &http::HeaderMap::new(),
            body,
            400,
            Some(super::Action::Answered400),
            false,
        );
    };
    for body in [
        &br#"{"amount":"#[..],
        br#"{"amount":1"#,
        br#"[{"a":"b"#,
        b"  {",
        br#""abc"#,
    ] {
        call(body);
    }
    assert!(noticed("webhook:corporate", "unparsed").is_empty());
    // A whole body that is no JSON is the bank's.
    call(b"<html></html>");
    assert_eq!(noticed("webhook:corporate", "unparsed").len(), 1);
}

/// The key of "already seen" is the report's own, so another field that does not decode
/// is heard of too.
#[tokio::test]
async fn each_field_that_does_not_decode_is_reported() {
    #[derive(serde::Deserialize)]
    struct Two {
        #[serde(rename = "amount")]
        _amount: i64,
        #[serde(rename = "ccy")]
        _ccy: i64,
    }
    let route = "/api/merchant/subscription/status";
    for body in [r#"{"amount":"x","ccy":1}"#, r#"{"amount":1,"ccy":"x"}"#] {
        let server = server(route, 200, body, "application/json").await;
        let _ = transport(&server)
            .execute::<Two>(ApiRequest::get(route), &NoAuth)
            .await;
    }
    let reports = noticed("GET /api/merchant/subscription/status", "unparsed");
    assert_eq!(reports.len(), 2, "{reports:?}");
}

/// `Call::map_with_headers` makes a value of the model and the answer's headers, so the
/// call's type is not the model: the reports still check the model, also after `map`.
#[tokio::test]
async fn a_call_mapped_with_the_headers_reports_on_its_model() {
    use crate::Call;

    fn call() -> Call<(ClientInfo, Option<String>)> {
        Call::<ClientInfo>::json(ApiRequest::get("/personal/client-info")).map_with_headers(
            |info, headers| {
                let note = headers.get_str("x-private-4149").map(str::to_owned);
                (info, note)
            },
        )
    }

    let route = "/personal/client-info";
    let place = "GET /personal/client-info";
    let mock = server(
        route,
        200,
        &client_info("withHeadersCard", "1"),
        "application/json",
    )
    .await;
    let (_, note) = transport(&mock)
        .execute_call(call(), &NoAuth)
        .await
        .unwrap();
    assert_eq!(note.as_deref(), Some("leak-comment-7f3a"));
    let reports = noticed(place, "unknown-value");
    assert!(
        reports.iter().any(|r| r.value == "withHeadersCard"),
        "{reports:?}"
    );

    let mock = server(
        route,
        200,
        &client_info("mappedCard", "1"),
        "application/json",
    )
    .await;
    let note = transport(&mock)
        .execute_call(call().map(|(_, note)| note), &NoAuth)
        .await
        .unwrap();
    assert_eq!(note.as_deref(), Some("leak-comment-7f3a"));
    let reports = noticed(place, "unknown-value");
    assert!(
        reports.iter().any(|r| r.value == "mappedCard"),
        "{reports:?}"
    );
}

#[derive(Debug, Deserialize)]
#[allow(dead_code, reason = "only decoded")]
struct Alpha {
    alpha: String,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code, reason = "only decoded")]
struct Beta {
    beta: String,
}

#[tokio::test]
async fn a_parse_error_other_than_decode_gets_no_report() {
    let route = "/api/merchant/monopay/pubkey-list";
    let body = r#"{"id":"a","type":"goldCard","balance":1,"iban":"x","extra":1}"#;
    let server = server(route, 200, body, "application/json").await;
    let transport = transport(&server);
    let read = |refuse: bool| {
        Call::new_at(ApiRequest::get(route), move |answer: &Answer<'_>, _| {
            // Makes the `Unknown` value the watch sees, then refuses the answer, as a
            // step that reads an error out of a 200 does.
            let account: Account = serde_json::from_slice(answer.body()).unwrap();
            if refuse {
                return Err(Error::invalid("refused"));
            }
            Ok(account)
        })
        .with_model_on::<Account>(StatusCode::OK)
    };
    let place = "GET /api/merchant/monopay/pubkey-list";
    transport
        .execute_call(read(true), &NoAuth)
        .await
        .unwrap_err();
    assert!(noticed(place, "unknown-value").is_empty());
    assert!(noticed(place, "new-field").is_empty());

    // The refused answer did not use up the one look for new fields.
    transport.execute_call(read(false), &NoAuth).await.unwrap();
    assert_eq!(noticed(place, "unknown-value").len(), 1);
    assert_eq!(
        noticed(place, "new-field").len(),
        usize::from(cfg!(feature = "autoreport"))
    );
}

#[tokio::test]
async fn each_model_of_an_endpoint_is_looked_at_for_new_fields() {
    let route = "/api/merchant/qr/list";
    let place = "GET /api/merchant/qr/list";
    // Different types of the new value, so that the two reports differ.
    let first = server(route, 200, r#"{"alpha":"a","n":1}"#, "application/json").await;
    let second = server(route, 200, r#"{"beta":"b","n":true}"#, "application/json").await;
    for _ in 0..2 {
        transport(&first)
            .execute::<Alpha>(ApiRequest::get(route), &NoAuth)
            .await
            .unwrap();
        transport(&second)
            .execute::<Beta>(ApiRequest::get(route), &NoAuth)
            .await
            .unwrap();
    }
    let got: Vec<Value> = noticed(place, "new-field")
        .iter()
        .map(|r| payload(r)["got"].clone())
        .collect();
    if cfg!(feature = "autoreport") {
        assert_eq!(
            got,
            [
                serde_json::json!({"type":"integer"}),
                serde_json::json!({"type":"boolean"})
            ]
        );
    } else {
        assert!(got.is_empty());
    }
}

#[tokio::test]
async fn a_known_field_the_model_does_not_read_is_not_new() {
    let route = "/personal/signature/status";
    let place = "GET /personal/signature/status";
    let body = r#"{"alpha":"a","documented":"s","extra":1,"nested":{"documented":2}}"#;
    #[derive(Debug, Deserialize)]
    #[allow(dead_code, reason = "only decoded")]
    struct Outer {
        alpha: String,
        nested: Option<Beta2>,
    }
    #[derive(Debug, Deserialize)]
    #[allow(dead_code, reason = "only decoded")]
    struct Beta2 {
        beta: Option<String>,
    }
    let server = server(route, 200, body, "application/json").await;
    let call = Call::<Outer>::json(ApiRequest::get(route)).with_known_fields(&["documented"]);
    transport(&server)
        .execute_call(call, &NoAuth)
        .await
        .unwrap();
    let paths: Vec<String> = noticed(place, "new-field")
        .iter()
        .map(|r| payload(r)["expected"]["path"].as_str().unwrap().to_owned())
        .collect();
    if cfg!(feature = "autoreport") {
        // The unknown key at the top, and the same name deeper, where it is not known.
        assert_eq!(paths, ["?", "nested.?"]);
    } else {
        assert!(paths.is_empty());
    }
}

/// `count` paths of the new fields noticed for `place`, sorted.
fn new_paths(place: &str) -> Vec<String> {
    let mut paths: Vec<String> = noticed(place, "new-field")
        .iter()
        .map(|r| payload(r)["expected"]["path"].as_str().unwrap().to_owned())
        .collect();
    paths.sort();
    paths
}

/// What `paths` are with `autoreport`; without it no new field is looked for.
fn with_autoreport(paths: &[&str]) -> Vec<String> {
    if cfg!(feature = "autoreport") {
        paths.iter().map(|&path| path.to_owned()).collect()
    } else {
        Vec::new()
    }
}

async fn answer<T: serde::de::DeserializeOwned + 'static>(route: &'static str, body: &str) {
    let server = server(route, 200, body, "application/json").await;
    transport(&server)
        .execute::<T>(ApiRequest::get(route), &NoAuth)
        .await
        .unwrap();
}

#[derive(serde::Deserialize)]
struct Plain {
    #[serde(rename = "n")]
    _n: i64,
}

#[tokio::test]
async fn an_answer_that_cannot_be_looked_at_leaves_the_look_to_the_next_one() {
    // Over 256 KiB.
    let route = "/api/merchant/pos-transaction-cancel/status";
    let long = format!(r#"{{"n":1,"pad":"{}"}}"#, "x".repeat(300 * 1024));
    answer::<Plain>(route, &long).await;
    answer::<Plain>(route, r#"{"n":1,"later":true}"#).await;
    assert_eq!(
        new_paths("GET /api/merchant/pos-transaction-cancel/status"),
        with_autoreport(&["?"])
    );

    // Nested too deep to be read as a tree, in a field the model passes over.
    let route = "/api/merchant/invoice/fiscal-checks";
    let deep = format!(r#"{{"n":1,"pad":{}{}}}"#, "[".repeat(200), "]".repeat(200));
    answer::<Plain>(route, &deep).await;
    answer::<Plain>(route, r#"{"n":1,"later":true}"#).await;
    assert_eq!(
        new_paths("GET /api/merchant/invoice/fiscal-checks"),
        with_autoreport(&["?"])
    );
}

#[derive(serde::Deserialize)]
struct Outer {
    #[serde(rename = "inner")]
    _inner: Plain,
}

#[tokio::test]
async fn an_err_code_and_its_text_at_the_top_are_known_everywhere() {
    let body = r#"{"errCode":"x","errText":"y","inner":{"n":1,"errCode":"z"}}"#;
    answer::<Outer>("/api/merchant/split-receiver/get-by-id", body).await;
    assert_eq!(
        new_paths("GET /api/merchant/split-receiver/get-by-id"),
        with_autoreport(&["inner.?"])
    );
}

macro_rules! six {
    ($($name:ident)*) => {$(
        #[derive(serde::Deserialize)]
        struct $name {
            #[serde(rename = "a")]
            _a: Plain,
            #[serde(rename = "b")]
            _b: Plain,
            #[serde(rename = "c")]
            _c: Plain,
            #[serde(rename = "d")]
            _d: Plain,
            #[serde(rename = "e")]
            _e: Plain,
            #[serde(rename = "f")]
            _f: Plain,
        }
    )*};
}
six!(SixOne SixTwo);

/// Those already reported are not counted, so the rest are heard of at the next look.
/// Another model of the endpoint has a look of its own, which stands for the next one.
#[tokio::test]
async fn at_most_four_new_fields_are_reported_per_answer() {
    let route = "/api/merchant/t2p/terminal/list";
    let place = "GET /api/merchant/t2p/terminal/list";
    let part = r#"{"n":1,"x":2}"#;
    let body = format!(r#"{{"a":{part},"b":{part},"c":{part},"d":{part},"e":{part},"f":{part}}}"#);
    answer::<SixOne>(route, &body).await;
    assert_eq!(
        new_paths(place),
        with_autoreport(&["a.?", "b.?", "c.?", "d.?"])
    );
    answer::<SixTwo>(route, &body).await;
    assert_eq!(
        new_paths(place),
        with_autoreport(&["a.?", "b.?", "c.?", "d.?", "e.?", "f.?"])
    );
}

/// An `errCode` says why a field did not come, so nothing is warned about; it says
/// nothing about a field of another type.
#[tokio::test]
async fn an_err_code_silences_only_a_field_that_did_not_come() {
    #[derive(serde::Deserialize)]
    struct Made {
        #[serde(rename = "id")]
        _id: String,
        #[serde(rename = "n")]
        _n: i64,
    }
    async fn write(route: &'static str, body: &str) {
        let server = server(route, 200, body, "application/json").await;
        let call = Call::<Made>::json(ApiRequest::get(route))
            .with_code_in_data()
            .with_answer_id("id");
        let made = transport(&server).execute_call(call, &NoAuth).await;
        assert!(made.is_err());
    }
    for (route, body) in [
        ("/ext/v1/salary-contacts", r#"{"id":"i","errCode":"x"}"#),
        ("/ext/v1/statement", r#"{"id":"i","errCode":5}"#),
    ] {
        write(route, body).await;
        assert!(
            noticed(&format!("GET {route}"), "unparsed").is_empty(),
            "{body}"
        );
    }
    let route = "/ext/v1/accounts";
    write(route, r#"{"id":"i","n":"x","errCode":"y"}"#).await;
    assert_eq!(noticed(&format!("GET {route}"), "unparsed").len(), 1);
}

/// The refusals of a relay that speaks relay/1 (plans/webhook-relay.md, "Errors", and the
/// text for 405 and 500), which the bank's spec does not list.
const RELAY_REFUSALS: [(u16, &str); 18] = [
    (400, "BAD_REQUEST"),
    (400, "BAD_FILTER"),
    (401, "UNAUTHORIZED"),
    (403, "FORBIDDEN"),
    (403, "OUT_OF_SCOPE"),
    (404, "NOT_FOUND"),
    (405, "METHOD_NOT_ALLOWED"),
    (408, "BAD_REQUEST"),
    (409, "KEY_FULL"),
    (409, "TOO_MANY_KEYS"),
    (409, "TOO_MANY_TARGETS"),
    (409, "PULL_IN_PROGRESS"),
    (422, "TARGET_CHECK_FAILED"),
    (422, "TARGET_ADDRESS_FORBIDDEN"),
    (429, "RATE_LIMITED"),
    (500, "INTERNAL_ERROR"),
    (503, "BANK_UNAVAILABLE"),
    (503, "SHUTTING_DOWN"),
];

fn refusal(code: &str) -> String {
    serde_json::json!({"errCode": code, "errText": "no"}).to_string()
}

/// A client whose base URL is a relay gets the relay's own refusals: they say nothing of
/// the bank. A code that is not the relay's is reported as before.
#[tokio::test]
async fn a_refusal_of_a_relay_is_not_reported() {
    let route = "/personal/webhook";
    let place = "POST /personal/webhook";
    let answer = async |status: u16, code: &str| {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(
                ResponseTemplate::new(status).set_body_raw(refusal(code), "application/json"),
            )
            .mount(&server)
            .await;
        let request = ApiRequest::post(route)
            .json(&serde_json::json!({"webHookUrl": "https://example.com"}))
            .unwrap();
        let error = Transport::builder("https://api.monobank.ua")
            .personal_api()
            .base_url(server.uri())
            .retry(crate::RetryPolicy::none())
            .build()
            .unwrap()
            .execute::<Value>(request, &NoAuth)
            .await
            .unwrap_err();
        assert_eq!(error.api_error().and_then(|e| e.code()), Some(code));
    };
    for (status, code) in RELAY_REFUSALS {
        answer(status, code).await;
        assert!(
            noticed(place, "unexpected-status").is_empty(),
            "{status} {code}"
        );
    }
    answer(422, "TARGET_ADDRESS").await;
    assert_eq!(noticed(place, "unexpected-status").len(), 1);
}

/// Only the personal API's client talks to a relay: a sandbox of Open Banking, whose
/// address the SDK sets itself, and a corporate client with a test server do not.
#[tokio::test]
async fn a_relays_code_to_another_client_is_reported() {
    for route in ["/v2/accounts", "/personal/client-info"] {
        let body = refusal("TOO_MANY_KEYS");
        let server = server(route, 409, &body, "application/json").await;
        transport(&server)
            .execute::<Value>(ApiRequest::get(route), &NoAuth)
            .await
            .unwrap_err();
        let reports = noticed(&format!("GET {route}"), "unexpected-status");
        assert_eq!(reports.len(), 1, "{route}");
    }
}

/// From the bank's own address the same codes are news about the bank. A place is noticed
/// once, so each code has a route of its own, whose spec lists none of these statuses.
#[test]
fn a_relays_code_from_the_bank_is_reported() {
    let headers = http::HeaderMap::new();
    let mut routes = [
        "/personal/corp/grants/revoke",
        "/personal/corp/rename",
        "/personal/corp/update",
        "/personal/corp/webhook",
        "/personal/signature/create",
        "/personal/auth/request",
        "/ext/v1/payment/prepare",
        "/ext/v2/payments/salary/registries/finalize",
    ]
    .into_iter();
    for (status, code) in RELAY_REFUSALS {
        // The other statuses are listed or never reported.
        if !matches!(status, 404 | 408 | 409 | 422) {
            continue;
        }
        let route = routes.next().unwrap();
        let seen = Seen {
            place: Place::Request {
                method: "POST",
                route,
            },
            options: &["retry"],
            attempt: 1,
            query: &[],
            request_body: None,
            status,
            headers: &headers,
            answer: 0,
            via: &Via::of(&["retry"], None, true),
        };
        super::check_status(&seen, refusal(code).as_bytes(), true);
        let reports = noticed(&format!("POST {route}"), "unexpected-status");
        assert_eq!(reports.len(), 1, "{status} {code}");
    }
    assert_eq!(routes.next(), None);
}
