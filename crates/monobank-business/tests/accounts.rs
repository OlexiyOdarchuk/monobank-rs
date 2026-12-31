//! Accounts, the statement and payments against a mock server. The answers are built
//! from the examples of corp-api's spec (1.0.2) unless a test says otherwise.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

mod support;

use std::time::Duration;

use futures_util::TryStreamExt;
use jiff::Timestamp;
use jiff::civil::date;
use monobank_business::payments::{PaymentReceiver, PaymentRequest, PaymentState, UltimateDebit};
use monobank_business::statement::{
    OperationStatus, PaymentLookup, StatementDirection, StatementQuery,
};
use monobank_business::{
    Currency, Error, ExternalReference, Iban, IdempotencyKey, Money, PaymentId, RetryPolicy,
};
use serde_json::json;
use support::{
    assert_call, assert_keyed_call, body, idempotency_key, mount, nothing_sent, only_request,
    pairs, query, requests, setup, setup_with,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

const IBAN: &str = "UA293220010000026002700000002";

const ACCOUNT: &str =
    r#"{"iban": "UA293220010000026002700000002", "currency": 980, "balance": 42.0}"#;

const STATEMENT_ITEM: &str = r#"{
 "id": "ea4f9218-d134-431a-9169-88acab4454c9",
 "externalReference": "my-own-pretty-external-reference",
 "time": 1719472805,
 "completedTime": 1719577881,
 "description": "Оплата за щось цікаве 😊",
 "amount": 12345,
 "currencyCode": "980",
 "receiptId": "XXXX-XXXX-XXXX-XXXX",
 "counterEdrpou": 21133352,
 "counterIban": "UA293220010000026000000000001",
 "counterName": "ТОВАРИСТВО З ОБМЕЖЕНОЮ ВІДПОВІДАЛЬНІСТЮ ...",
 "reverse": false,
 "status": "DONE",
 "ultimateDebit": {"name": "ТОВАРИСТВО З ОБМЕЖЕНОЮ ВІДПОВІДАЛЬНІСТЮ ПРИКЛАД", "idCode": "3096889974"}
}"#;

fn iban() -> Iban {
    Iban::new(IBAN)
}

fn quick_retries() -> RetryPolicy {
    RetryPolicy::default().base_delay(Duration::from_millis(1))
}

#[tokio::test]
async fn accounts_decode_the_spec_example() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/accounts",
        200,
        &format!("[{ACCOUNT}]"),
    )
    .await;

    let accounts = client.accounts().await.unwrap();

    assert_call(&only_request(&server).await, "GET", "/ext/v1/accounts");
    assert_eq!(accounts.len(), 1);
    let account = &accounts[0];
    assert_eq!(account.iban.as_str(), IBAN);
    assert_eq!(account.currency, Some(Currency::UAH));
    assert_eq!(account.balance.as_str(), "42.0");
    assert_eq!(
        account.balance_money().unwrap(),
        Money::new(42_00, Currency::UAH)
    );
}

#[tokio::test]
async fn a_balance_keeps_every_digit() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/accounts/{IBAN}");
    let body = r#"{"iban": "UA293220010000026002700000002", "currency": 980, "balance": 92233720368547.75}"#;
    mount(&server, "GET", &route, 200, body).await;

    let account = client.account(&iban()).await.unwrap();

    assert_call(&only_request(&server).await, "GET", &route);
    assert_eq!(
        account.balance_money().unwrap(),
        Money::new(9_223_372_036_854_775, Currency::UAH)
    );
}

#[tokio::test]
async fn balances_send_the_dates() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/accounts/{IBAN}/balances");
    mount(
        &server,
        "GET",
        &route,
        200,
        r#"[{"date": "2026-01-15", "balance": 47.42, "isFinal": false}]"#,
    )
    .await;

    let days = client
        .account_balances(&iban(), date(2026, 1, 1), date(2026, 1, 31))
        .await
        .unwrap();

    let request = only_request(&server).await;
    assert_call(&request, "GET", &route);
    assert_eq!(
        query(&request),
        pairs(&[("dateFrom", "2026-01-01"), ("dateTo", "2026-01-31")])
    );
    assert_eq!(days[0].date, Some(date(2026, 1, 15)));
    assert!(!days[0].is_final);
    assert_eq!(
        days[0].balance_in(Currency::UAH).unwrap(),
        Money::new(4742, Currency::UAH)
    );

    let refused = client
        .account_balances(&iban(), date(2026, 2, 1), date(2026, 1, 31))
        .await;
    assert!(matches!(refused, Err(Error::InvalidRequest(_))));
}

