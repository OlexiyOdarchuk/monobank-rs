//! No call takes the bank's refusal sent with a success status for an answer, whatever
//! stands beside its `errCode`: every pure call, which both clients run, is given one.

#![cfg(feature = "tokio")]
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows these only inside them"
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
        invoice_status(&invoice) => r#"{"invoiceId":"i","ccy":980,"cancelList":{"ccy":980}}"#,
        cancel_invoice(&CancelRequest::partial(invoice.clone(), 2100)),
        finalize_invoice(&FinalizeRequest::new(invoice.clone(), 3000)),
        remove_invoice(&invoice),
        payment_direct(&direct()) => r#"{"ccy":980}"#,
        sync_payment(&sync()) => r#"{"ccy":980,"cancelList":{"ccy":980}}"#,
        receipt(&invoice),
        send_receipt(&invoice, &Email::new("buyer@example.com")),
        fiscal_checks(&invoice),
        merchant_details(),
        pubkey(),
        statement(&StatementQuery::since(since)) => r#"{"list":{"ccy":980,"cancelList":{"ccy":980}}}"#,
        submerchants(),
        employees(),
        monopay_import_key(&MonopayKeyImport::new("LS0t").name("shop")),
        monopay_delete_key(&MonopayKeyId::new("key-1")),
        monopay_keys(),
        pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200)),
        pos_cancel_status(&CancelRef::new("1234567890")) => r#"{"cancelRef":"1234567890"}"#,
        qr_list(),
        qr_details(&QrId::new("XJ_DiM4rTd5V")),
        qr_reset_amount(&QrId::new("XJ_DiM4rTd5V")),
        split_receivers(),
        split_receiver(&SplitReceiverId::new("sr_aB3dC5eF7g")) => r#"{"id":"sr_aB3dC5eF7g"}"#,
        create_subscription(&SubscriptionRequest::new(uah(9900), Interval::months(1))),
        subscription_status(&subscription) => r#"{"subscriptionId":"sub-1","ccy":980}"#,
        subscription_payments(&SubscriptionPaymentsQuery::new(subscription.clone(), since)) => r#"{"payments":{"ccy":980}}"#,
        subscriptions(&SubscriptionListQuery::new(since)) => r#"{"list":{"ccy":980}}"#,
        remove_subscription(&subscription),
        cancel_subscription(&subscription, Some(100)),
        t2p_terminals(),
        t2p_payment_status(&ExternalPaymentId::new("ext-42")) => r#"{"externalPaymentId":"ext-42"}"#,
        wallet(&WalletId::new("w-1")),
        delete_card(&CardToken::new("67XZtXdR4NpKU3")),
        wallet_payment(&wallet_payment()) => r#"{"ccy":980}"#,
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

