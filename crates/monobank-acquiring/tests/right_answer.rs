//! An answer that is not the one asked for is a decode error, never a value: one about
//! another object, one that says nothing about the payment, a statement without its list.
//! And what a list keeps although a field of one row did not come. Read through the pure
//! calls, which both clients run.

#![allow(
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows it only inside them"
)]

use std::fmt::Debug;

use monobank_acquiring::invoice::InvoiceStatus;
use monobank_acquiring::merchant::StatementQuery;
use monobank_acquiring::pos::CancelRef;
use monobank_acquiring::subscription::{
    SubscriptionId, SubscriptionListQuery, SubscriptionPaymentsQuery,
};
use monobank_acquiring::t2p::ExternalPaymentId;
use monobank_acquiring::{Error, InvoiceId, Result, SplitReceiverId, Timestamp, WalletId, calls};
use monobank_core::{Answer, Call, Headers, StatusCode};

fn read<T>(call: Result<Call<T>>, body: &str) -> Result<T> {
    call?.finish(
        &Answer::new(StatusCode::OK, &Headers::new(), body.as_bytes()),
        None,
    )
}

/// The text of the decode error that `body` must be for `call`.
fn refused<T: Debug>(call: Result<Call<T>>, body: &str) -> String {
    match read(call, body) {
        Err(error @ Error::Decode(_)) => error.to_string(),
        other => panic!("{body}: {other:?}"),
    }
}

const INVOICE: &str = r#"{"invoiceId":"p2_other","status":"success","amount":4200,"ccy":980}"#;
const SUBSCRIPTION: &str =
    r#"{"subscriptionId":"s2_other","status":"active","amount":9900,"ccy":980}"#;
const RECEIVER: &str = r#"{"id":"r-other","status":"active"}"#;

#[test]
fn an_answer_about_another_object_is_a_decode_error() {
    let text = refused(calls::invoice_status(&InvoiceId::new("p2_mine")), INVOICE);
    assert!(text.contains("invoiceId p2_other"), "{text}");
    let text = refused(
        calls::subscription_status(&SubscriptionId::new("s2_mine")),
        SUBSCRIPTION,
    );
    assert!(text.contains("subscriptionId s2_other"), "{text}");
    refused(
        calls::split_receiver(&SplitReceiverId::new("r-mine")),
        RECEIVER,
    );
    refused(
        calls::t2p_payment_status(&ExternalPaymentId::new("mine")),
        r#"{"externalPaymentId":"other","status":"success","amount":3500}"#,
    );
    refused(
        calls::pos_cancel_status(&CancelRef::new("mine")),
        r#"{"cancelRef":"other","status":"success","amount":3500}"#,
    );
    // The bank's ids are told apart by the case of their letters too.
    refused(calls::invoice_status(&InvoiceId::new("P2_OTHER")), INVOICE);
}

/// The other invoice's payment failed: its code is not why this call failed.
#[test]
fn a_failed_payment_of_another_invoice_is_a_decode_error_too() {
    refused(
        calls::invoice_status(&InvoiceId::new("p2_mine")),
        r#"{"invoiceId":"p2_other","status":"failure","errCode":"59","amount":4200,"ccy":980}"#,
    );
}