#[tokio::test]
async fn errors_never_carry_the_iban() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/accounts/{IBAN}");
    mount(
        &server,
        "GET",
        &route,
        404,
        r#"{"errorCode": "NOT_FOUND", "errorDescription": "not found"}"#,
    )
    .await;
    let not_found = client.account(&iban()).await.unwrap_err();
    for text in [not_found.to_string(), format!("{not_found:?}")] {
        assert!(!text.contains("2600270"), "{text}");
    }

    // A broken answer: the decode error names the route template, not the path.
    let route = format!("/ext/v1/accounts/{IBAN}/balances");
    mount(&server, "GET", &route, 200, r#"{"nope": 1}"#).await;
    let broken = client
        .account_balances(&iban(), date(2026, 1, 1), date(2026, 1, 2))
        .await
        .unwrap_err();
    assert!(matches!(broken, Error::Decode(_)));
    for text in [broken.to_string(), format!("{broken:?}")] {
        assert!(!text.contains("2600270"), "{text}");
        assert!(!text.contains("2026-01-01"), "{text}");
    }
}

#[tokio::test]
async fn statement_sends_the_period_and_decodes_the_example() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/statement/{IBAN}/1719400000/1719500000");
    mount(&server, "GET", &route, 200, &format!("[{STATEMENT_ITEM}]")).await;

    let query_ = StatementQuery::since(Timestamp::from_second(1_719_400_000).unwrap())
        .to(Timestamp::from_second(1_719_500_000).unwrap())
        .limit(500)
        .direction(StatementDirection::Up);
    let rows = client.statement(&iban(), &query_).await.unwrap();

    let request = only_request(&server).await;
    assert_call(&request, "GET", &route);
    assert_eq!(
        query(&request),
        pairs(&[("direction", "UP"), ("limit", "500")])
    );
    let row = &rows[0];
    assert_eq!(row.id.as_str(), "ea4f9218-d134-431a-9169-88acab4454c9");
    assert_eq!(
        row.external_reference.as_ref().unwrap().as_str(),
        "my-own-pretty-external-reference"
    );
    assert_eq!(row.time.as_second(), 1_719_472_805);
    assert_eq!(row.completed_time.unwrap().as_second(), 1_719_577_881);
    assert_eq!(row.amount(), Some(Money::new(12345, Currency::UAH)));
    assert_eq!(row.counter_edrpou.as_deref(), Some("21133352"));
    assert_eq!(
        row.counter_iban.as_ref().unwrap().as_str(),
        "UA293220010000026000000000001"
    );
    assert_eq!(row.status, Some(OperationStatus::Done));
    assert!(!row.reverse);
    let payer = row.ultimate_debit.as_ref().unwrap();
    assert_eq!(payer.id_code.as_deref(), Some("3096889974"));

    let debug = format!("{row:?} {row:#?}");
    for private in [
        "Оплата",
        "ТОВАРИСТВО",
        "3096889974",
        "21133352",
        "XXXX-XXXX-XXXX-XXXX",
    ] {
        assert!(!debug.contains(private), "{private} in {debug}");
    }
}

#[tokio::test]
async fn statement_without_an_end_leaves_out_the_to_segment() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/statement/{IBAN}/1719400000");
    mount(&server, "GET", &route, 200, "[]").await;

    let query_ = StatementQuery::since(Timestamp::from_second(1_719_400_000).unwrap());
    assert!(client.statement(&iban(), &query_).await.unwrap().is_empty());

    let request = only_request(&server).await;
    assert_call(&request, "GET", &route);
    assert!(query(&request).is_empty());
}

