//! A write whose 200 breaks off, times out or is over the size limit says that it may
//! have been done, in the call's own words. A read does not.

#![cfg(all(feature = "blocking", feature = "tokio"))]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use jiff::civil::date;
use monobank_installment::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
use monobank_installment::{
    Client, Currency, Error, Money, OrderId, Phone, RetryPolicy, StoreOrderId, blocking,
};
use support::{SECRET, STORE_ID};

const SHORT: &str = "Content-Length: 500\r\nConnection: close\r\n\r\n{\"order_id\":";
/// Announces more than a call reads.
const TOO_LARGE: &str = "Content-Length: 100000000\r\nConnection: close\r\n\r\n";
/// Sends a part of the body and then nothing.
const STALLED: &str = "Content-Length: 500\r\n\r\n{\"order_id\":";

const TIMEOUT: Duration = Duration::from_secs(1);

fn create() -> CreateOrderRequest {
    let price = Money::new(10_000, Currency::UAH);
    CreateOrderRequest::new(
        StoreOrderId::new("ORD-1"),
        Phone::new("+380501234567"),
        price,
        OrderInvoice::new("INV-1", date(2024, 1, 15), SalesChannel::Internet),
        [3],
        [Product::new("Телевізор", 1, price)],
    )
}

/// A server that answers every request with a 200 that goes on as `rest` says.
fn server(rest: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut open = Vec::new();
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
            if rest == STALLED {
                open.push(stream);
            }
        }
    });
    url
}

fn check<T: std::fmt::Debug>(result: Result<T, Error>, applied: bool, rest: &str) {
    let error = result.unwrap_err();
    assert!(
        matches!(error, Error::Transport(_) | Error::ResponseTooLarge(_)),
        "{error:?}"
    );
    let text = error.to_string();
    assert_eq!(
        text.contains("may have been created"),
        applied,
        "{rest}: {text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_whose_answer_is_not_read_says_it_may_be_done() {
    for rest in [SHORT, TOO_LARGE, STALLED] {
        let url = server(rest);
        let client = Client::builder(STORE_ID, SECRET)
            .base_url(url.clone())
            .retry(RetryPolicy::none())
            .timeout(TIMEOUT)
            .build()
            .unwrap();
        check(client.create_order(&create()).await, true, rest);
        check(client.order_state(&OrderId::new("a")).await, false, rest);
        tokio::task::spawn_blocking(move || {
            let client = blocking::Client::builder(STORE_ID, SECRET)
                .base_url(url)
                .retry(RetryPolicy::none())
                .timeout(TIMEOUT)
                .build()
                .unwrap();
            check(client.create_order(&create()), true, rest);
            check(client.order_state(&OrderId::new("a")), false, rest);
        })
        .await
        .unwrap();
    }
}
