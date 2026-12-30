//! What goes over the wire and what comes back broken, through both clients.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;

use monobank_business::payments::{PaymentReceiver, PaymentRequest};
use monobank_business::payslips::{
    Identification, PayslipAttribute, PayslipBatch, PayslipEmployee, Period,
};
use monobank_business::{
    Client, Currency, Error, Iban, IdempotencyKey, Money, RetryPolicy, blocking,
};
use support::{TOKEN, mount, setup};

/// Spaces and Cyrillic, which the spec of `payment/prepare` allows in a key.
const KEY: &str = "замовлення 42 / №7";

fn payment() -> PaymentRequest {
    PaymentRequest::new(
        Iban::new("UA293220010000026000000000001"),
        PaymentReceiver::new(
            Iban::new("UA213223130000026007233566001"),
            "21133352",
            "ТОВ Приклад",
        ),
        "Оплата за рахунком 42, без ПДВ",
        Money::new(150_000, Currency::UAH),
    )
}

fn blocking_on(url: String) -> blocking::Client {
    blocking::Client::builder(TOKEN)
        .base_url(url)
        .retry(RetryPolicy::none())
        .build()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idempotency_key_reaches_the_bank_as_its_utf8_bytes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v1/payment/prepare",
        200,
        r#"{"id": "p1"}"#,
    )
    .await;
    let key: IdempotencyKey = KEY.parse().unwrap();
    client.prepare_payment(&payment(), &key).await.unwrap();
    let url = server.uri();
    tokio::task::spawn_blocking(move || blocking_on(url).prepare_payment(&payment(), &key))
        .await
        .unwrap()
        .unwrap();
    let sent = server.received_requests().await.unwrap();
    assert_eq!(sent.len(), 2);
    for request in sent {
        assert_eq!(
            request.headers.get("idempotency-key").unwrap().as_bytes(),
            KEY.as_bytes()
        );
    }
}

const SHORT: &str = "Content-Length: 500\r\nConnection: close\r\n\r\n{\"result\": {";
/// Announces more than the 8 MiB a call reads.
const TOO_LARGE: &str = "Content-Length: 100000000\r\nConnection: close\r\n\r\n";

/// A server that answers every request with a 200 that goes on as `rest` says, and
/// closes the connection.
fn breaking_server(rest: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            // The whole request first: closing with unread data resets the connection.
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let read = stream.read(&mut chunk).unwrap();
                request.extend_from_slice(chunk.get(..read).unwrap());
                let text = String::from_utf8_lossy(&request).to_lowercase();
                let Some(end) = text.find("\r\n\r\n") else {
                    assert!(read > 0);
                    continue;
                };
                let length = text
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |value| value.trim().parse().unwrap());
                if read == 0 || request.len() >= end + 4 + length {
                    break;
                }
            }
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n";
            stream
                .write_all(format!("{head}{rest}").as_bytes())
                .unwrap();
        }
    });
    url
}

fn outcome_unknown<T: std::fmt::Debug>(result: Result<T, Error>, applied: bool) {
    let Err(error @ (Error::Transport(_) | Error::ResponseTooLarge(_))) = result else {
        panic!("{result:?}");
    };
    let text = error.to_string();
    assert_eq!(text.contains("may have been done"), applied, "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_answer_to_a_change_says_the_outcome_is_unknown() {
    for rest in [SHORT, TOO_LARGE] {
        changes_and_reads(breaking_server(rest)).await;
    }
}

async fn changes_and_reads(url: String) {
    let batch = || {
        PayslipBatch::new(
            Period::new(2026, 1).unwrap(),
            vec![PayslipEmployee::new(
                Identification::new("3262002039"),
                vec![PayslipAttribute::new("Базова зарплата", "50000", 1)],
            )],
        )
    };
    let client = Client::builder(TOKEN)
        .base_url(url.clone())
        .retry(RetryPolicy::none())
        .build()
        .unwrap();
    let january = Period::new(2026, 1).unwrap();
    outcome_unknown(client.upload_payslips(&batch()).await, true);
    outcome_unknown(client.send_payslips(january).await, true);
    outcome_unknown(client.accounts().await, false);
    tokio::task::spawn_blocking(move || {
        let client = blocking_on(url);
        outcome_unknown(client.upload_payslips(&batch()), true);
        outcome_unknown(client.send_payslips(january), true);
        outcome_unknown(client.accounts(), false);
    })
    .await
    .unwrap();
}
