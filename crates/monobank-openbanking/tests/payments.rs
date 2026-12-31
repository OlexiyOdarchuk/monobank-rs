//! Payments against a mock server. The answers are built from the examples of the spec
//! (`specs/openbanking.json`, `2026.11.10`).

// The clients here have no certificate, which takes `configure_reqwest_0_13` (see support).
#![cfg(feature = "reqwest-0_13")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use monobank_openbanking::consent::AccountReference;
use monobank_openbanking::payment::{
    CreatePaymentRequest, Creditor, CreditorIdType, Payee, PaymentProduct, TransactionStatus,
};
use monobank_openbanking::{
    AuthorisationId, Currency, Error, Iban, Money, PaymentId, Psu, RetryPolicy, ScaApproach,
    ScaStatus,
};
use serde_json::{Value, json};
use support::{
    assert_call, assert_no_psu, assert_only_headers, header, mount, nothing_sent, only_request,
    requests, setup, setup_with,
};

const PAYMENT: &str = "1234-wertiq-983";
const DEBTOR: &str = "UA973220010000026204373247216";
const CREDITOR: &str = "UA213223130000026007233566001";

fn payment() -> PaymentId {
    PaymentId::new(PAYMENT)
}

fn request() -> CreatePaymentRequest {
    CreatePaymentRequest::new(
        Psu::new("::ffff:203.0.113.7".parse().unwrap()).person(Iban::new(DEBTOR)),
        AccountReference::new(Iban::new(DEBTOR)).currency("UAH"),
        Payee::new(
            AccountReference::new(Iban::new(CREDITOR)).currency("UAH"),
            Creditor::new("Іваненко Іван", CreditorIdType::Rnrct, "3096889974"),
        ),
        Money::new(10_002, Currency::UAH),
    )
    .remittance_information("Оплата за послуги згідно рахунку 314415")
    .redirect_uri("https://example.com/redirect")
}

#[tokio::test]
async fn create_payment_sends_the_spec_request() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/v2/payments/credit-transfers",
        201,
        r#"{"transactionStatus":"RCVD","paymentId":"1234-wertiq-983",
            "_links":{"startAuthorisation":{"href":"/v2/payments/credit-transfers/1234-wertiq-983/authorisations"}}}"#,
        &[("ASPSP-SCA-Approach", "REDIRECT")],
    )
    .await;
    let created = client
        .create_payment(PaymentProduct::CreditTransfers, &request())
        .await
        .unwrap();
    assert_eq!(created.payment_id, payment());
    assert_eq!(created.transaction_status, TransactionStatus::Received);
    assert_eq!(created.sca_approach, Some(ScaApproach::Redirect));
    assert!(created.links.start_authorisation.is_some());

    let sent = only_request(&server).await;
    let body = assert_call(&sent, "POST", "/v2/payments/credit-transfers", None);
    assert_eq!(
        body,
        json!({
            "instructedAmount": {"currency": "UAH", "amount": "100.02"},
            "creditorAccount": {"iban": CREDITOR, "currency": "UAH"},
            "creditor": {"name": "Іваненко Іван", "creditorId": "3096889974", "creditorIdType": "RNRCT"},
            "debtorAccount": {"iban": DEBTOR, "currency": "UAH"},
            "remittanceInformationUnstructured": ["Оплата за послуги згідно рахунку 314415"]
        })
    );
    assert_eq!(header(&sent, "psu-ip-address"), Some("203.0.113.7"));
    assert_eq!(header(&sent, "psu-id"), Some(DEBTOR));
    assert_eq!(header(&sent, "psu-id-type"), Some("IBAN"));
    assert_eq!(
        header(&sent, "tpp-redirect-uri"),
        Some("https://example.com/redirect")
    );
    assert_only_headers(
        &sent,
        &[
            "psu-id",
            "psu-id-type",
            "psu-ip-address",
            "tpp-redirect-uri",
        ],
    );
}

