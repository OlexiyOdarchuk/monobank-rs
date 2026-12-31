//! The blocking clients against a mock server: the same requests as the pure calls, the
//! statement iterator, the pinned headers, repeats and the `User-Agent`. The async tests
//! check the calls themselves against the spec; tests/identity.rs, the certificate over
//! real TLS.
//!
//! The client always has a certificate (a self-signed one here), so these tests need a
//! TLS feature that can hold it on every system: `rustls`.

#![cfg(all(feature = "blocking", feature = "rustls"))]
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
)]

mod support;

use jiff::civil::date;
use monobank_core::ApiRequest;
use monobank_openbanking::account::{BookingStatus, TransactionsQuery};
use monobank_openbanking::blocking::{CertificateDesk, Client, ClientBuilder};
use monobank_openbanking::consent::{
    AccessRight, AccountAccess, AccountReference, AccountRights, ConsentStatus,
    CreateConsentRequest, Recurrence,
};
use monobank_openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, Payee, PaymentProduct,
};
use monobank_openbanking::{
    AccountId, AuthorisationId, CertificateRequest, ConsentId, Csr, Currency, Environment, Error,
    Iban, Money, PageId, PaymentId, Psu, RequestId, ScaApproach, calls,
};
use support::{assert_call, assert_only_headers, header, is_uuid, mount, nothing_sent, requests};
use wiremock::matchers::{any, path, query_param};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const PRODUCT: PaymentProduct = PaymentProduct::CreditTransfers;
const IBAN: &str = "UA973220010000026204373247216";
const TRANSACTIONS: &str = "/v2/accounts/acc-1/transactions";
const PINNED: &str = "99391c7e-ad88-49ec-a2ad-99ddcb1f7721";

fn consent() -> ConsentId {
    ConsentId::new("2409105jHHToBoHe3Lqw")
}

fn account() -> AccountId {
    AccountId::new("acc-1")
}

fn payment() -> PaymentId {
    PaymentId::new("1234-wertiq-983")
}

fn booked() -> TransactionsQuery {
    TransactionsQuery::new(BookingStatus::Booked)
}

fn new_consent() -> CreateConsentRequest {
    CreateConsentRequest::new(
        Psu::new("203.0.113.7".parse().unwrap()).person(Iban::new(IBAN)),
        AccountAccess::new().card(AccountRights::new(
            AccountReference::new(Iban::new(IBAN)).currency("UAH"),
            [AccessRight::Balances, AccessRight::Transactions],
        )),
        Recurrence::Recurring,
        date(2027, 12, 1),
        4,
    )
    .redirect_uri("https://tpp.example/consent/done")
}

fn new_payment() -> CreatePaymentRequest {
    CreatePaymentRequest::new(
        Psu::new("203.0.113.7".parse().unwrap()).person(Iban::new(IBAN)),
        AccountReference::new(Iban::new(IBAN)).currency("UAH"),
        Payee::new(
            AccountReference::new(Iban::new("UA213223130000026007233566001")).currency("UAH"),
            Creditor::new("Іваненко Іван", CreditorIdType::Rnrct, "3096889974"),
        ),
        Money::new(10_002, Currency::UAH),
    )
}

fn application() -> CertificateRequest {
    CertificateRequest::new(&csr())
        .organization("ТОВ \"Фінтех Сервіс\"")
        .contact_person("Іваненко Іван Іванович")
        .phone("+380501234567")
        .email("test@example.com")
        .description("Агрегація рахунків")
        .edrpou("12345678")
}

fn csr() -> Csr {
    Csr::from_base64("LS0tLS1CRUdJTiBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0KTUlJQgotLS0tLUVORCBDRVJUSUZJQ0FURSBSRVFVRVNULS0tLS0K").unwrap()
}

/// A builder of a client of `server`, with the default retries.
fn builder(server: &MockServer) -> ClientBuilder {
    let leaf = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    Client::builder(Environment::Stage)
        .base_url(server.uri())
        .identity(leaf.cert.pem(), leaf.signing_key.serialize_pem())
}

fn client(server: &MockServer) -> Client {
    builder(server).build().unwrap()
}