/// The calls that charge a card explain a payment by its code: beside a code the answer is
/// read, and an answer without its data is still the refusal.
#[test]
fn a_charge_with_a_code_is_read() {
    fn check<T: std::fmt::Debug>(call: impl Fn() -> Result<Call<T>>) {
        for body in [
            r#"{"errCode":"X","message":"no"}"#,
            r#"{"errCode":"X","message":"no","statusCode":400}"#,
        ] {
            let result = finish(call(), body);
            assert!(
                matches!(&result, Err(Error::Api(e)) if e.code() == Some("X") && e.id().is_none()),
                "{body}: {result:?}"
            );
        }
        let body = r#"{"errCode":"X","message":"no","invoiceId":"made-1"}"#;
        let result = finish(call(), body);
        assert!(
            matches!(&result, Err(Error::Decode(e)) if e.id() == Some("made-1")),
            "{body}: {result:?}"
        );
    }
    check(|| calls::payment_direct(&direct()));
    check(|| calls::sync_payment(&sync()));
    check(|| calls::wallet_payment(&wallet_payment()));

    let body = r#"{"errCode":59,"invoiceId":"made-1","status":"failure"}"#;
    for call in [
        calls::payment_direct(&direct()),
        calls::wallet_payment(&wallet_payment()),
    ] {
        let result = finish(call, body).unwrap();
        assert_eq!(result.err_code.as_deref(), Some("59"));
        assert!(format!("{result:?}").contains(r#"err_code: Some("59")"#));
    }
}

/// Every other call that makes something or moves money: a code is a refusal, also beside a
/// whole answer, and the error names what was made.
#[test]
fn a_refused_write_names_what_was_made() {
    fn check<T: std::fmt::Debug>(call: impl Fn() -> Result<Call<T>>, field: &str, data: &str) {
        let refusal = finish(
            call(),
            &format!(r#"{{"errCode":"X","errText":"no",{data}}}"#),
        );
        let Err(Error::Api(e)) = refusal else {
            panic!("{data}: {refusal:?}");
        };
        assert_eq!((e.code(), e.id()), (Some("X"), Some("made-1")), "{data}");
        let text = e.to_string();
        let end = format!("; the answer has {field} made-1");
        assert!(text.contains(" may ") && text.ends_with(&end), "{text}");

        // The same answer without a code is one, or names what was made too.
        match finish(call(), &format!("{{{data}}}")) {
            Ok(_) => {}
            Err(Error::Decode(e)) => assert_eq!(e.id(), Some("made-1"), "{data}"),
            Err(e) => panic!("{data}: {e:?}"),
        }
    }
    let invoice = InvoiceId::new("i");
    let page = r#""pageUrl":"https://pay.mbnk.biz/x""#;
    let subscription = SubscriptionRequest::new(uah(9900), Interval::months(1));
    let id = r#""invoiceId":"made-1""#;
    for data in [id, &format!("{id},{page}")] {
        let create = || calls::create_invoice(&InvoiceRequest::new(uah(4200)));
        check(create, "invoiceId", data);
    }
    for data in [id, &format!(r#"{id},"status":"processing""#)] {
        let cancel = || calls::cancel_invoice(&CancelRequest::full(invoice.clone()));
        check(cancel, "invoiceId", data);
        let finalize = || calls::finalize_invoice(&FinalizeRequest::new(invoice.clone(), 3000));
        check(finalize, "invoiceId", data);
    }
    let id = r#""subscriptionId":"made-1""#;
    for data in [id, &format!("{id},{page}")] {
        let create = || calls::create_subscription(&subscription);
        check(create, "subscriptionId", data);
    }
    let id = r#""tranId":"made-1""#;
    for data in [id, &format!(r#"{id},"status":"ok""#)] {
        let refund = || calls::pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200));
        check(refund, "tranId", data);
    }
    let import = || calls::monopay_import_key(&MonopayKeyImport::new("LS0t").name("shop"));
    check(import, "result.keyId", r#""result":{"keyId":"made-1"}"#);
}

/// The shop's own data may have a key twice; the row it is in may not.
#[test]
fn metadata_may_have_a_key_twice() {
    let since: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let read = |field: &str| {
        let body = format!(
            r#"{{"list":[{{"invoiceId":"i","status":"success","amount":1,"ccy":980,
                "date":"2026-01-01T00:00:00Z",{field}}}]}}"#
        );
        finish(calls::statement(&StatementQuery::since(since)), &body)
    };
    let rows = read(r#""metadata":{"k":"1","k":"2","m":{"n":1,"n":1}}"#).unwrap();
    assert_eq!(rows[0].metadata["k"], "2");
    let error = read(r#""metadata":{"k":"1"},"metadata":{"k":"1"}"#).unwrap_err();
    assert!(
        error.to_string().contains("a repeated field `metadata`"),
        "{error}"
    );
}

/// The error of an answer that can't be read has the code beside the id only if it came once:
/// no value of a repeated field is shown.
#[test]
fn a_code_that_came_twice_is_not_in_the_errors_text() {
    fn check<T: std::fmt::Debug>(call: impl Fn() -> Result<Call<T>>) {
        let told = |body: &str| {
            let Err(Error::Decode(error)) = finish(call(), body) else {
                panic!("{body}");
            };
            assert_eq!(error.id(), Some("made-1"), "{body}");
            format!("{error} {error:?}")
        };
        let twice = told(
            r#"{"invoiceId":"made-1","status":"failure","errCode":"59","errCode":"zqSECOND"}"#,
        );
        assert!(
            !twice.contains("59") && !twice.contains("zqSECOND"),
            "{twice}"
        );
        let once = told(r#"{"invoiceId":"made-1","status":7,"status":7,"errCode":"zqONCE"}"#);
        assert!(once.contains("zqONCE"), "{once}");
    }
    check(|| calls::payment_direct(&direct()));
    check(|| calls::sync_payment(&sync()));
    check(|| calls::wallet_payment(&wallet_payment()));
}

/// A value that does not fit does not hide that its field came twice, also beside a code.
#[test]
fn a_repeated_field_is_named_whatever_its_values() {
    let invoice = InvoiceId::new("i");
    for body in [
        r#"{"invoiceId":"i","status":"success","ccy":980,"amount":[7],"amount":4200}"#,
        r#"{"status":"failure","errCode":"59","amount":[7],"amount":4200}"#,
        r#"{"status":[],"ccy":980,"amount":4200,"amount":4200}"#,
    ] {
        for result in [
            finish(calls::invoice_status(&invoice), body),
            finish(calls::sync_payment(&sync()), body),
        ] {
            let Err(Error::Decode(error)) = result else {
                panic!("{body}: {result:?}");
            };
            assert!(
                error.to_string().contains("a repeated field `amount`"),
                "{error}"
            );
        }
    }
}

/// What may stand beside an `errCode` in the four calls that read it as data: the bank's
/// words about the error do not make a repeated one data, anything else does. A single code
/// in an answer that is no invoice is a refusal with all of them.
#[test]
fn what_stands_beside_a_code_that_is_data() {
    let invoice = InvoiceId::new("i");
    let ask = |body: &str| {
        [
            finish(calls::invoice_status(&invoice), body).map(drop),
            finish(calls::sync_payment(&sync()), body).map(drop),
            finish(calls::payment_direct(&direct()), body).map(drop),
            finish(calls::wallet_payment(&wallet_payment()), body).map(drop),
        ]
    };
    let refused = |result: &Result<()>, code: &str| matches!(result, Err(Error::Api(error)) if error.code() == Some(code));
    for (beside, describes) in [
        (r#""message":"no""#, true),
        (r#""errText":"no""#, true),
        (r#""traceId":"t""#, true),
        (r#""errText":"no","message":"no","Trace-Id":"t""#, true),
        (r#""failureReason":"no""#, false),
        (r#""other":"no""#, false),
        (r#""message":"no","other":1"#, false),
    ] {
        for body in [
            format!(r#"{{"errCode":"Q7",{beside}}}"#),
            format!(r#"{{{beside},"errCode":"Q7"}}"#),
        ] {
            for result in ask(&body) {
                assert!(refused(&result, "Q7"), "{body}: {result:?}");
            }
        }
        for body in [
            format!(r#"{{"errCode":"Q6","errCode":"Q7",{beside}}}"#),
            format!(r#"{{"errCode":"Q7",{beside},"errCode":null}}"#),
        ] {
            for result in ask(&body) {
                if describes {
                    assert!(refused(&result, "Q7"), "{body}: {result:?}");
                } else {
                    let Err(Error::Decode(error)) = &result else {
                        panic!("{body}: {result:?}");
                    };
                    assert!(error.to_string().contains("a repeated field `errCode`"));
                }
            }
        }
    }
}