#[tokio::test]
async fn statement_reads_the_letter_currency_code_too() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/statement/{IBAN}/1/2");
    let row = STATEMENT_ITEM.replace(r#""currencyCode": "980""#, r#""currencyCode": "UAH""#);
    mount(&server, "GET", &route, 200, &format!("[{row}]")).await;

    let query_ = StatementQuery::since(Timestamp::from_second(1).unwrap())
        .to(Timestamp::from_second(2).unwrap());
    let rows = client.statement(&iban(), &query_).await.unwrap();
    assert_eq!(rows[0].currency_code, Some(Currency::UAH));
}

#[tokio::test]
async fn an_odd_row_does_not_fail_the_page() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/statement/{IBAN}/1/2");
    let odd = r#"{"id": "odd-1", "time": 1, "amount": 5, "currencyCode": "XYZ1"}"#;
    mount(
        &server,
        "GET",
        &route,
        200,
        &format!("[{STATEMENT_ITEM}, {odd}]"),
    )
    .await;

    let query_ = StatementQuery::since(Timestamp::from_second(1).unwrap())
        .to(Timestamp::from_second(2).unwrap());
    let rows = client.statement(&iban(), &query_).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].currency_code, None);
    assert_eq!(rows[1].status, None);
    assert_eq!(rows[1].amount(), None);
}

#[tokio::test]
async fn statement_refuses_bad_queries_before_sending() {
    let (server, client) = setup().await;
    let from = Timestamp::from_second(1_719_400_000).unwrap();
    for query_ in [
        StatementQuery::since(from).limit(0),
        StatementQuery::since(from).limit(501),
        StatementQuery::since(from).to(Timestamp::from_second(1_719_399_999).unwrap()),
        StatementQuery::since(Timestamp::from_second(-1).unwrap()),
        // One second (`from == to`): go-monobank-sdk saw the bank refuse it with 400.
        StatementQuery::since(from).to(from),
        // A later `to` in the same second reaches the wire as the same number.
        StatementQuery::since(from).to(Timestamp::new(1_719_400_000, 500_000_000).unwrap()),
    ] {
        let refused = client.statement(&iban(), &query_).await;
        assert!(
            matches!(refused, Err(Error::InvalidRequest(_))),
            "{query_:?}"
        );
    }
    assert!(
        client
            .statement(&Iban::new(""), &StatementQuery::since(from))
            .await
            .is_err()
    );
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn statement_sends_a_period_of_two_seconds() {
    let (server, client) = setup().await;
    let route = format!("/ext/v1/statement/{IBAN}/1719400000/1719400001");
    mount(&server, "GET", &route, 200, "[]").await;
    let from = Timestamp::from_second(1_719_400_000).unwrap();
    let query_ = StatementQuery::since(from).to(Timestamp::from_second(1_719_400_001).unwrap());
    assert!(client.statement(&iban(), &query_).await.unwrap().is_empty());
}

#[tokio::test]
async fn statement_stream_asks_for_full_pages() {
    let (server, client) = setup().await;
    // One second more on each side: right whether or not the bank includes the bounds.
    let route = format!("/ext/v1/statement/{IBAN}/1719399999/1719500001");
    mount(&server, "GET", &route, 200, &format!("[{STATEMENT_ITEM}]")).await;

    let rows: Vec<_> = client
        .statement_stream(
            &iban(),
            Timestamp::from_second(1_719_400_000).unwrap(),
            Some(Timestamp::from_second(1_719_500_000).unwrap()),
        )
        .try_collect()
        .await
        .unwrap();

    assert_eq!(rows.len(), 1);
    let request = only_request(&server).await;
    assert_call(&request, "GET", &route);
    assert_eq!(query(&request), pairs(&[("limit", "500")]));
}

#[tokio::test]
async fn statement_payment_by_id_or_reference() {
    let (server, client) = setup().await;
    mount(&server, "GET", "/ext/v1/statement", 200, STATEMENT_ITEM).await;

    let by_id = client
        .statement_payment(&PaymentLookup::Id(PaymentId::new(
            "ea4f9218-d134-431a-9169-88acab4454c9",
        )))
        .await
        .unwrap();
    let by_reference = client
        .statement_payment(&ExternalReference::new("my-own-pretty-external-reference").into())
        .await
        .unwrap();
    assert_eq!(by_id, by_reference);

    let sent = requests(&server).await;
    assert_eq!(sent.len(), 2);
    assert_call(&sent[0], "GET", "/ext/v1/statement");
    assert_eq!(
        query(&sent[0]),
        pairs(&[("id", "ea4f9218-d134-431a-9169-88acab4454c9")])
    );
    assert_eq!(
        query(&sent[1]),
        pairs(&[("externalReference", "my-own-pretty-external-reference")])
    );
}

fn payment() -> PaymentRequest {
    PaymentRequest::new(
        Iban::new("UA293220010000026000000000001"),
        PaymentReceiver::new(
            Iban::new("UA213223130000026007233566001"),
            "21133352",
            "ТОВ \"Приклад\"",
        ),
        "Оплата за рахунком 42, без ПДВ",
        Money::new(150_000, Currency::UAH),
    )
}

#[tokio::test]
async fn prepare_payment_sends_the_body_and_the_key() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v1/payment/prepare",
        200,
        r#"{"id": "pay-1"}"#,
    )
    .await;

    let key: IdempotencyKey = "invoice-42-attempt".parse().unwrap();
    let request = payment()
        .pay_code("101")
        .additional_info("за грудень 2026")
        .external_reference(ExternalReference::new("invoice-42"))
        .ultimate_debit(UltimateDebit::new("3096889974", "Петренко Петро"));
    let prepared = client.prepare_payment(&request, &key).await.unwrap();
    assert_eq!(prepared.id.as_str(), "pay-1");

    let sent = only_request(&server).await;
    assert_keyed_call(
        &sent,
        "POST",
        "/ext/v1/payment/prepare",
        "invoice-42-attempt",
    );
    assert_eq!(
        body(&sent),
        json!({
            "senderIban": "UA293220010000026000000000001",
            "receiver": {
                "iban": "UA213223130000026007233566001",
                "edrpou": "21133352",
                "name": "ТОВ \"Приклад\"",
            },
            "destination": "Оплата за рахунком 42, без ПДВ",
            "amount": 150000,
            "currency": "980",
            "payCode": "101",
            "additionalInfo": "за грудень 2026",
            "externalReference": "invoice-42",
            "ultimateDebit": {"id": "3096889974", "name": "Петренко Петро"},
        })
    );
}