#[tokio::test]
async fn create_payment_for_a_legal_entity() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/v2/payments/credit-transfers",
        201,
        r#"{"transactionStatus":"RCVD","paymentId":"1234-wertiq-983"}"#,
        &[("ASPSP-SCA-Approach", "DECOUPLED")],
    )
    .await;
    let request = CreatePaymentRequest::new(
        Psu::new("203.0.113.7".parse().unwrap()).corporate(Iban::new(DEBTOR)),
        AccountReference::new(Iban::new(DEBTOR)).currency("UAH"),
        Payee::new(
            AccountReference::new(Iban::new(CREDITOR)).currency("UAH"),
            Creditor::new("ТОВ \"Фінтех Сервіс\"", CreditorIdType::Usrc, "21133352"),
        ),
        Money::new(10_002, Currency::UAH),
    );
    let created = client
        .create_payment(PaymentProduct::CreditTransfers, &request)
        .await
        .unwrap();
    assert_eq!(created.sca_approach, Some(ScaApproach::Decoupled));
    let sent = only_request(&server).await;
    let body = assert_call(&sent, "POST", "/v2/payments/credit-transfers", None);
    assert_eq!(
        body["debtorAccount"],
        json!({"iban": DEBTOR, "currency": "UAH"})
    );
    assert_eq!(header(&sent, "psu-corporate-id"), Some(DEBTOR));
    assert_eq!(header(&sent, "psu-corporate-id-type"), Some("IBAN"));
    assert_eq!(header(&sent, "psu-ip-address"), Some("203.0.113.7"));
    assert_only_headers(
        &sent,
        &[
            "psu-corporate-id",
            "psu-corporate-id-type",
            "psu-ip-address",
        ],
    );
}

#[tokio::test]
async fn create_payment_minimal_and_instant() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/v2/payments/instant-credit-transfers",
        201,
        r#"{"transactionStatus":"RCVD","paymentId":"p"}"#,
        &[],
    )
    .await;
    let request = CreatePaymentRequest::new(
        Psu::new("8.8.8.8".parse().unwrap()),
        AccountReference::new(Iban::new(DEBTOR)),
        Payee::new(
            AccountReference::new(Iban::new(CREDITOR)),
            Creditor::new("ТОВ", CreditorIdType::Usrc, "21133352"),
        ),
        Money::new(1, Currency::USD),
    );
    let created = client
        .create_payment(PaymentProduct::InstantCreditTransfers, &request)
        .await
        .unwrap();
    assert_eq!(created.sca_approach, None);
    let sent = only_request(&server).await;
    let body = assert_call(&sent, "POST", "/v2/payments/instant-credit-transfers", None);
    assert_eq!(
        body["instructedAmount"],
        json!({"currency": "USD", "amount": "0.01"})
    );
    assert_eq!(body.get("remittanceInformationUnstructured"), None);
    assert_eq!(body["debtorAccount"], json!({"iban": DEBTOR}));
    assert_only_headers(&sent, &["psu-ip-address"]);
}