fn desk(server: &MockServer) -> CertificateDesk {
    CertificateDesk::builder()
        .base_url(server.uri())
        .build()
        .unwrap()
}

/// Runs blocking calls outside the test's async runtime.
async fn off_runtime<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(run).await.unwrap()
}

/// A server that answers everything with `status` and no body.
async fn always(status: u16) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(status))
        .mount(&server)
        .await;
    server
}

/// Checks that the server got exactly the requests of the pure calls, in order.
fn assert_sent(sent: &[Request], expected: &[ApiRequest]) {
    assert_eq!(sent.len(), expected.len());
    for (sent, request) in sent.iter().zip(expected) {
        assert_eq!(sent.method.as_str(), request.method().as_str());
        assert_eq!(sent.url.path(), request.path().unwrap());
        assert_eq!(sent.url.query(), request.query_string().as_deref());
        assert_eq!(sent.body, request.body_bytes().unwrap_or_default());
        for (name, value) in request.headers().iter() {
            assert_eq!(sent.headers.get(name).unwrap().as_bytes(), value.as_bytes());
        }
    }
}

/// Runs each method against a refusal, so that every call ends after one request, and
/// gives the requests of the pure calls with the same arguments (`=>` adds the ones only
/// the pure form takes).
macro_rules! refused {
    ($client:expr, $($method:ident($($arg:expr),*) $(=> $extra:expr)?),+ $(,)?) => {{
        let client = $client;
        off_runtime(move || {
            let mut requests = Vec::new();
            $(
                let call = calls::$method($($arg),* $(, $extra)?).unwrap();
                let result = client.$method($($arg),*);
                assert!(matches!(result, Err(Error::Api(_))), "{}", stringify!($method));
                requests.push(call.request().clone());
            )+
            requests
        })
        .await
    }};
}

#[tokio::test]
async fn every_call_sends_the_request_of_its_pure_form() {
    let server = always(400).await;
    let expected = refused!(
        client(&server),
        accounts(&consent()) => None,
        accounts_with_balances(&consent()) => None,
        balances(&consent(), &account()) => None,
        transactions(&consent(), &account(), &booked()) => None,
        create_consent(&new_consent()),
        consent(&consent()),
        consent_status(&consent()),
        start_consent_authorisation(&consent()),
        revoke_consent(&consent()),
        create_payment(PRODUCT, &new_payment()),
        payment(PRODUCT, &payment()),
        payment_status(PRODUCT, &payment()),
        cancel_payment(PRODUCT, &payment()),
        start_payment_authorisation(PRODUCT, &payment(), Some(ScaApproach::Redirect)),
        payment_authorisations(PRODUCT, &payment()),
        payment_authorisation_status(PRODUCT, &payment(), &AuthorisationId::new("a")),
    );
    let sent = requests(&server).await;
    assert_sent(&sent, &expected);
    for request in &sent {
        assert!(is_uuid(header(request, "x-request-id").unwrap()));
    }

    // The desk: no request id, no customer.
    let server = always(400).await;
    let expected = refused!(
        desk(&server),
        request_certificate(&application()),
        certificate_status(&csr()),
    );
    let sent = requests(&server).await;
    assert_sent(&sent, &expected);
    for request in &sent {
        assert_eq!(header(request, "x-request-id"), None);
        assert_only_headers(request, &[]);
    }
}

/// A statement page with one booked row and the cursor `next`.
fn page(row: &str, next: Option<&str>) -> String {
    let links = next.map_or(String::new(), |next| {
        format!(r#","_links":{{"next":{{"href":"{TRANSACTIONS}?pageId={next}"}}}}"#)
    });
    format!(
        r#"{{"account":{{}},"transactions":{{"booked":[{{"transactionId":"{row}","transactionAmount":{{"amount":"1.00","currency":"UAH"}}}}]{links}}}}}"#
    )
}

/// Answers the first page (no `pageId`) with `first` and page `p2` with `second`.
async fn two_pages(first: String, second: String) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path(TRANSACTIONS))
        .and(query_param("pageId", "p2"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(second, "application/json"))
        .mount(&server)
        .await;
    Mock::given(path(TRANSACTIONS))
        .respond_with(ResponseTemplate::new(200).set_body_raw(first, "application/json"))
        .with_priority(10)
        .mount(&server)
        .await;
    server
}

