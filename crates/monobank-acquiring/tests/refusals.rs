//! No call takes the bank's refusal sent with a success status for an answer, whatever
//! stands beside its `errCode`: every pure call, which both clients run, is given one.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    reason = "helpers outside #[test] functions: clippy.toml allows unwrap only inside them"
)]

use jiff::Timestamp;
use monobank_acquiring::invoice::{
    CancelRequest, CardData, CardNumberType, DirectPaymentRequest, FinalizeRequest, InvoiceRequest,
    SyncCardData, SyncPaymentRequest, SyncPaymentSource,
};
use monobank_acquiring::merchant::StatementQuery;
use monobank_acquiring::monopay::{MonopayKeyId, MonopayKeyImport};
use monobank_acquiring::pos::{CancelRef, PosCancelRequest, Rrn};
use monobank_acquiring::qr::QrId;
use monobank_acquiring::subscription::{
    Interval, SubscriptionId, SubscriptionListQuery, SubscriptionPaymentsQuery, SubscriptionRequest,
};
use monobank_acquiring::t2p::ExternalPaymentId;
use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Currency, Email, Error, InitiationKind, InvoiceId, Money, Result, SplitReceiverId,
    WalletId, calls,
};
use monobank_core::{Answer, Call, Headers, StatusCode};

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

fn direct() -> DirectPaymentRequest {
    DirectPaymentRequest::new(uah(4200), CardData::new("4242424242424242", "0642", "123"))
}

fn sync() -> SyncPaymentRequest {
    let card = SyncCardData::new("4242424242424242", CardNumberType::Fpan, "0642", "05");
    SyncPaymentRequest::new(uah(4200), SyncPaymentSource::Card(card))
}

fn wallet_payment() -> WalletPaymentRequest {
    WalletPaymentRequest::new(
        WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
        uah(4200),
        InitiationKind::Merchant,
    )
}

#[test]
#[allow(deprecated)] // `employees` is still a call
fn every_call_tells_a_refusal_from_an_answer() {
    let since: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let invoice = InvoiceId::new("i");
    let subscription = SubscriptionId::new("sub-1");
    monobank_core::__every_call_refuses!(calls;
        create_invoice(&InvoiceRequest::new(uah(4200))),
        invoice_status(&invoice),
        cancel_invoice(&CancelRequest::partial(invoice.clone(), 2100)),
        finalize_invoice(&FinalizeRequest::new(invoice.clone(), 3000)),
        remove_invoice(&invoice),
        payment_direct(&direct()),
        sync_payment(&sync()),
        receipt(&invoice),
        send_receipt(&invoice, &Email::new("buyer@example.com")),
        fiscal_checks(&invoice),
        merchant_details(),
        pubkey(),
        statement(&StatementQuery::since(since)),
        submerchants(),
        employees(),
        monopay_import_key(&MonopayKeyImport::new("LS0t").name("shop")),
        monopay_delete_key(&MonopayKeyId::new("key-1")),
        monopay_keys(),
        pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200)),
        pos_cancel_status(&CancelRef::new("1234567890")),
        qr_list(),
        qr_details(&QrId::new("XJ_DiM4rTd5V")),
        qr_reset_amount(&QrId::new("XJ_DiM4rTd5V")),
        split_receivers(),
        split_receiver(&SplitReceiverId::new("sr_aB3dC5eF7g")),
        create_subscription(&SubscriptionRequest::new(uah(9900), Interval::months(1))),
        subscription_status(&subscription),
        subscription_payments(&SubscriptionPaymentsQuery::new(subscription.clone(), since)),
        subscriptions(&SubscriptionListQuery::new(since)),
        remove_subscription(&subscription),
        cancel_subscription(&subscription, Some(100)),
        t2p_terminals(),
        t2p_payment_status(&ExternalPaymentId::new("ext-42")),
        wallet(&WalletId::new("w-1")),
        delete_card(&CardToken::new("67XZtXdR4NpKU3")),
        wallet_payment(&wallet_payment()),
    );
}

fn finish<T>(call: Result<Call<T>>, body: &str) -> Result<T> {
    let headers = Headers::new();
    let answer = Answer::new(StatusCode::OK, &headers, body.as_bytes());
    call.unwrap().finish(&answer, None)
}