#[tokio::test]
async fn create_payment_refuses_bad_input_before_sending() {
    let (server, client) = setup().await;
    let psu = || Psu::new("8.8.8.8".parse().unwrap());
    let account = |iban: &str| AccountReference::new(Iban::new(iban));
    let creditor = || Creditor::new("ТОВ", CreditorIdType::Usrc, "21133352");
    let with_amount = |amount: Money| {
        CreatePaymentRequest::new(
            psu(),
            account(DEBTOR),
            Payee::new(account(CREDITOR), creditor()),
            amount,
        )
    };
    for bad in [
        with_amount(Money::new(0, Currency::UAH)),
        with_amount(Money::new(-5, Currency::UAH)),
        CreatePaymentRequest::new(
            psu(),
            account(""),
            Payee::new(account(CREDITOR), creditor()),
            Money::new(1, Currency::UAH),
        ),
        CreatePaymentRequest::new(
            psu(),
            account(DEBTOR),
            Payee::new(
                account(CREDITOR),
                Creditor::new("ТОВ", CreditorIdType::Usrc, "00000000"),
            ),
            Money::new(1, Currency::UAH),
        ),
        with_amount(Money::new(1, Currency::UAH)).remittance_information("x".repeat(421)),
        with_amount(Money::new(1, Currency::UAH)).remittance_information(""),
        CreatePaymentRequest::new(
            Psu::new("2001:db8::1".parse().unwrap()),
            account(DEBTOR),
            Payee::new(account(CREDITOR), creditor()),
            Money::new(1, Currency::UAH),
        ),
        // The spec's amount: at most 3 decimals and 14 integer digits.
        with_amount(Money::new(12_345, Currency::CLF)),
        with_amount(Money::new(10_000_000_000_000_000, Currency::UAH)),
        // The spec's currency: three capital letters.
        CreatePaymentRequest::new(
            psu(),
            account(DEBTOR).currency("uah"),
            Payee::new(account(CREDITOR), creditor()),
            Money::new(1, Currency::UAH),
        ),
        CreatePaymentRequest::new(
            psu(),
            account(DEBTOR),
            Payee::new(account(CREDITOR).currency("UAHX"), creditor()),
            Money::new(1, Currency::UAH),
        ),
        // `TPP-Redirect-URI` is `format: uri`.
        with_amount(Money::new(1, Currency::UAH)).redirect_uri("payment/done"),
        with_amount(Money::new(1, Currency::UAH)).redirect_uri("https://"),
        with_amount(Money::new(1, Currency::UAH)).redirect_uri("https:///payment/done"),
        with_amount(Money::new(1, Currency::UAH)).redirect_uri("https://example.com/%zz"),
        // `creditorIdType` is a closed enum.
        CreatePaymentRequest::new(
            psu(),
            account(DEBTOR),
            Payee::new(
                account(CREDITOR),
                Creditor::new("ТОВ", CreditorIdType::from("FUTURE"), "21133352"),
            ),
            Money::new(1, Currency::UAH),
        ),
        // `IBAN`: `[A-Z]{2,2}[0-9]{2,2}[a-zA-Z0-9]{1,30}`.
        CreatePaymentRequest::new(
            psu(),
            account(DEBTOR),
            Payee::new(account("UA21 3223 1300 0002 6007 2335 6600 1"), creditor()),
            Money::new(1, Currency::UAH),
        ),
        CreatePaymentRequest::new(
            psu(),
            account("UAXX3220010000026204373247216"),
            Payee::new(account(CREDITOR), creditor()),
            Money::new(1, Currency::UAH),
        ),
    ] {
        let result = client
            .create_payment(PaymentProduct::CreditTransfers, &bad)
            .await;
        assert!(matches!(result, Err(Error::InvalidRequest(_))), "{bad:?}");
    }
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn create_payment_is_never_repeated_and_reads_the_error() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount(
        &server,
        "POST",
        "/v2/payments/credit-transfers",
        500,
        r#"{"apiClientMessages":[{"category":"ERROR","code":"INTERNAL","text":"later"}]}"#,
        &[],
    )
    .await;
    let err = client
        .create_payment(PaymentProduct::CreditTransfers, &request())
        .await
        .unwrap_err();
    assert_eq!(err.api_error().unwrap().code(), Some("INTERNAL"));
    assert_eq!(requests(&server).await.len(), 1);

    // An empty 201 is not a payment without an id.
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/v2/payments/credit-transfers",
        201,
        "",
        &[],
    )
    .await;
    assert!(matches!(
        client
            .create_payment(PaymentProduct::CreditTransfers, &request())
            .await,
        Err(Error::Decode(_))
    ));
}

#[tokio::test]
async fn payment_status_and_payment() {
    let (server, client) = setup().await;
    let route = format!("/v2/payments/credit-transfers/{PAYMENT}");
    mount(
        &server,
        "GET",
        &format!("{route}/status"),
        200,
        r#"{"transactionStatus":"ACCC"}"#,
        &[],
    )
    .await;
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"transactionStatus":"ACSC","paymentId":"1234-wertiq-983",
            "instructedAmount":{"currency":"UAH","amount":"100.02"},
            "creditorAccount":{"iban":"UA213223130000026007233566001","currency":"UAH"},
            "creditor":{"name":"Іваненко Іван","creditorId":"3096889974","creditorIdType":"RNRCT"},
            "debtorAccount":{"iban":"UA973220010000026204373247216","currency":"UAH"}}"#,
        &[],
    )
    .await;
    let status = client
        .payment_status(PaymentProduct::CreditTransfers, &payment())
        .await
        .unwrap();
    assert!(status.is_final());
    let read = client
        .payment(PaymentProduct::CreditTransfers, &payment())
        .await
        .unwrap();
    assert_eq!(
        read.transaction_status,
        TransactionStatus::AcceptedSettlementCompleted
    );
    assert_eq!(
        read.instructed_amount.as_ref().unwrap().money(),
        Some(Money::new(10_002, Currency::UAH))
    );
    let creditor = read.creditor.as_ref().unwrap();
    assert_eq!(creditor.name.as_deref(), Some("Іваненко Іван"));
    assert_eq!(creditor.creditor_id.as_deref(), Some("3096889974"));
    assert_eq!(creditor.creditor_id_type, Some(CreditorIdType::Rnrct));
    let debug = format!("{read:?}");
    for hidden in ["3096889974", "Іваненко", "26007233566001"] {
        assert!(!debug.contains(hidden), "{debug}");
    }
    let sent = requests(&server).await;
    assert_call(&sent[0], "GET", &format!("{route}/status"), None);
    assert_call(&sent[1], "GET", &route, None);
    for request in &sent {
        assert_no_psu(request);
    }
}

