//! A consent, payment or authorisation whose answer breaks off or stalls: the status
//! arrived, so the bank has the request, and whether it was done is unknown. Over a
//! local server that cuts the body short.

// The clients here reach a plain-http server, which the async one does without a
// certificate only with `configure_reqwest_0_13`.
#![cfg(feature = "reqwest-0_13")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use jiff::civil::date;
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest, Recurrence,
};
use monobank_openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, PaymentProduct,
};
use monobank_openbanking::{
    Client, ConsentId, Currency, Environment, Error, Iban, Money, PaymentId, Psu, RetryPolicy,
};

const IBAN: &str = "UA973220010000026204373247216";
const PRODUCT: PaymentProduct = PaymentProduct::CreditTransfers;
/// The clients' timeout, which a stalled body runs into.
const TIMEOUT: Duration = Duration::from_millis(500);

/// Answers every request with `status` and only the start of its body, then closes the
/// connection, or with `stall` keeps it open. Gives the base URL and the count of
/// requests.
fn cut_short(status: u16, stall: bool) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            read_request(&mut stream);
            seen.fetch_add(1, Ordering::SeqCst);
            let start = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                 Content-Length: 200\r\n\r\n{{\"consentId\":\""
            );
            stream.write_all(start.as_bytes()).unwrap();
            stream.flush().unwrap();
            if stall {
                held.push(stream);
            }
        }
    });
    (url, requests)
}

/// Reads the headers and the body of one request, so closing does not reset it.
fn read_request(stream: &mut std::net::TcpStream) {
    let mut request = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let read = stream.read(&mut chunk).unwrap();
        request.extend_from_slice(chunk.get(..read).unwrap());
        let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .map_or(0, |value| value.trim().parse().unwrap());
            if body.len() >= length {
                return;
            }
        }
        if read == 0 {
            return;
        }
    }
}

fn psu() -> Psu {
    Psu::new("203.0.113.7".parse().unwrap()).person(Iban::new(IBAN))
}

fn new_consent() -> CreateConsentRequest {
    CreateConsentRequest::new(
        psu(),
        AccountAccess::new().card(AccountRights::new(
            AccountReference::new(Iban::new(IBAN)),
            [AccessRight::Balances],
        )),
        Recurrence::Recurring,
        date(2027, 1, 1),
        4,
    )
}

fn new_payment() -> CreatePaymentRequest {
    CreatePaymentRequest::new(
        psu(),
        AccountReference::new(Iban::new(IBAN)),
        AccountReference::new(Iban::new("UA213223130000026007233566001")),
        Creditor::new("Отримувач", CreditorIdType::Usrc, "21133352"),
        Money::new(10_002, Currency::UAH),
    )
}

/// Not `Transport`, which a general retry on timeouts would send again, and says what
/// to do.
fn assert_unknown(result: Result<(), Error>, case: &str) {
    let Err(error @ Error::MissingData(_)) = result else {
        panic!("{case}: {result:?}");
    };
    let told = error.to_string();
    assert!(told.contains("unknown"), "{case}: {told}");
    assert!(told.contains("before sending"), "{case}: {told}");
}

/// A read repeats nothing by being sent again: the transport error stays.
fn assert_transport(result: Result<(), Error>, timed_out: bool) {
    let Err(Error::Transport(error)) = result else {
        panic!("{result:?}");
    };
    assert!(error.is_body(), "{error:?}");
    assert_eq!(error.is_timeout(), timed_out, "{error:?}");
}

#[tokio::test]
async fn a_create_whose_answer_breaks_off_has_an_unknown_outcome() {
    for stall in [false, true] {
        let (url, requests) = cut_short(201, stall);
        let client = Client::builder(Environment::Stage)
            .configure_reqwest_0_13(|http| http)
            .base_url(url)
            .timeout(TIMEOUT)
            .retry(RetryPolicy::default())
            .build()
            .unwrap();
        let consent = ConsentId::new("c-1");
        let payment = PaymentId::new("p-1");
        assert_unknown(
            client.create_consent(&new_consent()).await.map(drop),
            "consent",
        );
        assert_unknown(
            client
                .create_payment(PRODUCT, &new_payment())
                .await
                .map(drop),
            "payment",
        );
        assert_unknown(
            client.start_consent_authorisation(&consent).await.map(drop),
            "consent authorisation",
        );
        assert_unknown(
            client
                .start_payment_authorisation(PRODUCT, &payment, None)
                .await
                .map(drop),
            "payment authorisation",
        );
        assert_eq!(requests.load(Ordering::SeqCst), 4);

        let (url, _) = cut_short(200, stall);
        let client = Client::builder(Environment::Stage)
            .configure_reqwest_0_13(|http| http)
            .base_url(url)
            .timeout(TIMEOUT)
            .retry(RetryPolicy::none())
            .build()
            .unwrap();
        assert_transport(client.consent_status(&consent).await.map(drop), stall);
    }
}

#[cfg(all(feature = "blocking", feature = "rustls"))]
#[test]
fn the_blocking_client_says_the_same() {
    use monobank_openbanking::blocking;

    let client = |url: String| {
        let leaf = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        blocking::Client::builder(Environment::Stage)
            .base_url(url)
            .identity(leaf.cert.pem(), leaf.signing_key.serialize_pem())
            .timeout(TIMEOUT)
            .retry(RetryPolicy::default())
            .build()
            .unwrap()
    };
    for stall in [false, true] {
        let (url, requests) = cut_short(201, stall);
        let creates = client(url);
        let consent = ConsentId::new("c-1");
        let payment = PaymentId::new("p-1");
        assert_unknown(creates.create_consent(&new_consent()).map(drop), "consent");
        assert_unknown(
            creates.create_payment(PRODUCT, &new_payment()).map(drop),
            "payment",
        );
        assert_unknown(
            creates.start_consent_authorisation(&consent).map(drop),
            "consent authorisation",
        );
        assert_unknown(
            creates
                .start_payment_authorisation(PRODUCT, &payment, None)
                .map(drop),
            "payment authorisation",
        );
        assert_eq!(requests.load(Ordering::SeqCst), 4);
    }
}