#[tokio::test]
async fn an_empty_answer_to_prepare_is_not_a_success() {
    for answer in ["", "{}", "null"] {
        let (server, client) = setup().await;
        mount(&server, "POST", "/ext/v1/payment/prepare", 200, answer).await;
        let key = IdempotencyKey::new().unwrap();
        let error = client.prepare_payment(&payment(), &key).await.unwrap_err();
        assert!(matches!(error, Error::Decode(_)), "{answer:?}: {error:?}");
    }
}

#[tokio::test]
async fn prepare_payment_is_repeated_with_the_same_key() {
    let (server, client) = setup_with(|b| b.retry(quick_retries())).await;
    Mock::given(method("POST"))
        .and(path("/ext/v1/payment/prepare"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(
        &server,
        "POST",
        "/ext/v1/payment/prepare",
        200,
        r#"{"id": "pay-1"}"#,
    )
    .await;

    let key = IdempotencyKey::new().unwrap();
    client.prepare_payment(&payment(), &key).await.unwrap();

    let sent = requests(&server).await;
    assert_eq!(sent.len(), 2);
    assert_eq!(idempotency_key(&sent[0]), idempotency_key(&sent[1]));
    assert_eq!(idempotency_key(&sent[0]).as_deref(), Some(key.as_str()));
}

#[tokio::test]
async fn prepare_payment_refuses_bad_amounts_and_currencies_before_sending() {
    let (server, client) = setup().await;
    let key = IdempotencyKey::new().unwrap();
    let amounts = [
        Money::new(0, Currency::UAH),
        Money::new(-1, Currency::UAH),
        Money::new(10_000_000_001, Currency::UAH),
        Money::new(100, Currency::USD),
    ];
    for amount in amounts {
        let request = PaymentRequest::new(
            Iban::new("UA293220010000026000000000001"),
            PaymentReceiver::new(
                Iban::new("UA213223130000026007233566001"),
                "21133352",
                "ТОВ",
            ),
            "Оплата за рахунком",
            amount,
        );
        let refused = client.prepare_payment(&request, &key).await;
        assert!(
            matches!(refused, Err(Error::InvalidRequest(_))),
            "{amount:?}"
        );
    }
    assert!(nothing_sent(&server).await);
}

#[tokio::test]
async fn payment_state_by_id_and_by_reference() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/payment/pay-1/state",
        200,
        r#"{"id": "pay-1", "state": "DRAFT"}"#,
    )
    .await;
    mount(
        &server,
        "GET",
        "/ext/v1/payment/state",
        200,
        r#"{"id": "pay-1", "state": "IN_STATEMENT"}"#,
    )
    .await;

    let by_id = client
        .payment_state(&PaymentId::new("pay-1"))
        .await
        .unwrap();
    assert_eq!(by_id.state, PaymentState::Draft);
    let by_reference = client
        .payment_state_by_reference(&ExternalReference::new("invoice-42"))
        .await
        .unwrap();
    assert_eq!(by_reference.state, PaymentState::InStatement);
    assert_eq!(by_reference.id.unwrap().as_str(), "pay-1");

    let sent = requests(&server).await;
    assert_call(&sent[0], "GET", "/ext/v1/payment/pay-1/state");
    assert!(query(&sent[0]).is_empty());
    assert_call(&sent[1], "GET", "/ext/v1/payment/state");
    assert_eq!(
        query(&sent[1]),
        pairs(&[("externalReference", "invoice-42")])
    );
}