/// Reads the iterator to its end; the rows' ids and the errors, which must come last.
async fn drain(client: Client, query: TransactionsQuery) -> (Vec<String>, Vec<Error>) {
    off_runtime(move || {
        let (mut rows, mut errors) = (Vec::new(), Vec::new());
        for item in client.transactions_stream(consent(), account(), query) {
            match item {
                Ok(row) => {
                    assert!(errors.is_empty(), "a row after an error");
                    rows.push(row.transaction_id.unwrap().as_str().to_owned());
                }
                Err(e) => errors.push(e),
            }
        }
        (rows, errors)
    })
    .await
}

#[tokio::test]
async fn the_iterator_follows_the_pages_each_with_its_own_request_id() {
    let server = two_pages(page("r1", Some("p2")), page("r2", None)).await;
    // A pinned id would name both requests, so it is not used; the address is.
    let view = client(&server)
        .with_request_id(RequestId::new(PINNED))
        .with_psu_ip_address("203.0.113.7".parse().unwrap());
    let (rows, errors) = drain(view, booked()).await;
    assert_eq!(rows, ["r1", "r2"]);
    assert!(errors.is_empty(), "{errors:?}");
    let sent = requests(&server).await;
    assert_eq!(sent.len(), 2);
    for (request, query) in sent
        .iter()
        .zip(["bookingStatus=booked", "bookingStatus=booked&pageId=p2"])
    {
        assert_call(request, "GET", TRANSACTIONS, Some(query));
        assert_only_headers(request, &["consent-id", "psu-ip-address"]);
        assert_eq!(header(request, "psu-ip-address"), Some("203.0.113.7"));
        assert_ne!(header(request, "x-request-id"), Some(PINNED));
    }
    assert_ne!(
        header(&sent[0], "x-request-id"),
        header(&sent[1], "x-request-id")
    );
}