#[test]
fn the_object_asked_for_is_the_answer() {
    let invoice = read(calls::invoice_status(&InvoiceId::new("p2_other")), INVOICE).unwrap();
    assert_eq!(invoice.status, InvoiceStatus::Success);
    read(
        calls::subscription_status(&SubscriptionId::new("s2_other")),
        SUBSCRIPTION,
    )
    .unwrap();
    read(
        calls::split_receiver(&SplitReceiverId::new("r-other")),
        RECEIVER,
    )
    .unwrap();
    // A number is read as its digits.
    let numeric = INVOICE.replace(r#""p2_other""#, "42");
    read(calls::invoice_status(&InvoiceId::new("42")), &numeric).unwrap();
}

/// The spec requires no field of these two answers, so an id that did not come is no
/// reason to refuse one.
#[test]
fn an_id_the_spec_does_not_promise_may_be_missing() {
    let status = r#"{"status":"success"}"#;
    let payment = read(
        calls::t2p_payment_status(&ExternalPaymentId::new("mine")),
        status,
    )
    .unwrap();
    assert_eq!(payment.external_payment_id, None);
    let refund = read(calls::pos_cancel_status(&CancelRef::new("mine")), status).unwrap();
    assert_eq!(refund.cancel_ref, None);
}

/// iOS writes a UUID in capitals, and a server may keep it in small letters.
#[test]
fn your_own_id_may_come_back_in_another_letter_case() {
    // Only a UUID has no letter case of its own.
    refused(
        calls::t2p_payment_status(&ExternalPaymentId::new("ORDER-7")),
        r#"{"externalPaymentId":"order-7","status":"success"}"#,
    );
    let asked = ExternalPaymentId::new("6F9619FF-8B86-D011-B42D-00CF4FC964FF");
    let body = r#"{"externalPaymentId":"6f9619ff-8b86-d011-b42d-00cf4fc964ff","status":"success"}"#;
    read(calls::t2p_payment_status(&asked), body).unwrap();
}

#[test]
fn an_answer_that_says_nothing_of_the_payment_is_a_decode_error() {
    let t2p = || calls::t2p_payment_status(&ExternalPaymentId::new("mine"));
    let pos = || calls::pos_cancel_status(&CancelRef::new("mine"));
    for body in [
        "{}",
        r#"{"message":"maintenance"}"#,
        r#"{"status":null,"amount":null}"#,
        r#"{"status":" "}"#,
        r#"{"bank":"mono","ccy":"UAH"}"#,
    ] {
        refused(t2p(), body);
        refused(pos(), body);
    }
    for body in [
        r#"{"status":"pending"}"#,
        r#"{"amount":3500}"#,
        r#"{"externalPaymentId":"mine"}"#,
        r#"{"internalPaymentId":"77"}"#,
        r#"{"transactionId":"77"}"#,
    ] {
        read(t2p(), body).unwrap();
    }
    for body in [
        r#"{"status":"new"}"#,
        r#"{"amount":3500}"#,
        r#"{"cancelRef":"mine"}"#,
        r#"{"originalTranId":"77"}"#,
    ] {
        read(pos(), body).unwrap();
    }
}

#[test]
fn a_statement_without_its_list_is_a_decode_error() {
    let since: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let statement = || calls::statement(&StatementQuery::since(since));
    for body in ["{}", r#"{"message":"maintenance"}"#, r#"{"List":[]}"#] {
        let text = refused(statement(), body);
        assert!(!text.contains("maintenance"), "{text}");
    }
    // No payments: the bank writes an empty list also as `null`.
    for body in [r#"{"list":[]}"#, r#"{"list":null}"#] {
        assert_eq!(read(statement(), body).unwrap(), [], "{body}");
    }
    // The spec says that the list of terminals may be missing.
    for body in ["{}", r#"{"list":null}"#, r#"{"list":[]}"#] {
        assert_eq!(read(calls::t2p_terminals(), body).unwrap(), [], "{body}");
    }
}

#[test]
fn a_list_that_did_not_come_is_never_an_empty_one() {
    fn check<T: Debug>(call: impl Fn() -> Result<Call<Vec<T>>>, field: &str) {
        for body in ["{}", r#"{"message":"maintenance"}"#] {
            refused(call(), body);
        }
        for rows in ["null", "[]"] {
            let body = format!(r#"{{"{field}":{rows}}}"#);
            assert!(read(call(), &body).unwrap().is_empty(), "{body}");
        }
    }
    let since: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    check(calls::submerchants, "list");
    check(calls::qr_list, "list");
    check(calls::split_receivers, "list");
    check(calls::monopay_keys, "result");
    check(|| calls::fiscal_checks(&InvoiceId::new("i")), "checks");
    check(|| calls::wallet(&WalletId::new("w")), "wallet");

    let list = || calls::subscriptions(&SubscriptionListQuery::new(since));
    let subscription = SubscriptionId::new("s2_x");
    let charges = || {
        calls::subscription_payments(&SubscriptionPaymentsQuery::new(subscription.clone(), since))
    };
    for body in [
        "{}",
        r#"{"pagination":{"totalItems":2,"totalPages":1}}"#,
        r#"{"pagination":{"totalPages":0}}"#,
        r#"{"totalItems":null,"pagination":null}"#,
    ] {
        refused(list(), body);
        refused(charges(), body);
    }
    // The bank says that there are none.
    let none = r#"{"pagination":{"totalItems":0,"totalPages":0}}"#;
    for body in [none, r#"{"list":null,"payments":null}"#] {
        assert!(read(list(), body).unwrap().list.is_empty(), "{body}");
        assert!(read(charges(), body).unwrap().payments.is_empty(), "{body}");
    }
}

#[test]
fn a_row_without_a_side_field_does_not_lose_the_list() {
    let desks = read(
        calls::qr_list(),
        r#"{"list":[
            {"qrId":"q-1","shortQrId":"OBJE"},
            {"qrId":"q-2","shortQrId":"OBJF","amountType":null,"pageUrl":null},
            {"qrId":"q-3","shortQrId":"OBJG","amountType":"merchant","pageUrl":"https://pay.example/3"}
        ]}"#,
    )
    .unwrap();
    assert_eq!(desks.len(), 3);
    assert_eq!((&desks[0].amount_type, &desks[0].page_url), (&None, &None));
    assert_eq!((&desks[1].amount_type, &desks[1].page_url), (&None, &None));
    assert_eq!(desks[2].page_url.as_deref(), Some("https://pay.example/3"));

    let submerchants = read(
        calls::submerchants(),
        r#"{"list":[{"code":"c-1","iban":null},{"code":"c-2"},{"code":"c-3","iban":"UA213996220000026007233566001"}]}"#,
    )
    .unwrap();
    assert_eq!(submerchants.len(), 3);
    assert!(submerchants[0].iban.is_none() && submerchants[1].iban.is_none());
    assert!(submerchants[2].iban.is_some());
    // The id is what the row is for.
    refused(calls::qr_list(), r#"{"list":[{"shortQrId":"OBJE"}]}"#);
    refused(calls::submerchants(), r#"{"list":[{"iban":"UA21"}]}"#);
}