/// A refund that was refused must not look like one that was started.
#[test]
fn a_refused_pos_refund_is_an_error() {
    let refund = || calls::pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200));
    for body in [
        r#"{"errCode":"X","errText":"no","statusCode":400}"#,
        r#"{"errCode":"X","message":"no"}"#,
        r#"{"errCode":"X","errorDescription":"no"}"#,
    ] {
        let result = finish(refund(), body);
        assert!(
            matches!(&result, Err(Error::Api(e)) if e.code() == Some("X")),
            "{body}: {result:?}"
        );
    }
    // The portal documents no body.
    assert!(finish(refund(), "").is_ok());
}

/// An invoice has an `errCode` of its own (why its payment failed), and a payment that was
/// made keeps its id.
#[test]
fn a_failed_payment_with_a_code_is_read() {
    let body = r#"{"invoiceId":"i-1","status":"failure","errCode":"59","failureReason":"CVV",
        "amount":4200,"ccy":980,"createdDate":"2026-01-01T00:00:00Z",
        "modifiedDate":"2026-01-01T00:00:00Z"}"#;
    for call in [
        calls::invoice_status(&InvoiceId::new("i-1")),
        calls::sync_payment(&sync()),
    ] {
        let invoice = finish(call, body).unwrap();
        assert_eq!(invoice.err_code.as_deref(), Some("59"));
    }
    for call in [
        calls::payment_direct(&direct()),
        calls::wallet_payment(&wallet_payment()),
    ] {
        assert_eq!(finish(call, body).unwrap().invoice_id.as_str(), "i-1");
    }
}

/// The writes that make something, or move money: beside a code the answer is read, so what
/// was made is not lost, and an answer without its data is still the refusal.
#[test]
fn a_write_with_a_code_keeps_the_id_of_what_was_made() {
    fn check<T: std::fmt::Debug>(call: impl Fn() -> Result<Call<T>>, id: &str) {
        for body in [
            r#"{"errCode":"X","message":"no"}"#,
            r#"{"errCode":"X","message":"no","statusCode":400}"#,
        ] {
            let result = finish(call(), body);
            assert!(
                matches!(&result, Err(Error::Api(e)) if e.code() == Some("X")),
                "{body}: {result:?}"
            );
        }
        let body = format!(r#"{{"errCode":"X","message":"no","{id}":"made-1"}}"#);
        let result = finish(call(), &body);
        assert!(
            matches!(&result, Err(Error::Decode(e)) if e.id() == Some("made-1")),
            "{body}: {result:?}"
        );
    }
    let invoice = InvoiceId::new("i");
    check(
        || calls::create_invoice(&InvoiceRequest::new(uah(4200))),
        "invoiceId",
    );
    check(
        || calls::cancel_invoice(&CancelRequest::full(invoice.clone())),
        "invoiceId",
    );
    check(
        || calls::finalize_invoice(&FinalizeRequest::new(invoice.clone(), 3000)),
        "invoiceId",
    );
    check(|| calls::payment_direct(&direct()), "invoiceId");
    check(|| calls::sync_payment(&sync()), "invoiceId");
    check(|| calls::wallet_payment(&wallet_payment()), "invoiceId");
    let subscription = SubscriptionRequest::new(uah(9900), Interval::months(1));
    check(
        || calls::create_subscription(&subscription),
        "subscriptionId",
    );

    // Whole answers.
    let page = r#""pageUrl":"https://pay.mbnk.biz/x""#;
    let body = format!(r#"{{"errCode":"X","invoiceId":"made-1",{page}}}"#);
    let created = finish(
        calls::create_invoice(&InvoiceRequest::new(uah(4200))),
        &body,
    );
    assert_eq!(created.unwrap().invoice_id.as_str(), "made-1");
    let body = format!(r#"{{"errCode":"X","subscriptionId":"made-1",{page}}}"#);
    let created = finish(calls::create_subscription(&subscription), &body);
    assert_eq!(created.unwrap().subscription_id.as_str(), "made-1");
    let key = || calls::monopay_import_key(&MonopayKeyImport::new("LS0t").name("shop"));
    let body = r#"{"errCode":"X","result":{"keyId":"made-1"}}"#;
    assert_eq!(finish(key(), body).unwrap().as_str(), "made-1");
}