#[tokio::test]
async fn a_partial_creditor_in_the_payment_decodes() {
    let (server, client) = setup().await;
    let route = format!("/v2/payments/credit-transfers/{PAYMENT}");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"transactionStatus":"ACCC","paymentId":"1234-wertiq-983",
            "creditor":{"name":"Іваненко Іван"}}"#,
        &[],
    )
    .await;
    let read = client
        .payment(PaymentProduct::CreditTransfers, &payment())
        .await
        .unwrap();
    let creditor = read.creditor.as_ref().unwrap();
    assert_eq!(creditor.name.as_deref(), Some("Іваненко Іван"));
    assert_eq!(creditor.creditor_id, None);
    assert_eq!(creditor.creditor_id_type, None);

    for (body, check) in [
        (
            r#"{"creditorId":"3096889974","creditorIdType":"RNRCT"}"#,
            (None, Some("3096889974"), Some(CreditorIdType::Rnrct)),
        ),
        (
            r#"{"name":null,"creditorId":null,"creditorIdType":"FUTURE"}"#,
            (
                None,
                None,
                Some(CreditorIdType::Unknown("FUTURE".to_owned())),
            ),
        ),
        (r"{}", (None, None, None)),
    ] {
        server.reset().await;
        mount(
            &server,
            "GET",
            &route,
            200,
            &format!(
                r#"{{"transactionStatus":"ACCC","paymentId":"1234-wertiq-983","creditor":{body}}}"#
            ),
            &[],
        )
        .await;
        let read = client
            .payment(PaymentProduct::CreditTransfers, &payment())
            .await
            .unwrap();
        let creditor = read.creditor.unwrap();
        assert_eq!(
            (
                creditor.name.as_deref(),
                creditor.creditor_id.as_deref(),
                creditor.creditor_id_type,
            ),
            check,
            "{body}"
        );
    }
}

#[tokio::test]
async fn cancel_payment_takes_204() {
    let (server, client) = setup().await;
    let route = format!("/v2/payments/instant-credit-transfers/{PAYMENT}");
    mount(&server, "DELETE", &route, 204, "", &[]).await;
    client
        .cancel_payment(PaymentProduct::InstantCreditTransfers, &payment())
        .await
        .unwrap();
    let sent = only_request(&server).await;
    assert_eq!(assert_call(&sent, "DELETE", &route, None), Value::Null);
    assert_no_psu(&sent);
}

