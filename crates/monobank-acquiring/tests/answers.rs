//! What an answer must have and what may be missing or unreadable in it, for every call:
//! an answer to a call that changes something needs its id and status, a row of money
//! also amount and currency; the rest is optional (issue #454). Read through the pure
//! calls, which both clients run.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside them"
)]

mod support;

use std::fmt::Debug;

use monobank_acquiring::invoice::{
    CancelRequest, CardData, CardNumberType, DirectPaymentRequest, FinalizeRequest, Invoice,
    InvoiceRequest, PaymentResult, SyncCardData, SyncPaymentRequest, SyncPaymentSource,
};
use monobank_acquiring::merchant::StatementQuery;
use monobank_acquiring::monopay::{MonopayKeyId, MonopayKeyImport};
use monobank_acquiring::order::{BasketItem, MerchantPaymInfo};
use monobank_acquiring::pos::{CancelRef, PosCancelRequest, Rrn};
use monobank_acquiring::qr::QrId;
use monobank_acquiring::subscription::{
    Interval, SubscriptionId, SubscriptionListQuery, SubscriptionPaymentsQuery,
    SubscriptionRequest, SubscriptionWebhooks,
};
use monobank_acquiring::t2p::ExternalPaymentId;
use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Currency, Decimal, DecodeError, Email, Error, InitiationKind, InvoiceId, Money,
    Result, Timestamp, WalletId, calls,
};
use monobank_core::{Answer, Call, Headers, StatusCode};

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

fn id() -> InvoiceId {
    InvoiceId::new("p2_9ZgpZVsl3")
}

fn since() -> Timestamp {
    "2026-01-01T00:00:00Z".parse().unwrap()
}

/// Reads `body` as the 200 answer to `call`.
fn read<T>(call: Result<Call<T>>, body: &(impl AsRef<[u8]> + ?Sized)) -> Result<T> {
    answered(call, 200, body)
}

fn refused<T: Debug>(call: Result<Call<T>>, body: &str) -> DecodeError {
    match read(call, body) {
        Err(Error::Decode(e)) => e,
        other => panic!("{body}: {other:?}"),
    }
}

fn direct() -> Result<Call<PaymentResult>> {
    let card = CardData::new("4242424242424242", "0642", "123");
    calls::payment_direct(&DirectPaymentRequest::new(uah(4200), card))
}

fn by_token() -> Result<Call<PaymentResult>> {
    calls::wallet_payment(&WalletPaymentRequest::new(
        WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
        uah(4200),
        InitiationKind::Merchant,
    ))
}

fn sync() -> Result<Call<Invoice>> {
    let card = SyncCardData::new("4242424242424242", CardNumberType::Fpan, "0642", "05");
    calls::sync_payment(&SyncPaymentRequest::new(
        uah(4200),
        SyncPaymentSource::Card(card),
    ))
}

fn create() -> Result<Call<monobank_acquiring::invoice::CreatedInvoice>> {
    calls::create_invoice(&InvoiceRequest::new(uah(4200)))
}

fn subscribe() -> Result<Call<monobank_acquiring::subscription::CreatedSubscription>> {
    calls::create_subscription(&SubscriptionRequest::new(uah(9900), Interval::months(1)))
}

/// Each required field of the answer to a write, missing, `null`, empty and blank.
fn without_each(fields: &[(&str, &str)]) -> Vec<String> {
    let mut bodies = vec![String::new(), "[]".into(), "{}".into(), "null".into()];
    for (index, _) in fields.iter().enumerate() {
        for bad in [None, Some("null"), Some("\"\""), Some("\" \""), Some("{}")] {
            let body: Vec<String> = fields
                .iter()
                .enumerate()
                .filter_map(|(at, (name, value))| {
                    let value = if at == index { bad? } else { value };
                    Some(format!("\"{name}\":{value}"))
                })
                .collect();
            bodies.push(format!("{{{}}}", body.join(",")));
        }
    }
    bodies
}

fn may_be_done(error: &DecodeError, words: &str) {
    let text = error.to_string();
    assert!(text.contains(words), "{text}");
}

