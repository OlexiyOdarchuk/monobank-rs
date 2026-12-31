//! What every call that changes something tells its caller for each kind of answer, through
//! both clients (`monobank_core::write_answers` has the kinds and the rules).

#![cfg(all(feature = "tokio", feature = "blocking"))]

use std::path::Path;

use monobank_acquiring::invoice::{
    CancelRequest, CardData, CardNumberType, DirectPaymentRequest, FinalizeRequest, InvoiceRequest,
    SyncCardData, SyncPaymentRequest, SyncPaymentSource,
};
use monobank_acquiring::monopay::{MonopayKeyId, MonopayKeyImport};
use monobank_acquiring::pos::{PosCancelRequest, Rrn};
use monobank_acquiring::qr::QrId;
use monobank_acquiring::subscription::{Interval, SubscriptionId, SubscriptionRequest};
use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Client, Currency, Email, InitiationKind, InvoiceId, Money, blocking,
};
use monobank_core::write_answers::{Bank, Repeat::Never, Reply, Table, names_what_was_made};

#[tokio::test]
async fn every_write_says_whether_it_may_have_been_done() {
    let bank = Bank::default();
    let client = monobank_core::__client_of!(bank, Client::builder("token"));
    let blocking = monobank_core::__client_of!(bank, blocking::Client::builder("token"));
    let price = Money::new(4200, Currency::UAH);
    let id = InvoiceId::new("i");
    let subscription = SubscriptionId::new("s");
    let card = CardToken::new("67XZtXdR4NpKU3");
    let direct = DirectPaymentRequest::new(price, CardData::new("4242424242424242", "0642", "123"));
    let sync = SyncPaymentRequest::new(
        price,
        SyncPaymentSource::Card(SyncCardData::new(
            "4242424242424242",
            CardNumberType::Fpan,
            "0642",
            "05",
        )),
    );
    let by_token = WalletPaymentRequest::new(
        WalletPaymentSource::Card(card.clone()),
        price,
        InitiationKind::Merchant,
    );
    let mut table = Table::default();
    monobank_core::__every_write_answers!(table, bank, client, blocking;
        create_invoice(&InvoiceRequest::new(price)) =>
            Never, 200, r#"{"invoiceId":"i","pageUrl":"https://pay.mbnk.biz/i"}"#;
        cancel_invoice(&CancelRequest::partial(id.clone(), 2100)) =>
            Never, 200, r#"{"status":"processing"}"#;
        finalize_invoice(&FinalizeRequest::new(id.clone(), 3000)) =>
            Never, 200, r#"{"status":"success"}"#;
        remove_invoice(&id) => Never, 200;
        payment_direct(&direct) => Never, 200, r#"{"invoiceId":"i","status":"processing"}"#, CODE_IS_DATA;
        sync_payment(&sync) =>
            Never, 200, r#"{"invoiceId":"i","status":"success","amount":4200,"ccy":980}"#, CODE_IS_DATA;
        // A GET, but the bank sends a letter each time.
        send_receipt(&id, &Email::new("buyer@example.com")) => Never, 200, r"{}";
        monopay_import_key(&MonopayKeyImport::new("LS0t").name("shop")) =>
            Never, 200, r#"{"result":{"keyId":"k"}}"#;
        monopay_delete_key(&MonopayKeyId::new("k")) => Never, 200;
        pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200)) =>
            Never, 200, r#"{"status":"processing"}"#;
        qr_reset_amount(&QrId::new("XJ_DiM4rTd5V")) => Never, 200;
        create_subscription(&SubscriptionRequest::new(price, Interval::months(1))) =>
            Never, 200, r#"{"subscriptionId":"s","pageUrl":"https://pay.mbnk.biz/s"}"#;
        remove_subscription(&subscription) => Never, 200;
        cancel_subscription(&subscription, Some(100)) => Never, 200;
        // A repeat's answer cannot be told from the one to a wrong token.
        delete_card(&card) => Never, 200;
        wallet_payment(&by_token) => Never, 200, r#"{"invoiceId":"i","status":"processing"}"#, CODE_IS_DATA;
    );
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    table.finish(
        &src,
        &[
            "invoice_status",
            "receipt",
            "fiscal_checks",
            "merchant_details",
            "pubkey",
            "statement",
            "submerchants",
            "employees",
            "monopay_keys",
            "pos_cancel_status",
            "qr_list",
            "qr_details",
            "split_receivers",
            "split_receiver",
            "subscription_status",
            "subscription_payments",
            "subscriptions",
            "t2p_terminals",
            "t2p_payment_status",
            "wallet",
        ],
        &[],
    );

    // The bank refuses, but sends the id of what it made.
    macro_rules! named {
        ($($call:ident($arg:expr), $field:literal, $made:literal;)*) => {$(
            let made = [Reply::new(200, concat!(r#"{"errCode":"X","errText":"no","#, $made, "}"))];
            for (_, result, _) in monobank_core::__with_both!(bank, &made, client, blocking;
                $call($arg))
            {
                names_what_was_made(&result, $field);
            }
        )*};
    }
    named!(
        create_invoice(&InvoiceRequest::new(price)), "invoiceId", r#""invoiceId":"made-1""#;
        create_subscription(&SubscriptionRequest::new(price, Interval::months(1))),
            "subscriptionId", r#""subscriptionId":"made-1""#;
        monopay_import_key(&MonopayKeyImport::new("LS0t").name("shop")),
            "result.keyId", r#""result":{"keyId":"made-1"}"#;
        pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200)),
            "tranId", r#""status":"ok","tranId":"made-1""#;
    );
}