#[tokio::test]
async fn start_payment_authorisation_with_and_without_preference() {
    let (server, client) = setup().await;
    let route = format!("/v2/payments/credit-transfers/{PAYMENT}/authorisations");
    let location = format!("https://ob.example/ext{route}/auth-1");
    mount(
        &server,
        "POST",
        &route,
        201,
        r#"{"scaStatus":"started","authorisationId":"auth-1",
            "_links":{"scaStatus":{"href":"/v2/payments/credit-transfers/1234-wertiq-983/authorisations/auth-1"}}}"#,
        &[("ASPSP-SCA-Approach", "DECOUPLED"), ("Location", &location)],
    )
    .await;
    let started = client
        .start_payment_authorisation(
            PaymentProduct::CreditTransfers,
            &payment(),
            Some(ScaApproach::Decoupled),
        )
        .await
        .unwrap();
    assert_eq!(started.authorisation_id, AuthorisationId::new("auth-1"));
    assert_eq!(started.sca_status, ScaStatus::Started);
    assert_eq!(started.sca_approach, Some(ScaApproach::Decoupled));
    assert_eq!(
        started.location.as_ref().map(|l| l.href.as_str()),
        Some(location.as_str())
    );
    assert_eq!(started.links.sca_redirect, None);
    client
        .start_payment_authorisation(PaymentProduct::CreditTransfers, &payment(), None)
        .await
        .unwrap();

    let sent = requests(&server).await;
    assert_eq!(assert_call(&sent[0], "POST", &route, None), Value::Null);
    assert_eq!(
        header(&sent[0], "tpp-sca-approach-preference"),
        Some("DECOUPLED")
    );
    assert_only_headers(&sent[0], &["tpp-sca-approach-preference"]);
    assert_no_psu(&sent[1]);

    // The spec allows only REDIRECT and DECOUPLED.
    let (server, client) = setup().await;
    let refused = client
        .start_payment_authorisation(
            PaymentProduct::CreditTransfers,
            &payment(),
            Some(ScaApproach::from("EMBEDDED")),
        )
        .await;
    assert!(
        matches!(refused, Err(Error::InvalidRequest(_))),
        "{refused:?}"
    );
    assert!(nothing_sent(&server).await);

    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    mount(&server, "POST", &route, 502, "", &[]).await;
    assert!(
        client
            .start_payment_authorisation(PaymentProduct::CreditTransfers, &payment(), None)
            .await
            .is_err()
    );
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn payment_authorisations_and_their_status() {
    let (server, client) = setup().await;
    let route = format!("/v2/payments/credit-transfers/{PAYMENT}/authorisations");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"authorisationIds":["auth-1","auth-2"]}"#,
        &[],
    )
    .await;
    mount(
        &server,
        "GET",
        &format!("{route}/auth-2"),
        200,
        r#"{"scaStatus":"finalised"}"#,
        &[],
    )
    .await;
    let ids = client
        .payment_authorisations(PaymentProduct::CreditTransfers, &payment())
        .await
        .unwrap();
    assert_eq!(
        ids,
        [
            AuthorisationId::new("auth-1"),
            AuthorisationId::new("auth-2")
        ]
    );
    let status = client
        .payment_authorisation_status(PaymentProduct::CreditTransfers, &payment(), &ids[1])
        .await
        .unwrap();
    assert_eq!(status, ScaStatus::Finalised);
    let sent = requests(&server).await;
    assert_call(&sent[0], "GET", &route, None);
    assert_call(&sent[1], "GET", &format!("{route}/auth-2"), None);
    for request in &sent {
        assert_no_psu(request);
    }

    let (server, client) = setup().await;
    assert!(matches!(
        client
            .payment_authorisation_status(
                PaymentProduct::CreditTransfers,
                &payment(),
                &AuthorisationId::new(".."),
            )
            .await,
        Err(Error::InvalidRequest(_))
    ));
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn reads_of_a_payment_are_repeated() {
    let (server, client) = setup_with(|b| b.retry(RetryPolicy::default())).await;
    let route = format!("/v2/payments/credit-transfers/{PAYMENT}/status");
    wiremock::Mock::given(wiremock::matchers::path(route.as_str()))
        .respond_with(wiremock::ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"{"transactionStatus":"RJCT"}"#,
        &[],
    )
    .await;
    let status = client
        .payment_status(PaymentProduct::CreditTransfers, &payment())
        .await
        .unwrap();
    assert_eq!(status, TransactionStatus::Rejected);
    assert_eq!(requests(&server).await.len(), 2);
}

#[tokio::test]
async fn a_blank_payment_id_is_refused_before_sending() {
    let (server, client) = setup().await;
    let error = client
        .payment_status(PaymentProduct::CreditTransfers, &PaymentId::new(" \t"))
        .await
        .unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
    assert!(nothing_sent(&server).await);
}

/// The spec requires no `iban` in `debtorAccount`. The payee's account without one
/// names nobody to pay, so it is still refused.
#[test]
fn a_payer_without_an_iban_is_sent_and_a_payee_without_one_is_not() {
    let payment = |debtor, creditor| {
        monobank_openbanking::calls::create_payment(
            PaymentProduct::CreditTransfers,
            &CreatePaymentRequest::new(
                Psu::new("8.8.8.8".parse().unwrap()),
                debtor,
                Payee::new(
                    creditor,
                    Creditor::new("ТОВ", CreditorIdType::Usrc, "21133352"),
                ),
                Money::new(1, Currency::UAH),
            ),
        )
    };
    let creditor = || AccountReference::new(Iban::new(CREDITOR));
    for (debtor, expected) in [
        (AccountReference::without_iban(), serde_json::json!({})),
        (
            AccountReference::without_iban().currency("UAH"),
            serde_json::json!({"currency": "UAH"}),
        ),
    ] {
        let call = payment(debtor, creditor()).unwrap();
        let body: Value = serde_json::from_slice(call.request().body_bytes().unwrap()).unwrap();
        assert_eq!(body["debtorAccount"], expected);
    }
    let result = payment(creditor(), AccountReference::without_iban());
    assert!(matches!(result, Err(Error::InvalidRequest(_))));
}

/// The payer's account goes to `debtorAccount`, the payee's to `creditorAccount`.
#[test]
fn the_payees_account_goes_with_the_payee() {
    let call =
        monobank_openbanking::calls::create_payment(PaymentProduct::CreditTransfers, &request())
            .unwrap();
    let body: Value = serde_json::from_slice(call.request().body_bytes().unwrap()).unwrap();
    assert_eq!(body["debtorAccount"]["iban"], DEBTOR);
    assert_eq!(body["creditorAccount"]["iban"], CREDITOR);
}