#[tokio::test]
async fn an_unknown_payment_state_still_decodes() {
    let (server, client) = setup().await;
    mount(
        &server,
        "GET",
        "/ext/v1/payment/pay-1/state",
        200,
        r#"{"id": "pay-1", "state": "SOMETHING_NEW"}"#,
    )
    .await;
    let status = client
        .payment_state(&PaymentId::new("pay-1"))
        .await
        .unwrap();
    assert_eq!(status.state.as_str(), "SOMETHING_NEW");
}

/// Each text of `CreatePaymentRequest` with a length in the corp-api spec, with its
/// limits in characters and the name the error must give.
#[tokio::test]
async fn prepare_payment_checks_text_lengths_before_sending() {
    type Set = fn(String) -> PaymentRequest;
    fn with_destination(text: String) -> PaymentRequest {
        PaymentRequest::new(
            iban(),
            PaymentReceiver::new(iban(), "21133352", "ТОВ"),
            text,
            Money::new(100, Currency::UAH),
        )
    }
    let fields: [(&str, usize, usize, Set); 5] = [
        ("destination", 6, 420, with_destination),
        ("payCode", 3, 3, |text| payment().pay_code(text)),
        ("additionalInfo", 6, 130, |text| {
            payment().additional_info(text)
        }),
        ("externalReference", 3, 256, |text| {
            payment().external_reference(ExternalReference::new(text))
        }),
        ("ultimateDebit.name", 3, 240, |text| {
            payment().ultimate_debit(UltimateDebit::new("3096889974", text))
        }),
    ];
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v1/payment/prepare",
        200,
        r#"{"id": "pay-1"}"#,
    )
    .await;
    let key = IdempotencyKey::new().unwrap();
    let mut sent = 0;
    // `я` and the emoji take 2 and 4 bytes: characters count, not bytes.
    for letter in ["a", "я", "😊"] {
        for (field, min, max, set) in fields {
            for length in [min - 1, max + 1] {
                let error = client
                    .prepare_payment(&set(letter.repeat(length)), &key)
                    .await
                    .unwrap_err();
                assert!(
                    matches!(error, Error::InvalidRequest(_)) && error.to_string().contains(field),
                    "{field} of {length} {letter}: {error:?}"
                );
            }
            for length in [min, max] {
                client
                    .prepare_payment(&set(letter.repeat(length)), &key)
                    .await
                    .unwrap_or_else(|error| panic!("{field} of {length} {letter}: {error:?}"));
                sent += 1;
            }
        }
    }
    assert_eq!(requests(&server).await.len(), sent);
}