#[tokio::test]
async fn a_looping_bank_ends_the_iterator_after_the_page_rows() {
    let server = two_pages(page("r1", Some("p2")), page("r2", Some("p2"))).await;
    let (rows, errors) = drain(client(&server), booked()).await;
    assert_eq!(rows, ["r1", "r2"]);
    assert!(matches!(errors[..], [Error::Decode(_)]), "{errors:?}");
    assert_eq!(requests(&server).await.len(), 2);

    // A walk that starts at a page counts that page as followed.
    let server = two_pages(page("r1", None), page("r2", Some("p2"))).await;
    let (rows, errors) = drain(client(&server), booked().page(PageId::new("p2"))).await;
    assert_eq!(rows, ["r2"]);
    assert!(matches!(errors[..], [Error::Decode(_)]), "{errors:?}");
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn a_failed_page_ends_the_iterator_with_its_error() {
    let server = always(401).await;
    let (rows, errors) = drain(client(&server), booked()).await;
    assert!(rows.is_empty(), "{rows:?}");
    let [error] = &errors[..] else {
        panic!("{errors:?}");
    };
    assert!(error.api_error().unwrap().is_unauthorized());
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn the_customers_address_goes_with_the_account_calls_only() {
    let server = always(400).await;
    let view = client(&server).with_psu_ip_address("203.0.113.7".parse().unwrap());
    off_runtime(move || {
        assert!(view.accounts(&consent()).is_err());
        assert!(view.accounts_with_balances(&consent()).is_err());
        assert!(view.balances(&consent(), &account()).is_err());
        assert!(
            view.transactions(&consent(), &account(), &booked())
                .is_err()
        );
        assert!(view.consent_status(&consent()).is_err());
    })
    .await;
    let sent = requests(&server).await;
    assert_eq!(sent.len(), 5);
    for request in &sent[..4] {
        assert_only_headers(request, &["consent-id", "psu-ip-address"]);
        assert_eq!(header(request, "psu-ip-address"), Some("203.0.113.7"));
    }
    assert_only_headers(&sent[4], &[]);

    // The spec's address is IPv4.
    let server = always(400).await;
    let view = client(&server).with_psu_ip_address("2001:db8::1".parse().unwrap());
    let result = off_runtime(move || view.accounts(&consent())).await;
    assert!(
        matches!(result, Err(Error::InvalidRequest(_))),
        "{result:?}"
    );
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn a_pinned_request_id_is_sent_and_must_be_a_uuid() {
    let server = always(400).await;
    let client = client(&server);
    let view = client.with_request_id(RequestId::new(PINNED));
    let broken = client.with_request_id(RequestId::new("not-a-uuid"));
    off_runtime(move || {
        assert!(matches!(
            view.consent_status(&consent()),
            Err(Error::Api(_))
        ));
        assert!(matches!(
            broken.consent_status(&consent()),
            Err(Error::InvalidRequest(_))
        ));
    })
    .await;
    let sent = requests(&server).await;
    assert_eq!(sent.len(), 1);
    assert_eq!(header(&sent[0], "x-request-id"), Some(PINNED));
}

/// The API has no idempotency key: a repeated write could register a second payment.
#[tokio::test]
async fn creates_are_sent_once_with_the_default_retries() {
    let server = always(503).await;
    let expected = refused!(
        client(&server),
        create_payment(PRODUCT, &new_payment()),
        start_payment_authorisation(PRODUCT, &payment(), None),
        create_consent(&new_consent()),
        start_consent_authorisation(&consent()),
    );
    assert_sent(&requests(&server).await, &expected);

    let server = always(503).await;
    let expected = refused!(desk(&server), request_certificate(&application()));
    assert_sent(&requests(&server).await, &expected);
}

/// Revoking and cancelling end the same way when sent twice.
#[tokio::test]
async fn cancel_and_revoke_are_repeated_with_the_same_request_id() {
    let server = always(503).await;
    refused!(
        client(&server),
        cancel_payment(PRODUCT, &payment()),
        revoke_consent(&consent()),
    );
    let sent = requests(&server).await;
    assert_eq!(sent.len(), 6);
    for attempts in sent.chunks(3) {
        let id = assert_id(attempts.first().unwrap());
        for attempt in attempts {
            assert_eq!(assert_id(attempt), id);
        }
    }
}

#[tokio::test]
async fn reads_are_repeated_with_the_same_request_id() {
    let server = MockServer::start().await;
    let route = format!("/v2/consents/account-access/{}/status", consent().as_str());
    Mock::given(path(route.as_str()))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"consentStatus":"valid"}"#,
        &[],
    )
    .await;
    let client = client(&server);
    let status = off_runtime(move || client.consent_status(&consent())).await;
    assert_eq!(status.unwrap(), ConsentStatus::Valid);
    let sent = requests(&server).await;
    assert_eq!(sent.len(), 2);
    let id = assert_id(&sent[0]);
    assert_eq!(assert_id(&sent[1]), id);
}

/// The request id, checked to be a UUID.
fn assert_id(request: &Request) -> &str {
    let id = header(request, "x-request-id").unwrap();
    assert!(is_uuid(id), "{id}");
    id
}

#[tokio::test]
async fn the_application_name_goes_before_the_sdks_in_the_user_agent() {
    let sdk = concat!("monobank-rs/", env!("CARGO_PKG_VERSION"));
    let server = always(400).await;
    let plain = (client(&server), desk(&server));
    let named = (
        builder(&server).user_agent("myshop/2.1").build().unwrap(),
        CertificateDesk::builder()
            .base_url(server.uri())
            .user_agent("myshop/2.1")
            .build()
            .unwrap(),
    );
    off_runtime(move || {
        for (client, desk) in [plain, named] {
            assert!(client.consent_status(&consent()).is_err());
            assert!(desk.certificate_status(&csr()).is_err());
        }
    })
    .await;
    let agents: Vec<_> = requests(&server)
        .await
        .iter()
        .map(|request| header(request, "user-agent").unwrap().to_owned())
        .collect();
    let named = format!("myshop/2.1 {sdk}");
    assert_eq!(agents, [sdk, sdk, &named, &named]);

    // Refused when the client is built.
    for result in [
        builder(&server).user_agent("a\nb").build().map(drop),
        CertificateDesk::builder()
            .user_agent("a\nb")
            .build()
            .map(drop),
    ] {
        assert!(
            matches!(result, Err(Error::InvalidRequest(_))),
            "{result:?}"
        );
    }
}
