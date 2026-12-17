//! The company's webhook receiver (personal's, re-exported) with `accounts`: a company
//! that serves some of its clients hands its handler only their accounts.

#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use k256::ecdsa::signature::Signer as _;
use k256::ecdsa::{Signature, SigningKey};
use monobank_corporate::webhook::{Delivery, HeaderMap, MemoryDeduper, Receiver};
use monobank_corporate::{AccountId, PublicClient, RetryPolicy};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const KEY_ID: &str = "2626ff34473bb66260b930af946fa9641a06bcd4";

fn bank_key() -> SigningKey {
    SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap()
}

/// A fake bank whose `/bank/sync` serves [`bank_key`].
async fn bank() -> MockServer {
    let server = MockServer::start().await;
    let point = bank_key().verifying_key().to_sec1_point(false);
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "serverKeyId": KEY_ID,
            "serverPubKey": STANDARD.encode(point.as_bytes()),
            "serverTimeMsec": 1_755_509_467_397_i64,
        })))
        .mount(&server)
        .await;
    server
}

/// A transaction of a client's account, as the spec (`v261113`) shows the corporate
/// webhook's body.
fn event(account: &str, id: &str) -> String {
    format!(
        r#"{{"type":"StatementItem","data":{{"account":"{account}","statementItem":{{"id":"{id}","time":1554466347,"description":"Покупка щастя","mcc":7997,"originalMcc":7997,"hold":false,"amount":-95000,"operationAmount":-95000,"currencyCode":980,"commissionRate":0,"cashbackAmount":19000,"balance":10050000}}}}}}"#
    )
}

fn signed(body: &str) -> HeaderMap {
    let signature: Signature = bank_key().sign(body.as_bytes());
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-sign",
        STANDARD.encode(signature.to_bytes()).parse().unwrap(),
    );
    headers.insert("x-key-id", KEY_ID.parse().unwrap());
    headers
}

#[tokio::test]
async fn accounts_hands_the_handler_only_the_listed_clients_accounts() {
    let server = bank().await;
    let seen = Arc::new(MemoryDeduper::new());
    let receiver = Receiver::builder()
        .key_client(
            PublicClient::builder()
                .base_url(server.uri())
                .retry(RetryPolicy::none())
                .build()
                .unwrap(),
        )
        .deduper(Arc::clone(&seen))
        .accounts([AccountId::new("client-1-uah")])
        .build()
        .unwrap();
    let runs = &AtomicUsize::new(0);
    for body in [event("client-1-uah", "t1"), event("client-2-uah", "t2")] {
        receiver
            .handle(&signed(&body), body.as_bytes(), |_| async {
                runs.fetch_add(1, Ordering::SeqCst);
                Ok::<_, std::convert::Infallible>(())
            })
            .await
            .unwrap();
    }
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(seen.len(), 1, "the other client's event never took a place");

    let other = event("client-2-uah", "t3");
    let delivery = receiver
        .receive(&signed(&other), other.as_bytes())
        .await
        .unwrap();
    assert!(
        matches!(delivery, Delivery::OtherAccount(_)),
        "{delivery:?}"
    );
}