/// `PaymentRequestReceiver` requires `iban`, `edrpou` and `name`, and `UltimateDebitDto`
/// requires `id`: a blank one is refused, naming the field, instead of a vague 400.
#[tokio::test]
async fn prepare_payment_refuses_blank_required_texts_before_sending() {
    type Make = fn(&str) -> PaymentRequest;
    fn with_receiver(receiver: PaymentReceiver) -> PaymentRequest {
        PaymentRequest::new(
            iban(),
            receiver,
            "Оплата за рахунком 42, без ПДВ",
            Money::new(150_000, Currency::UAH),
        )
    }
    let fields: [(&str, Make); 4] = [
        ("receiver.iban", |blank| {
            with_receiver(PaymentReceiver::new(Iban::new(blank), "21133352", "ТОВ"))
        }),
        ("receiver.edrpou", |blank| {
            with_receiver(PaymentReceiver::new(iban(), blank, "ТОВ"))
        }),
        ("receiver.name", |blank| {
            with_receiver(PaymentReceiver::new(iban(), "21133352", blank))
        }),
        ("ultimateDebit.id", |blank| {
            payment().ultimate_debit(UltimateDebit::new(blank, "Петренко Петро"))
        }),
    ];
    let (server, client) = setup().await;
    let key = IdempotencyKey::new().unwrap();
    for (field, make) in fields {
        for blank in ["", " ", "\t\n"] {
            let error = client
                .prepare_payment(&make(blank), &key)
                .await
                .unwrap_err();
            assert!(
                matches!(error, Error::InvalidRequest(_)) && error.to_string().contains(field),
                "{field} {blank:?}: {error:?}"
            );
        }
    }
    assert!(nothing_sent(&server).await);
}

/// The spec gives `additionalInfo` as the pattern `.{6,130}`, where `.` matches no
/// line break.
#[tokio::test]
async fn prepare_payment_refuses_a_line_break_in_additional_info() {
    let (server, client) = setup().await;
    let key = IdempotencyKey::new().unwrap();
    for line_break in ["\n", "\r", "\u{2028}", "\u{2029}"] {
        let request = payment().additional_info(format!("за грудень{line_break}2026"));
        let error = client.prepare_payment(&request, &key).await.unwrap_err();
        assert!(
            matches!(error, Error::InvalidRequest(_))
                && error.to_string().contains("additionalInfo"),
            "{line_break:?}: {error:?}"
        );
    }
    assert!(nothing_sent(&server).await);
}

/// U+0085 is a line break to Java's `.` but not to ECMAScript's: the SDK leaves it to
/// the bank.
#[tokio::test]
async fn prepare_payment_sends_additional_info_with_a_next_line_character() {
    let (server, client) = setup().await;
    mount(
        &server,
        "POST",
        "/ext/v1/payment/prepare",
        200,
        r#"{"id": "pay-1"}"#,
    )
    .await;
    let key = IdempotencyKey::new().unwrap();
    let request = payment().additional_info("за грудень\u{85}2026");

    client.prepare_payment(&request, &key).await.unwrap();

    assert_eq!(
        body(&only_request(&server).await)["additionalInfo"],
        "за грудень\u{85}2026"
    );
}

#[tokio::test]
async fn metadata_only_uses_the_successful_attempt() {
    let (server, client) = setup_with(|b| b.retry(quick_retries())).await;
    Mock::given(method("GET"))
        .and(path("/ext/v1/accounts"))
        .respond_with(ResponseTemplate::new(503).insert_header("x-rate-limit-remaining", "12"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount(&server, "GET", "/ext/v1/accounts", 200, "[]").await;
    let response = client
        .execute_with_metadata(monobank_business::calls::accounts().unwrap())
        .await
        .unwrap();
    assert_eq!(requests(&server).await.len(), 2);
    assert_eq!(response.rate_limit_remaining, None);
}
