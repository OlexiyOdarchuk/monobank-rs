//! Deliveries and a pulled event another relay sent (`tests/data/relay-interop`, whose
//! README says what they are): a receiver takes them with the bank's key, and takes none
//! without a valid signature. And the writer of ours, which go-monobank-sdk reads.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use k256::ecdsa::signature::Signer as _;
use k256::ecdsa::{Signature, SigningKey};
use monobank_personal::webhook::relay::{KeyRequest, RelayApi};
use monobank_personal::webhook::{Receiver, WebhookEvent, parse};
use monobank_personal::{PublicClient, RetryPolicy};
use serde::{Deserialize, Serialize};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY_ID: &str = "interop-test-key";
const NEXT: &str = "/relay/v1/events/next";

/// `deliveries.json`. Bodies are base64 of the exact bytes.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Samples {
    key_id: String,
    /// In the form of `serverPubKey` of the bank's `/bank/sync`.
    public_key: String,
    deliveries: Vec<Recorded>,
    pulled: Pulled,
}

/// A `POST` as a target got it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Recorded {
    name: String,
    /// Whether the SDKs read the body as an event.
    parses: bool,
    method: String,
    headers: BTreeMap<String, String>,
    body: String,
}

/// The answer of `GET /relay/v1/events/next`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pulled {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

fn header_map(headers: &BTreeMap<String, String>) -> HeaderMap {
    let pair = |(name, value): (&String, &String)| {
        let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
        (name, HeaderValue::from_str(value).unwrap())
    };
    headers.iter().map(pair).collect()
}

/// A fake bank whose `/bank/sync` serves `public_key`, and a client of it.
async fn key_client(public_key: &str) -> (MockServer, PublicClient) {
    let bank = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "serverKeyId": KEY_ID,
            "serverPubKey": public_key,
            "serverTimeMsec": 1_755_509_467_397_i64,
        })))
        .mount(&bank)
        .await;
    let client = PublicClient::builder()
        .base_url(bank.uri())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    (bank, client)
}

fn signature(key: &SigningKey, body: &[u8]) -> String {
    let signature: Signature = key.sign(body);
    STANDARD.encode(signature.to_bytes())
}

fn random_key() -> SigningKey {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).unwrap();
    SigningKey::from_slice(&bytes).unwrap()
}

/// Gives `receiver` a delivery; the status it answers, and what its handler got: whether
/// the event was one the SDK reads.
async fn give(receiver: &Receiver, headers: &HeaderMap, body: &[u8]) -> (StatusCode, Vec<bool>) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&got);
    let handled = receiver
        .handle(headers, body, |event| async move {
            let parsed = !matches!(event, WebhookEvent::Unparsed(_));
            seen.lock().unwrap().push(parsed);
            Ok::<_, Infallible>(())
        })
        .await;
    let status = handled.map_or_else(|error| error.status(), |()| StatusCode::OK);
    let got = got.lock().unwrap().clone();
    (status, got)
}

async fn pull(receiver: &Receiver, key: &str, after: Option<&str>) -> http::Response<bytes::Bytes> {
    let target = after.map_or_else(
        || NEXT.to_owned(),
        |cursor| format!("{NEXT}?after={cursor}"),
    );
    let mut headers = HeaderMap::new();
    headers.insert("x-token", key.parse().unwrap());
    let relay = receiver.relay();
    relay.serve(Method::GET, &target, &headers, b"", None).await
}