#[test]
fn a_write_needs_its_id_and_status() {
    let created = [("invoiceId", "\"p2_x\""), ("pageUrl", "\"https://pay\"")];
    for body in without_each(&created) {
        may_be_done(&refused(create(), &body), "the invoice may exist");
    }
    let paid = [("invoiceId", "\"p2_x\""), ("status", "\"success\"")];
    for body in without_each(&paid) {
        may_be_done(&refused(direct(), &body), "may have been charged");
        may_be_done(&refused(by_token(), &body), "may have been charged");
        may_be_done(&refused(sync(), &body), "may have been charged");
    }
    for body in without_each(&[("status", "\"processing\"")]) {
        let refund = calls::cancel_invoice(&CancelRequest::full(id()));
        may_be_done(&refused(refund, &body), "refund may have been accepted");
        let capture = calls::finalize_invoice(&FinalizeRequest::new(id(), 1));
        may_be_done(&refused(capture, &body), "may have been captured");
    }
    let subscribed = [
        ("subscriptionId", "\"s2_x\""),
        ("pageUrl", "\"https://pay\""),
    ];
    for body in without_each(&subscribed) {
        may_be_done(&refused(subscribe(), &body), "subscription may exist");
    }
    for key in ["", "{}", "[]", r#"{"keyId":""}"#, r#"{"keyId":null}"#] {
        let body = if key.is_empty() {
            "{}".to_owned()
        } else {
            format!(r#"{{"result":{key}}}"#)
        };
        let import = calls::monopay_import_key(&MonopayKeyImport::new("LS0t"));
        may_be_done(&refused(import, &body), "may have been imported");
    }
}

/// The id of something that was made is never lost with the rest of the answer.
#[test]
fn the_error_of_a_write_names_what_was_made() {
    let error = refused(create(), r#"{"invoiceId":"p2_9ZgpZVsl3","pageUrl":""}"#);
    assert_eq!(error.id(), Some("p2_9ZgpZVsl3"));
    assert!(error.to_string().contains("p2_9ZgpZVsl3"), "{error}");
    for call in [direct(), by_token()] {
        let error = refused(call, r#"{"invoiceId":"2210012MPL"}"#);
        assert_eq!(error.id(), Some("2210012MPL"));
    }
    // An invoice needs its amount: the id is in the error.
    let error = refused(sync(), r#"{"invoiceId":"p2_x","status":"success"}"#);
    assert_eq!(error.id(), Some("p2_x"));
    let error = refused(subscribe(), r#"{"subscriptionId":"s2_AbrCdXyZ13"}"#);
    assert_eq!(error.id(), Some("s2_AbrCdXyZ13"));
}

/// What may stand in place of any optional field.
const ODD: [&str; 7] = ["null", "\"\"", "\"yesterday\"", "[]", "{}", "true", "1.5"];

#[test]
fn a_payment_keeps_its_id_whatever_the_rest_is() {
    for call in [direct, by_token] {
        let least = read(call(), r#"{"invoiceId":"p2_x","status":"success"}"#).unwrap();
        assert_eq!(least.invoice_id.as_str(), "p2_x");
        assert_eq!(least.amount(), None);
        assert_eq!((least.created_date, least.modified_date), (None, None));
        for odd in ODD {
            let body = format!(
                r#"{{"invoiceId":"p2_x","status":"success","amount":{odd},"ccy":{odd},
                    "createdDate":{odd},"modifiedDate":{odd},"failureReason":{odd},"tdsUrl":{odd}}}"#
            );
            let payment = read(call(), &body).unwrap();
            assert_eq!(payment.invoice_id.as_str(), "p2_x");
            assert_eq!((payment.amount, payment.ccy), (None, None), "{odd}");
            assert_eq!(payment.amount(), None, "{odd}");
            assert_eq!((payment.created_date, payment.modified_date), (None, None));
        }
        // One half of an amount is no amount.
        let half = read(
            call(),
            r#"{"invoiceId":"p2_x","status":"success","amount":5}"#,
        )
        .unwrap();
        assert_eq!((half.amount, half.amount()), (Some(5), None));
    }
}

#[test]
fn an_invoice_and_a_refund_read_without_their_dates() {
    for odd in ODD {
        let body = format!(
            r#"{{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":4200,"ccy":980,
                "createdDate":{odd},"modifiedDate":{odd},"paymentInfo":{odd},"walletData":{odd},
                "tipsInfo":{odd},"errCode":{odd},"cancelList":[
                {{"status":"success","amount":100,"ccy":980,"createdDate":{odd},"modifiedDate":{odd}}},
                {{"status":"processing"}}]}}"#
        );
        for call in [calls::invoice_status(&id()), sync()] {
            let invoice = read(call, &body).unwrap();
            assert_eq!((invoice.created_date, invoice.modified_date), (None, None));
            assert_eq!(invoice.wallet_data, None, "{odd}");
            // `{}` is an object with nothing in it.
            assert_eq!(invoice.payment_info.is_some(), odd == "{}", "{odd}");
            let refund = &invoice.cancel_list[0];
            assert_eq!(refund.amount(), Some(uah(100)));
            assert_eq!((refund.created_date, refund.modified_date), (None, None));
            assert_eq!(invoice.cancel_list[1].amount(), None);
        }
        let body = format!(r#"{{"status":"processing","createdDate":{odd},"modifiedDate":{odd}}}"#);
        let refund = read(calls::cancel_invoice(&CancelRequest::full(id())), &body).unwrap();
        assert_eq!((refund.created_date, refund.modified_date), (None, None));
    }
}

/// What decides about money is never left out quietly: a refund without a status, an
/// amount that is not a number.
#[test]
fn an_unreadable_sum_fails_the_answer() {
    for part in [
        r#""finalAmount":"4200""#,
        r#""cancelList":[{"amount":1,"ccy":980}]"#,
        r#""cancelList":[{"status":"success","amount":"1","ccy":980}]"#,
        r#""cancelList":[[]]"#,
        r#""cancelList":{}"#,
    ] {
        let body = format!(r#"{{"invoiceId":"i","status":"success","amount":1,"ccy":980,{part}}}"#);
        refused(calls::invoice_status(&id()), &body);
    }
    let statement = || calls::statement(&StatementQuery::since(since()));
    let row = |rest: &str| {
        format!(
            r#"{{"list":[{{"invoiceId":"i","status":"success","amount":1,"ccy":980}},
                {{"invoiceId":"j",{rest}}}]}}"#
        )
    };
    let whole = r#""status":"success","amount":1,"ccy":980"#;
    let rows = read(statement(), &row(whole)).unwrap();
    assert_eq!((rows.len(), rows[1].date), (2, None));
    for bad in [
        r#""status":"success","ccy":980"#.to_owned(),
        r#""status":"success","amount":1"#.to_owned(),
        r#""amount":1,"ccy":980"#.to_owned(),
        r#""status":"","amount":1,"ccy":980"#.to_owned(),
        format!(r#"{whole},"profitAmount":"1""#),
        format!(r#"{whole},"agentFee":[]"#),
        format!(r#"{whole},"cancelList":[{{"amount":1}}]"#),
        format!(r#"{whole},"cancelList":[{{"ccy":980}}]"#),
    ] {
        refused(statement(), &row(&bad));
    }
    let refunds = read(
        statement(),
        &row(&format!(
            r#"{whole},"cancelList":[{{"amount":1,"ccy":980,"date":"soon"}},{{"amount":2,"ccy":980}}]"#
        )),
    )
    .unwrap();
    assert!(refunds[1].cancel_list.iter().all(|r| r.date.is_none()));
}

#[test]
fn an_array_in_place_of_an_object_is_an_error() {
    fn check<T: Debug>(call: Result<Call<T>>) {
        refused(call, "[]");
    }
    let subscription = SubscriptionId::new("s2_x");
    check(calls::statement(&StatementQuery::since(since())));
    check(calls::submerchants());
    check(calls::qr_list());
    check(calls::split_receivers());
    check(calls::t2p_terminals());
    check(calls::monopay_keys());
    check(calls::wallet(&WalletId::new("w")));
    check(calls::fiscal_checks(&id()));
    check(calls::receipt(&id()));
    check(calls::send_receipt(&id(), &Email::new("a@b.c")));
    check(calls::subscriptions(&SubscriptionListQuery::new(since())));
    check(calls::subscription_payments(
        &SubscriptionPaymentsQuery::new(subscription.clone(), since()),
    ));
    check(calls::subscription_status(&subscription));
    check(calls::pos_cancel_status(&CancelRef::new("c")));
    check(calls::pos_cancel(&PosCancelRequest::new(Rrn::new("1"), 1)));
    check(calls::t2p_payment_status(&ExternalPaymentId::new("e")));
    // A struct's values by position are no answer either.
    refused(calls::merchant_details(), r#"["id","name","1"]"#);
}

#[test]
fn a_number_where_the_spec_has_a_string_is_read_as_text() {
    let invoice = read(
        calls::invoice_status(&id()),
        r#"{"invoiceId":"p2_9ZgpZVsl3","status":"failure","amount":1,"ccy":980,"errCode":59,
            "paymentInfo":{"rrn":60189181768,"approvalCode":662476,"tranId":13194036,
            "terminal":12345678,"country":804},
            "cancelList":[{"status":"success","approvalCode":662476,"rrn":60189181768}]}"#,
    )
    .unwrap();
    assert_eq!(invoice.err_code.as_deref(), Some("59"));
    let info = invoice.payment_info.unwrap();
    assert_eq!(info.rrn, Some(Rrn::new("60189181768")));
    assert_eq!(info.approval_code.as_deref(), Some("662476"));
    assert_eq!(info.tran_id.as_deref(), Some("13194036"));
    assert_eq!(info.terminal.as_deref(), Some("12345678"));
    assert_eq!(info.country.as_deref(), Some("804"));
    assert_eq!(
        invoice.cancel_list[0].approval_code.as_deref(),
        Some("662476")
    );
    assert_eq!(invoice.cancel_list[0].rrn, Some(Rrn::new("60189181768")));
    let refund = read(
        calls::pos_cancel(&PosCancelRequest::new(Rrn::new("1"), 1)),
        r#"{"status":"ok","tranId":13194036}"#,
    )
    .unwrap();
    assert_eq!(refund.tran_id.as_deref(), Some("13194036"));
}

#[test]
fn null_counts_and_names_read_as_missing() {
    let subscriptions = read(
        calls::subscriptions(&SubscriptionListQuery::new(since())),
        r#"{"list":null,"pagination":{"totalItems":null,"itemsPerPage":null,"currentPage":null,
            "totalPages":3}}"#,
    )
    .unwrap();
    let pages = subscriptions.pagination.unwrap();
    assert_eq!((pages.total_items, pages.total_pages), (None, Some(3)));
    let subscription = SubscriptionId::new("s2_x");
    let payments = |body: &str| {
        read(
            calls::subscription_payments(&SubscriptionPaymentsQuery::new(
                subscription.clone(),
                since(),
            )),
            body,
        )
    };
    let page = payments(
        r#"{"payments":[{"amount":1,"ccy":980,"status":"success","chargedAt":null}],"pagination":[]}"#,
    )
    .unwrap();
    assert_eq!(page.payments[0].charged_at, None);
    assert_eq!(page.payments[0].charged_at_timestamp(), None);
    assert_eq!(page.pagination, None);
    // The spec requires `payments`: without it the answer is another one.
    assert!(payments("{}").is_err());
    assert!(read(calls::wallet(&WalletId::new("w")), "{}").is_err());
    for summary in [
        "null",
        "[]",
        "{}",
        r#"{"totalPaid":null,"totalFailed":null}"#,
    ] {
        let state = read(
            calls::subscription_status(&subscription),
            &format!(
                r#"{{"subscriptionId":"s2_x","status":"active","amount":1,"ccy":980,"summary":{summary}}}"#
            ),
        )
        .unwrap();
        assert_eq!(state.summary.and_then(|s| s.total_paid), None, "{summary}");
        assert_eq!(state.interval, None);
    }
    let terminals = read(
        calls::t2p_terminals(),
        r#"{"list":[{"code":"c","name":null,"terminal":null}]}"#,
    )
    .unwrap();
    assert_eq!((&terminals[0].name, &terminals[0].terminal), (&None, &None));
}

#[test]
fn a_receipt_without_its_file() {
    for body in [
        "{}",
        r#"{"file":null}"#,
        r#"{"file":""}"#,
        r#"{"file":" "}"#,
    ] {
        refused(calls::receipt(&id()), body);
        // The letter is what was asked for: the docs do not say that the file comes too.
        let receipt = read(calls::send_receipt(&id(), &Email::new("a@b.c")), body).unwrap();
        assert!(receipt.file.is_none_or(|file| file.trim().is_empty()));
    }
    let error = refused(calls::send_receipt(&id(), &Email::new("a@b.c")), "x");
    assert!(error.to_string().contains("letter may have been sent"));
}

#[test]
fn a_pos_refund_without_a_body_has_started_and_one_with_a_body_says_so() {
    let refund = || calls::pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 100));
    for empty in ["", " \n", "null"] {
        assert_eq!(read(refund(), empty).unwrap().status, None);
    }
    for bad in ["{}", r#"{"status":""}"#, r#"{"tranId":"1"}"#] {
        may_be_done(&refused(refund(), bad), "refund may have started");
    }
}

/// Both clients run the pure calls above; this checks one write end to end on each.
#[cfg(all(feature = "tokio", feature = "blocking"))]
#[tokio::test(flavor = "multi_thread")]
async fn both_clients_refuse_an_answer_without_its_status() {
    let (server, client) = support::setup().await;
    let body = r#"{"invoiceId":"p2_x"}"#;
    support::mount(&server, "POST", "/api/merchant/wallet/payment", 200, body).await;
    let request = || {
        WalletPaymentRequest::new(
            WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
            uah(4200),
            InitiationKind::Merchant,
        )
    };
    let on_async = client.wallet_payment(&request()).await;
    let uri = server.uri();
    let on_blocking = tokio::task::spawn_blocking(move || {
        let client = monobank_acquiring::blocking::Client::builder(support::TOKEN)
            .base_url(uri)
            .build()
            .unwrap();
        client.wallet_payment(&request())
    })
    .await
    .unwrap();
    for result in [on_async, on_blocking] {
        let Err(Error::Decode(error)) = result else {
            panic!("{result:?}");
        };
        assert_eq!(error.id(), Some("p2_x"));
        may_be_done(&error, "may have been charged");
    }
    // Sent once by each, whatever the retry policy.
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

/// What `create_invoice` and the others refuse before sending (items 11 and 13).
#[test]
fn a_wrong_basket_or_address_is_refused_before_sending() {
    let order = |sum: i64| {
        MerchantPaymInfo::new().basket_item(BasketItem::new("n", Decimal::from(2), sum, "c"))
    };
    let invoice = || InvoiceRequest::new(uah(4200));
    let card = || CardData::new("4242424242424242", "0642", "123");
    let direct = || DirectPaymentRequest::new(uah(4200), card());
    let by_token = || {
        WalletPaymentRequest::new(
            WalletPaymentSource::Card(CardToken::new("t")),
            uah(4200),
            InitiationKind::Merchant,
        )
    };
    let subscription = || SubscriptionRequest::new(uah(9900), Interval::months(1));
    // Only `Basket` compares the lines with the amount.
    for sum in [2100, 2000] {
        assert!(calls::create_invoice(&invoice().merchant_paym_info(order(sum))).is_ok());
    }
    let refused: [Option<Error>; 3] = [
        calls::create_invoice(&invoice().merchant_paym_info(order(-1))).err(),
        calls::payment_direct(&direct().merchant_paym_info(order(-1))).err(),
        calls::wallet_payment(&by_token().merchant_paym_info(order(-1))).err(),
    ];
    for error in refused {
        assert!(matches!(error, Some(Error::InvalidRequest(_))), "{error:?}");
    }
    // Refused by a build without `std` too; the rest of the check is tested with it.
    let hook = "shop.ua/hook";
    let page = "shop.ua/paid";
    let refused: [(Option<Error>, &str); 10] = [
        (
            calls::create_invoice(&invoice().webhook_url(hook)).err(),
            "webHookUrl",
        ),
        (
            calls::create_invoice(&invoice().redirect_url(page)).err(),
            "redirectUrl",
        ),
        (
            calls::create_invoice(&invoice().success_url(page)).err(),
            "successUrl",
        ),
        (
            calls::create_invoice(&invoice().fail_url(page)).err(),
            "failUrl",
        ),
        (
            calls::payment_direct(&direct().webhook_url(hook)).err(),
            "webHookUrl",
        ),
        (
            calls::payment_direct(&direct().redirect_url(page)).err(),
            "redirectUrl",
        ),
        (
            calls::wallet_payment(&by_token().webhook_url(hook)).err(),
            "webHookUrl",
        ),
        (
            calls::wallet_payment(&by_token().redirect_url(page)).err(),
            "redirectUrl",
        ),
        (
            calls::create_subscription(
                &subscription().webhooks(SubscriptionWebhooks::new().charge_url(hook)),
            )
            .err(),
            "chargeUrl",
        ),
        (
            calls::create_subscription(
                &subscription().webhooks(SubscriptionWebhooks::new().status_url(hook)),
            )
            .err(),
            "statusUrl",
        ),
    ];
    for (error, field) in refused {
        let Some(Error::InvalidRequest(error)) = error else {
            panic!("{field}: {error:?}");
        };
        assert!(error.to_string().contains(field), "{error}");
    }
    assert!(calls::create_subscription(&subscription().redirect_url(page)).is_err());
    assert!(calls::create_invoice(&invoice().redirect_url("https://shop.ua/#/paid/7")).is_ok());
    assert!(calls::create_invoice(&invoice().redirect_url("myshop://paid")).is_ok());
}

fn answered<T>(
    call: Result<Call<T>>,
    status: u16,
    body: &(impl AsRef<[u8]> + ?Sized),
) -> Result<T> {
    let headers = Headers::new();
    let status = StatusCode::from_u16(status).unwrap();
    call.unwrap()
        .finish(&Answer::new(status, &headers, body.as_ref()), None)
}

/// Every call that changes something and has no answer body, with a word of its note.
fn without_an_answer() -> Vec<(Result<Call<()>>, &'static str)> {
    let subscription = SubscriptionId::new("s2_x");
    vec![
        (calls::remove_invoice(&id()), "may be closed"),
        (calls::remove_subscription(&subscription), "may be gone"),
        (
            calls::cancel_subscription(&subscription, Some(1)),
            "may be cancelled",
        ),
        (calls::delete_card(&CardToken::new("t")), "may be deleted"),
        (
            calls::monopay_delete_key(&MonopayKeyId::new("k")),
            "may be deleted",
        ),
        (
            calls::qr_reset_amount(&QrId::new("q")),
            "may be off the desk",
        ),
    ]
}

/// Item 15: a refusal in a 200 is an error, with its code; item 20: a 204 is a success.
#[test]
fn a_refusal_in_a_success_status_is_an_error_for_calls_without_an_answer() {
    for (status, body) in [
        (200, ""),
        (200, "{}"),
        (200, " "),
        (200, "\"ok\""),
        (204, ""),
    ] {
        for (call, _) in without_an_answer() {
            assert!(answered(call, status, body).is_ok(), "{status} {body}");
        }
    }
    // Not the bank's answer, so it does not say that the call was done.
    for (call, note) in without_an_answer() {
        let error = answered(call, 200, "ok").unwrap_err();
        assert!(matches!(error, Error::Decode(_)), "{error:?}");
        assert!(error.to_string().contains(note), "{error}");
        assert!(error.may_have_been_done());
    }
    for body in [
        r#"{"errCode":"NOT_FOUND","errText":"no such thing"}"#,
        r#"{"errCode":"NOT_FOUND"}"#,
        r#"{"errCode":"NOT_FOUND","other":1}"#,
        BROKEN_TEXT,
    ] {
        for (call, note) in without_an_answer() {
            let Err(Error::Api(error)) = answered(call, 200, body) else {
                panic!("{body} is a success");
            };
            assert_eq!(error.code(), Some("NOT_FOUND"));
            assert_eq!(error.status(), StatusCode::OK);
            assert!(error.to_string().contains(note), "{error}");
        }
    }
    for (call, _) in without_an_answer() {
        assert!(matches!(answered(call, 201, ""), Err(Error::Api(_))));
    }
}

/// A refusal whose text has half of a surrogate pair, which is not valid JSON.
const BROKEN_TEXT: &str = r#"{"errCode":"NOT_FOUND","errText":"no \ud83d"}"#;

/// The same body in place of an answer that is read: never an empty list, never a refund
/// whose every field is missing. An invoice or a write keeps what stands beside the code.
#[test]
fn a_refusal_in_place_of_an_answer_is_an_error() {
    fn check<T: Debug>(call: impl Fn() -> Result<Call<T>>) {
        let mut bodies: Vec<Vec<u8>> = [
            r#"{"errCode":"NOT_FOUND","errText":"later"}"#,
            r#"{"errCode":"NOT_FOUND"}"#,
            r#"{"errCode":"NOT_FOUND","errText":"no","traceId":"1"}"#,
            BROKEN_TEXT,
        ]
        .iter()
        .map(|body| body.as_bytes().to_vec())
        .collect();
        bodies.push(b"{\"errCode\":\"NOT_FOUND\",\"errText\":\"no \xff\"}".to_vec());
        for name in ["list", "payments", "checks", "wallet", "status", "amount"] {
            let body = format!(r#"{{"errCode":"NOT_FOUND","errText":"no","{name}":null}}"#);
            bodies.push(body.into_bytes());
        }
        for body in bodies {
            let shown = String::from_utf8_lossy(&body).into_owned();
            match read(call(), &body) {
                Err(Error::Api(error)) => assert_eq!(error.code(), Some("NOT_FOUND"), "{shown}"),
                other => panic!("{shown}: {other:?}"),
            }
        }
    }
    let subscription = SubscriptionId::new("s2_x");
    let charges = SubscriptionPaymentsQuery::new(subscription, since());
    check(|| calls::statement(&StatementQuery::since(since())));
    check(calls::submerchants);
    check(calls::qr_list);
    check(calls::split_receivers);
    check(calls::t2p_terminals);
    check(calls::monopay_keys);
    check(calls::merchant_details);
    check(|| calls::wallet(&WalletId::new("w")));
    check(|| calls::fiscal_checks(&id()));
    check(|| calls::subscriptions(&SubscriptionListQuery::new(since())));
    check(|| calls::subscription_payments(&charges));
    check(|| calls::pos_cancel_status(&CancelRef::new("c")));
    check(|| calls::t2p_payment_status(&ExternalPaymentId::new("e")));
    check(|| calls::pos_cancel(&PosCancelRequest::new(Rrn::new("1"), 1)));
    check(|| calls::cancel_invoice(&CancelRequest::full(id())));
    check(|| calls::send_receipt(&id(), &Email::new("a@b.c")));
    check(create);
    check(direct);

    // Nor a list beside a code, with rows or without.
    fn refusal<T: Debug>(call: Result<Call<T>>, body: &str) {
        assert!(matches!(read(call, body), Err(Error::Api(_))), "{body}");
    }
    refusal(
        calls::statement(&StatementQuery::since(since())),
        r#"{"errCode":"X","list":[]}"#,
    );
    refusal(
        calls::fiscal_checks(&id()),
        r#"{"errCode":"X","checks":[],"traceId":"1"}"#,
    );
    refusal(
        calls::t2p_payment_status(&ExternalPaymentId::new("e")),
        r#"{"errCode":"X","status":"","bank":" "}"#,
    );
    // The numbers of the paging are no data either.
    for paging in [
        "null",
        r#"{"totalPages":0}"#,
        r#"{"totalPages":3,"totalElements":0}"#,
    ] {
        for rows in ["[]", "null"] {
            refusal(
                calls::subscriptions(&SubscriptionListQuery::new(since())),
                &format!(r#"{{"errCode":"X","list":{rows},"pagination":{paging}}}"#),
            );
            refusal(
                calls::subscription_payments(&charges),
                &format!(r#"{{"errCode":"X","payments":{rows},"pagination":{paging}}}"#),
            );
        }
    }
    let page = read(
        calls::subscriptions(&SubscriptionListQuery::new(since())),
        r#"{"errCode":"","list":[],"pagination":{"totalPages":0}}"#,
    )
    .unwrap();
    assert!(page.list.is_empty() && page.pagination.is_some());
    // Without a code an empty answer is what it says.
    for body in [r#"{"list":[]}"#, r#"{"errCode":"","list":null}"#] {
        let rows = read(calls::statement(&StatementQuery::since(since())), body).unwrap();
        assert!(rows.is_empty());
    }
    // Rows beside a refusal may not be all of them, and a status may not be the bank's word.
    refusal(
        calls::statement(&StatementQuery::since(since())),
        r#"{"errCode":"X","list":[{"invoiceId":"i","status":"success","amount":1,"ccy":980}]}"#,
    );
    refusal(
        calls::t2p_payment_status(&ExternalPaymentId::new("e")),
        r#"{"errCode":"X","errText":"no","status":"rejected"}"#,
    );

    let failed = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"failure","amount":1,"ccy":980,
        "errCode":"59","errText":"declined"}"#;
    let invoice = read(calls::invoice_status(&id()), failed).unwrap();
    assert_eq!(invoice.err_code.as_deref(), Some("59"));
    // Something was made: its id counts more than the code.
    let made = r#"{"invoiceId":"p2_x","errCode":"59","errText":"declined"}"#;
    assert_eq!(refused(direct(), made).id(), Some("p2_x"));
}

/// The bank's id is kept whatever else is odd in the answer (a number is one too).
#[test]
fn the_id_of_what_was_made_survives_an_odd_answer() {
    for (body, made) in [
        (r#"{"invoiceId":123}"#, "123"),
        (r#"{"invoiceId":123,"errCode":"59","errText":"no"}"#, "123"),
        (r#"{"invoiceId":"p2.x"}"#, "p2.x"),
        (r#"{"invoiceId":"p2_x","text":"\ud83d"}"#, "p2_x"),
    ] {
        assert_eq!(refused(direct(), body).id(), Some(made), "{body}");
        // Beside a code only a charge is read: another write is refused then.
        if !body.contains("errCode") {
            assert_eq!(refused(create(), body).id(), Some(made), "{body}");
        }
    }
    let created = read(create(), r#"{"invoiceId":123,"pageUrl":"https://pay"}"#).unwrap();
    assert_eq!(created.invoice_id, InvoiceId::new("123"));
}

#[test]
fn a_204_is_a_started_pos_refund() {
    let call = calls::pos_cancel(&PosCancelRequest::new(Rrn::new("1"), 1));
    assert_eq!(answered(call, 204, "").unwrap().status, None);
}

/// Item 6 of the review: what is empty is missing, and 0 is no currency.
#[test]
fn an_empty_text_and_a_zero_currency_are_no_data() {
    let paid = read(
        direct(),
        r#"{"invoiceId":"i","status":"processing","tdsUrl":"","amount":1,"ccy":0}"#,
    )
    .unwrap();
    assert_eq!((paid.tds_url.as_deref(), paid.ccy), (None, None));
    let created = read(
        create(),
        r#"{"invoiceId":"i","pageUrl":"https://pay","appUrl":" "}"#,
    )
    .unwrap();
    assert_eq!(created.app_url, None);
    let invoice = |more: &str, ccy: &str| {
        read(
            calls::invoice_status(&id()),
            &format!(
                r#"{{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":1,"ccy":{ccy}{more}}}"#
            ),
        )
    };
    assert!(invoice("", "980").is_ok());
    assert!(matches!(invoice("", "0"), Err(Error::Decode(_))));
    let wallet = r#","walletData":{"walletId":"w","status":"created","cardToken":""}"#;
    let saved = invoice(wallet, "980").unwrap().wallet_data.unwrap();
    assert_eq!(saved.card_token, None);
    let refund = r#","cancelList":[{"status":"success","amount":1,"ccy":0}]"#;
    assert_eq!(invoice(refund, "980").unwrap().cancel_list[0].ccy, None);
    let info = r#","paymentInfo":{"rrn":"1","fee":"x","agentFee":[]}"#;
    let info = invoice(info, "980").unwrap().payment_info.unwrap();
    assert_eq!(
        (info.rrn, info.fee, info.agent_fee),
        (Some(Rrn::new("1")), None, None)
    );

    let row = r#"{"list":[{"invoiceId":"i","status":"success","amount":1,"ccy":0}]}"#;
    refused(calls::statement(&StatementQuery::since(since())), row);
    let charge = r#"{"payments":[{"amount":1,"ccy":0,"status":"success"}]}"#;
    let query = SubscriptionPaymentsQuery::new(SubscriptionId::new("s"), since());
    refused(calls::subscription_payments(&query), charge);

    for token in ["\"\"", "\" \"", "null"] {
        let body =
            format!(r#"{{"wallet":[{{"cardToken":{token},"maskedPan":"444403******1902"}}]}}"#);
        refused(calls::wallet(&WalletId::new("w")), &body);
    }
    let payment = calls::t2p_payment_status(&ExternalPaymentId::new("e"));
    let payment = read(payment, r#"{"amount":1,"status":"","paymentType":" "}"#).unwrap();
    assert_eq!((payment.status, payment.payment_type), (None, None));
    let refund = calls::pos_cancel_status(&CancelRef::new("c"));
    assert_eq!(
        read(refund, r#"{"amount":1,"status":""}"#).unwrap().status,
        None
    );
    refused(
        calls::fiscal_checks(&id()),
        r#"{"checks":[{"id":"c","type":"sale","status":""}]}"#,
    );
}

/// Some servers write "no date" as the first day of the year 1. Not seen from the bank: a
/// precaution.
#[test]
fn a_date_in_the_year_1_is_no_date() {
    let statement = |date: &str| {
        let row = format!(
            r#"{{"invoiceId":"a","status":"success","amount":100,"ccy":980,"date":"{date}",
                "cancelList":[{{"amount":1,"ccy":980,"date":"{date}"}}]}}"#
        );
        let body = format!(r#"{{"list":[{row},{row}]}}"#);
        read(calls::statement(&StatementQuery::since(since())), &body).unwrap()
    };
    for date in [
        "0001-01-01T00:00:00Z",
        "0001-01-01T00:00:00+02:02",
        "0001-12-31T23:59:59Z",
    ] {
        let rows = statement(date);
        assert_eq!(rows[0].date, None, "{date}");
        assert_eq!(rows[0].cancel_list[0].date, None, "{date}");
    }
    let rows = statement("2026-01-01T00:00:00Z");
    assert_eq!(rows[0].date, Some(since()));

    // The dates kept as text too.
    let page = read(
        calls::subscriptions(&SubscriptionListQuery::new(since())),
        r#"{"list":[{"subscriptionId":"s","status":"active","amount":1,"ccy":980,
            "startDate":"2026-01-01","endDate":"0001-01-01T00:00:00Z","nextChargeDate":"0001-01-01"}]}"#,
    )
    .unwrap();
    let item = &page.list[0];
    assert_eq!(item.start_date.as_deref(), Some("2026-01-01"));
    assert_eq!((&item.end_date, &item.next_charge_date), (&None, &None));
}

/// Else two such payments would be one, read twice.
#[cfg(feature = "std")]
#[test]
fn paid_rows_dated_in_the_year_1_are_not_merged() {
    use monobank_acquiring::invoice::InvoiceStatus;
    use monobank_acquiring::reconcile::{LocalPayment, MismatchKind, reconcile};

    let known = std::collections::HashMap::from([(
        InvoiceId::new("a"),
        LocalPayment::new(uah(100), InvoiceStatus::Success),
    )]);
    let kinds = |date: &str| -> Vec<MismatchKind> {
        let row = format!(
            r#"{{"invoiceId":"a","status":"success","amount":100,"ccy":980,"date":"{date}"}}"#
        );
        let body = format!(r#"{{"list":[{row},{row}]}}"#);
        let rows = read(calls::statement(&StatementQuery::since(since())), &body).unwrap();
        let found = reconcile(&rows, &known).mismatches;
        found.into_iter().map(|m| m.kind).collect()
    };
    assert_eq!(
        kinds("0001-01-01T00:00:00Z"),
        [MismatchKind::Extra { remote: uah(100) }]
    );
    assert_eq!(kinds("2026-01-01T00:00:00Z"), []);
}

/// A code is a number from 1 to 999. An amount of money is refused with any other; a cash
/// desk and a payment that was just made lose only the currency.
#[test]
fn a_number_that_is_no_currency_code_is_not_read_as_one() {
    for (code, want) in [
        ("1", Currency::new(1)),
        ("777", Currency::new(777)),
        ("999", Currency::new(999)),
        (r#""036""#, Some(Currency::AUD)),
        ("0", None),
        ("1000", None),
        ("65535", None),
        ("66516", None),
        ("-980", None),
        ("980.0", None),
        (r#""000""#, None),
        (r#""1000""#, None),
    ] {
        let state = |more: &str| {
            format!(r#"{{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":1{more}}}"#)
        };
        let money = state(&format!(r#","ccy":{code}"#));
        for call in [direct, by_token] {
            let paid = read(call(), &money).unwrap();
            assert_eq!((paid.amount, paid.ccy), (Some(1), want), "{code}");
        }
        let desk = format!(r#"{{"shortQrId":"q","amount":1,"ccy":{code}}}"#);
        let desk = read(calls::qr_details(&"q".into()), &desk).unwrap();
        assert_eq!((desk.amount, desk.ccy), (Some(1), want), "{code}");

        let invoice = |body: &str| read(calls::invoice_status(&id()), body);
        assert_eq!(invoice(&money).ok().map(|i| i.ccy), want, "{code}");
        let list = format!(r#"{{"list":[{money}]}}"#);
        let rows = read(calls::statement(&StatementQuery::since(since())), &list);
        assert_eq!(rows.ok().map(|rows| rows[0].ccy), want, "{code}");
        let charges = format!(r#"{{"payments":[{{"amount":1,"ccy":{code},"status":"success"}}]}}"#);
        let query = SubscriptionPaymentsQuery::new(SubscriptionId::new("s"), since());
        assert_eq!(
            read(calls::subscription_payments(&query), &charges).is_ok(),
            want.is_some()
        );

        // A refund may come without a currency, and 0 is none.
        let refund =
            format!(r#","ccy":980,"cancelList":[{{"status":"success","amount":1,"ccy":{code}}}]"#);
        let refund = invoice(&state(&refund)).ok().map(|i| i.cancel_list[0].ccy);
        let none = ["0", r#""000""#].contains(&code);
        let expected = if none { Some(None) } else { want.map(Some) };
        assert_eq!(refund, expected, "{code}");
    }
}
