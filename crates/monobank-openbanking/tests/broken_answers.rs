//! A consent, payment or authorisation whose answer breaks off: the status arrived, so
//! the bank has the request, and the error says what to check before sending it again.
//! Over a local server that cuts the body short.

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

use jiff::civil::date;
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest, Recurrence,
};
use monobank_openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, Payee, PaymentProduct,
};
use monobank_openbanking::{
    Client, ConsentId, Currency, Environment, Error, Iban, Money, PaymentId, Psu, RetryPolicy,
};

const IBAN: &str = "UA973220010000026204373247216";
const PRODUCT: PaymentProduct = PaymentProduct::CreditTransfers;
/// Answers every request with a 201 and only the start of its body, then closes the
/// connection. Gives the base URL and the count of requests.
fn cut_short() -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            read_request(&mut stream);
            seen.fetch_add(1, Ordering::SeqCst);
            let start = "HTTP/1.1 201 X\r\nContent-Type: application/json\r\n\
                         Content-Length: 200\r\n\r\n{\"consentId\":\"";
            stream.write_all(start.as_bytes()).unwrap();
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
        Payee::new(
            AccountReference::new(Iban::new("UA213223130000026007233566001")),
            Creditor::new("Отримувач", CreditorIdType::Usrc, "21133352"),
        ),
        Money::new(10_002, Currency::UAH),
    )
}

/// Core's error for a lost body, with the words of the call.
fn assert_unknown(result: Result<(), Error>, note: &str) {
    let Err(Error::Transport(error)) = result else {
        panic!("{note}: {result:?}");
    };
    assert!(error.is_body(), "{error:?}");
    let told = error.to_string();
    assert!(told.contains(note), "{told}");
}

const CONSENT: &str = "no call lists consents";
const PAYMENT: &str = "no call lists payments";
const CONSENT_AUTHORISATION: &str = "read the consent's status";
const PAYMENT_AUTHORISATION: &str = "list the payment's authorisations";

#[tokio::test]
async fn a_create_whose_answer_breaks_off_says_what_to_check() {
    let (url, requests) = cut_short();
    let client = Client::builder(Environment::Stage)
        .configure_reqwest_0_13(|http| http)
        .base_url(url)
        .retry(RetryPolicy::default())
        .build()
        .unwrap();
    let consent = ConsentId::new("c-1");
    let payment = PaymentId::new("p-1");
    assert_unknown(
        client.create_consent(&new_consent()).await.map(drop),
        CONSENT,
    );
    assert_unknown(
        client
            .create_payment(PRODUCT, &new_payment())
            .await
            .map(drop),
        PAYMENT,
    );
    assert_unknown(
        client.start_consent_authorisation(&consent).await.map(drop),
        CONSENT_AUTHORISATION,
    );
    assert_unknown(
        client
            .start_payment_authorisation(PRODUCT, &payment, None)
            .await
            .map(drop),
        PAYMENT_AUTHORISATION,
    );
    assert_eq!(requests.load(Ordering::SeqCst), 4);
}

#[cfg(all(feature = "blocking", feature = "rustls"))]
#[test]
fn the_blocking_client_says_the_same() {
    use monobank_openbanking::blocking;

    let (url, requests) = cut_short();
    let leaf = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let client = blocking::Client::builder(Environment::Stage)
        .base_url(url)
        .identity(leaf.cert.pem(), leaf.signing_key.serialize_pem())
        .retry(RetryPolicy::default())
        .build()
        .unwrap();
    let consent = ConsentId::new("c-1");
    let payment = PaymentId::new("p-1");
    assert_unknown(client.create_consent(&new_consent()).map(drop), CONSENT);
    assert_unknown(
        client.create_payment(PRODUCT, &new_payment()).map(drop),
        PAYMENT,
    );
    assert_unknown(
        client.start_consent_authorisation(&consent).map(drop),
        CONSENT_AUTHORISATION,
    );
    assert_unknown(
        client
            .start_payment_authorisation(PRODUCT, &payment, None)
            .map(drop),
        PAYMENT_AUTHORISATION,
    );
    assert_eq!(requests.load(Ordering::SeqCst), 4);
}