fn sample(dir: &str) -> Samples {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/relay-interop")
        .join(dir)
        .join("deliveries.json");
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[tokio::test]
async fn deliveries_of_either_sdk_are_taken_only_with_the_banks_signature() {
    for dir in ["go", "rust"] {
        let samples = sample(dir);
        assert_eq!(samples.key_id, KEY_ID);
        let hops: Vec<_> = samples
            .deliveries
            .iter()
            .map(|d| d.headers["X-Mono-Relay-Hops"].as_str())
            .collect();
        assert_eq!(hops, ["1", "2", "1"], "{dir}");
        let (_bank, client) = key_client(&samples.public_key).await;
        // The receiver relays on, so what a refused delivery leaves would be seen.
        let receiver = Receiver::builder()
            .key_client(client)
            .relay_any_account()
            .relay_api(RelayApi::new("https://relay.example.com/mono/hook"))
            // The samples get older; ten years at least from when they are read.
            .max_event_age(Duration::from_secs(3_000_000_000))
            .build()
            .unwrap();
        let key = receiver.relay().issue_key(KeyRequest::new("phone"));
        let key = key.await.unwrap().key.expose_secret().to_owned();
        let opened = pull(&receiver, &key, None).await;
        assert_eq!(opened.status(), 204, "{dir}");
        let mut cursor = opened.headers()["x-mono-relay-cursor"]
            .to_str()
            .unwrap()
            .to_owned();

        for sent in &samples.deliveries {
            let name = &sent.name;
            assert_eq!(sent.method, "POST", "{dir}: {name}");
            assert_eq!(sent.headers["X-Key-Id"], KEY_ID, "{dir}: {name}");
            let headers = header_map(&sent.headers);
            let body = STANDARD.decode(&sent.body).unwrap();
            assert_eq!(
                !matches!(parse(&body), Err(_) | Ok(WebhookEvent::Unparsed(_))),
                sent.parses,
                "{dir}: {name}"
            );

            // Without the bank's signature first: were any of it remembered, the genuine
            // one after them would not run the handler, or the pull would give two.
            let mut missing = headers.clone();
            missing.remove("x-sign");
            let mut foreign = headers.clone();
            let other = signature(&random_key(), &body);
            foreign.insert("x-sign", other.parse().unwrap());
            let mut wrong = headers.clone();
            wrong.insert("x-sign", HeaderValue::from_static("AAAA"));
            let mut tampered = body.clone();
            *tampered.last_mut().unwrap() = b' ';
            for (what, headers, body) in [
                ("no signature", &missing, &body),
                ("not a signature", &wrong, &body),
                ("signed with another key", &foreign, &body),
                ("another body", &headers, &tampered),
            ] {
                let (status, got) = give(&receiver, headers, body).await;
                assert!(status.is_client_error(), "{dir}: {name}: {what}: {status}");
                assert!(got.is_empty(), "{dir}: {name}: {what}");
                let next = pull(&receiver, &key, Some(&cursor)).await;
                assert_eq!(next.status(), 204, "{dir}: {name}: {what} was queued");
            }

            let given = give(&receiver, &headers, &body).await;
            let want = (StatusCode::OK, vec![sent.parses]);
            assert_eq!(given, want, "{dir}: {name}");
            let next = pull(&receiver, &key, Some(&cursor)).await;
            assert_eq!(next.status(), 200, "{dir}: {name}");
            assert_eq!(next.body(), &body, "{dir}: {name}");
            assert_eq!(next.headers()["x-sign"], headers["x-sign"]);
            let next = next.headers()["x-mono-relay-cursor"].to_str().unwrap();
            cursor = next.to_owned();
        }

        let pulled = &samples.pulled;
        assert_eq!(pulled.status, 200, "{dir}");
        assert_eq!(pulled.body, samples.deliveries[0].body, "{dir}");
        let (epoch, seq) = pulled.headers["X-Mono-Relay-Cursor"]
            .split_once('.')
            .unwrap();
        let in_epoch = |c: char| matches!(c, 'a'..='z' | '2'..='7');
        assert!(epoch.len() == 16 && epoch.chars().all(in_epoch), "{epoch}");
        assert_eq!(seq, "1", "{dir}");
        let (_bank, client) = key_client(&samples.public_key).await;
        let device = Receiver::builder().key_client(client).build().unwrap();
        let body = STANDARD.decode(&pulled.body).unwrap();
        let given = give(&device, &header_map(&pulled.headers), &body).await;
        assert_eq!(given, (StatusCode::OK, vec![true]), "{dir}");
    }
}

/// The writer needs a relay served over HTTP, so it is built with `axum` only.
#[cfg(feature = "axum")]
mod writer {
    use std::path::PathBuf;

    use monobank_personal::webhook::relay::Filter;
    use monobank_personal::{Secret, Timestamp};

    use super::*;

    /// The name as Go's `net/http` writes it: `X-Mono-Relay-Hops`.
    fn canonical(name: &str) -> String {
        let part = |part: &str| part[..1].to_uppercase() + &part[1..];
        name.split('-').map(part).collect::<Vec<_>>().join("-")
    }

    /// What the file keeps of the headers: not the host and the date, which are of the run.
    fn kept(headers: &HeaderMap) -> BTreeMap<String, String> {
        headers
            .iter()
            .filter(|(name, _)| !matches!(name.as_str(), "host" | "date"))
            .map(|(name, value)| (canonical(name.as_str()), value.to_str().unwrap().to_owned()))
            .collect()
    }

    /// Writes `deliveries.json` into the directory in `RELAY_INTEROP_OUT`: what a target got
    /// over HTTP from two relays, one behind the other, and what a key pulled. The signing
    /// key is made for the run and kept nowhere.
    #[tokio::test]
    #[ignore = "writes a sample for go-monobank-sdk; needs RELAY_INTEROP_OUT"]
    async fn write_interop_deliveries() {
        let out = PathBuf::from(std::env::var_os("RELAY_INTEROP_OUT").expect("RELAY_INTEROP_OUT"));
        let bank_key = random_key();
        let public_key = STANDARD.encode(bank_key.verifying_key().to_sec1_point(false).as_bytes());
        let (_bank, client) = key_client(&public_key).await;
        let target = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&target)
            .await;
        let relay_to = |url: String| {
            Receiver::builder()
                .key_client(client.clone())
                .relay_any_account()
                .allow_insecure_relay_targets(true)
                .relay_to(url, Filter::default())
                .relay_api(
                    RelayApi::new("https://relay.example.com/mono/hook")
                        .admin_secret(Secret::new("synthetic-admin-secret-0123456789abcdef")),
                )
                .build()
                .unwrap()
        };
        let serve = async |app: axum::Router| {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            format!("http://{address}")
        };
        let last = relay_to(format!("{}/hook", target.uri()));
        let hook = last.clone();
        let hook = hook.into_router(|_: WebhookEvent| async { Ok::<_, Infallible>(()) });
        let first = relay_to(serve(hook).await);
        let api = serve(last.relay_api_router()).await;
        let key = last.relay().issue_key(KeyRequest::new("phone"));
        let key = key.await.unwrap().key.expose_secret().to_owned();
        let http = reqwest::Client::new();
        let pull = async || {
            let request = http.get(format!("{api}{NEXT}")).header("x-token", &key);
            request.send().await.unwrap()
        };
        assert_eq!(
            pull().await.status(),
            204,
            "the first request opens the mailbox"
        );

        let mut deliveries = Vec::new();
        for (name, amount, via, parses) in [
            ("one relay", "20000", &last, true),
            ("two relays", "20000", &first, true),
            ("an event the SDKs cannot parse", "20000.5", &last, false),
        ] {
            // Spaces, an escaped slash and letters outside ASCII: bytes a relay that writes
            // the JSON anew would change.
            let body = format!(
                r#"{{"type":"StatementItem", "data":{{"account":"account-1","statementItem":{{"id":"interop-{name}","time":{},"description":"Поповнення «Донатики🥰» \/ test","mcc":4829,"originalMcc":4829,"hold":false,"amount":{amount},"operationAmount":20000,"currencyCode":980,"commissionRate":0,"cashbackAmount":0,"balance":100000}}}}}}"#,
                Timestamp::now().as_second()
            );
            let mut headers = HeaderMap::new();
            let sign = signature(&bank_key, body.as_bytes());
            headers.insert("x-sign", sign.parse().unwrap());
            headers.insert("x-key-id", HeaderValue::from_static(KEY_ID));
            headers.insert("content-type", HeaderValue::from_static("application/json"));
            let given = give(via, &headers, body.as_bytes()).await;
            assert_eq!(given, (StatusCode::OK, vec![parses]), "{name}");
            let mut got = Vec::new();
            for _ in 0..500 {
                got = target.received_requests().await.unwrap();
                if got.len() > deliveries.len() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert_eq!(got.len(), deliveries.len() + 1, "{name}");
            let got = got.last().unwrap();
            assert_eq!(got.body, body.as_bytes(), "{name}");
            deliveries.push(Recorded {
                name: name.to_owned(),
                parses,
                method: got.method.to_string(),
                headers: kept(&got.headers),
                body: STANDARD.encode(&got.body),
            });
        }
        let answer = pull().await;
        let pulled = Pulled {
            status: answer.status().as_u16(),
            headers: kept(answer.headers()),
            body: STANDARD.encode(answer.bytes().await.unwrap()),
        };
        let samples = Samples {
            key_id: KEY_ID.to_owned(),
            public_key,
            deliveries,
            pulled,
        };
        let mut text = serde_json::to_string_pretty(&samples).unwrap();
        text.push('\n');
        std::fs::write(out.join("deliveries.json"), text).unwrap();
    }
}
