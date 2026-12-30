//! Which calls may be sent again, and what a rate limiter counts them under, for every
//! function of `calls`. A payment that becomes retryable can take the money twice, and
//! nothing else fails when it does.
//!
//! The expected values are the documented rule (the crate docs, "Repeats"), not what the
//! code answers: every `POST` and the `DELETE` are sent once, `send_receipt` too (each
//! request mails the buyer), the other `GET`s are repeated. Only `t2p_payment_status`
//! has a limiter key, the payment's id: the bank limits it per payment.

use std::collections::BTreeSet;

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
    CardToken, Currency, Email, InitiationKind, InvoiceId, Money, Result, SplitReceiverId,
    WalletId, calls,
};
use monobank_core::RetryClass::{self, Never, Safe};
use monobank_core::{Call, Method};

/// The files whose `endpoints!` lists make up `calls`.
const SOURCES: [&str; 9] = [
    include_str!("../src/invoice.rs"),
    include_str!("../src/merchant.rs"),
    include_str!("../src/monopay.rs"),
    include_str!("../src/pos.rs"),
    include_str!("../src/qr.rs"),
    include_str!("../src/split.rs"),
    include_str!("../src/subscription.rs"),
    include_str!("../src/t2p.rs"),
    include_str!("../src/wallet.rs"),
];

/// The names of the endpoints written in the `endpoints!` lists.
fn endpoints() -> BTreeSet<&'static str> {
    SOURCES
        .iter()
        .flat_map(|source| source.split("\nmonobank_core::endpoints! {").skip(1))
        .filter_map(|list| list.split("\n}").next())
        .flat_map(|list| list.split("\n    pub fn ").skip(1))
        .filter_map(|function| function.split('(').next())
        .collect()
}

#[derive(Default)]
struct Table {
    seen: BTreeSet<&'static str>,
    wrong: Vec<String>,
}

impl Table {
    fn row<T>(
        &mut self,
        name: &'static str,
        method: Method,
        retry: RetryClass,
        limiter_key: Option<&str>,
        call: Result<Call<T>>,
    ) {
        assert!(self.seen.insert(name), "{name} is in the table twice");
        let call = match call {
            Ok(call) => call,
            Err(e) => return self.wrong.push(format!("{name}: refused: {e}")),
        };
        let request = call.request();
        let found = (
            request.method(),
            request.retry_class(),
            request.limiter_key_str(),
        );
        if found != (&method, &retry, limiter_key) {
            self.wrong.push(format!(
                "{name}: {found:?}, not {:?}",
                (method, retry, limiter_key)
            ));
        }
    }
}

fn uah(minor: i64) -> Money {
    Money::new(minor, Currency::UAH)
}

#[test]
#[allow(deprecated)] // `employees` is still a call
fn only_reads_are_repeated_and_only_t2p_has_a_limiter_key() {
    const GET: Method = Method::GET;
    const POST: Method = Method::POST;
    let since: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
    let invoice = InvoiceId::new("i");
    let subscription = SubscriptionId::new("sub-1");
    let mut t = Table::default();

    // Money moves, or the bank does something: once.
    t.row(
        "create_invoice",
        POST,
        Never,
        None,
        calls::create_invoice(&InvoiceRequest::new(uah(4200))),
    );
    t.row(
        "cancel_invoice",
        POST,
        Never,
        None,
        calls::cancel_invoice(&CancelRequest::partial(invoice.clone(), 2100)),
    );
    t.row(
        "finalize_invoice",
        POST,
        Never,
        None,
        calls::finalize_invoice(&FinalizeRequest::new(invoice.clone(), 3000)),
    );
    t.row(
        "remove_invoice",
        POST,
        Never,
        None,
        calls::remove_invoice(&invoice),
    );
    t.row(
        "payment_direct",
        POST,
        Never,
        None,
        calls::payment_direct(&DirectPaymentRequest::new(
            uah(4200),
            CardData::new("4242424242424242", "0642", "123"),
        )),
    );
    t.row(
        "sync_payment",
        POST,
        Never,
        None,
        calls::sync_payment(&SyncPaymentRequest::new(
            uah(4200),
            SyncPaymentSource::Card(SyncCardData::new(
                "4242424242424242",
                CardNumberType::Fpan,
                "0642",
                "05",
            )),
        )),
    );
    t.row(
        "wallet_payment",
        POST,
        Never,
        None,
        calls::wallet_payment(&WalletPaymentRequest::new(
            WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
            uah(4200),
            InitiationKind::Merchant,
        )),
    );
    t.row(
        "delete_card",
        Method::DELETE,
        Never,
        None,
        calls::delete_card(&CardToken::new("67XZtXdR4NpKU3")),
    );
    t.row(
        "qr_reset_amount",
        POST,
        Never,
        None,
        calls::qr_reset_amount(&QrId::new("XJ_DiM4rTd5V")),
    );
    t.row(
        "monopay_import_key",
        POST,
        Never,
        None,
        calls::monopay_import_key(&MonopayKeyImport::new("LS0t").name("shop")),
    );
    t.row(
        "monopay_delete_key",
        POST,
        Never,
        None,
        calls::monopay_delete_key(&MonopayKeyId::new("key-1")),
    );
    t.row(
        "pos_cancel",
        POST,
        Never,
        None,
        calls::pos_cancel(&PosCancelRequest::new(Rrn::new("060189181768"), 4200)),
    );
    t.row(
        "create_subscription",
        POST,
        Never,
        None,
        calls::create_subscription(&SubscriptionRequest::new(uah(9900), Interval::months(1))),
    );
    t.row(
        "cancel_subscription",
        POST,
        Never,
        None,
        calls::cancel_subscription(&subscription, Some(100)),
    );
    t.row(
        "remove_subscription",
        POST,
        Never,
        None,
        calls::remove_subscription(&subscription),
    );
    // A GET, but each request mails the buyer.
    t.row(
        "send_receipt",
        GET,
        Never,
        None,
        calls::send_receipt(&invoice, &Email::new("buyer@example.com")),
    );

    // Reads: repeated.
    t.row(
        "invoice_status",
        GET,
        Safe,
        None,
        calls::invoice_status(&invoice),
    );
    t.row("receipt", GET, Safe, None, calls::receipt(&invoice));
    t.row(
        "fiscal_checks",
        GET,
        Safe,
        None,
        calls::fiscal_checks(&invoice),
    );
    t.row(
        "merchant_details",
        GET,
        Safe,
        None,
        calls::merchant_details(),
    );
    t.row("pubkey", GET, Safe, None, calls::pubkey());
    t.row("submerchants", GET, Safe, None, calls::submerchants());
    t.row("employees", GET, Safe, None, calls::employees());
    t.row(
        "statement",
        GET,
        Safe,
        None,
        calls::statement(&StatementQuery::since(since)),
    );
    t.row("qr_list", GET, Safe, None, calls::qr_list());
    t.row(
        "qr_details",
        GET,
        Safe,
        None,
        calls::qr_details(&QrId::new("XJ_DiM4rTd5V")),
    );
    t.row(
        "wallet",
        GET,
        Safe,
        None,
        calls::wallet(&WalletId::new("w-1")),
    );
    t.row("split_receivers", GET, Safe, None, calls::split_receivers());
    t.row(
        "split_receiver",
        GET,
        Safe,
        None,
        calls::split_receiver(&SplitReceiverId::new("sr_aB3dC5eF7g")),
    );
    t.row("monopay_keys", GET, Safe, None, calls::monopay_keys());
    t.row(
        "pos_cancel_status",
        GET,
        Safe,
        None,
        calls::pos_cancel_status(&CancelRef::new("1234567890")),
    );
    t.row(
        "subscription_status",
        GET,
        Safe,
        None,
        calls::subscription_status(&subscription),
    );
    t.row(
        "subscriptions",
        GET,
        Safe,
        None,
        calls::subscriptions(&SubscriptionListQuery::new(since)),
    );
    t.row(
        "subscription_payments",
        GET,
        Safe,
        None,
        calls::subscription_payments(&SubscriptionPaymentsQuery::new(subscription, since)),
    );
    t.row("t2p_terminals", GET, Safe, None, calls::t2p_terminals());
    t.row(
        "t2p_payment_status",
        GET,
        Safe,
        Some("ext-42"),
        calls::t2p_payment_status(&ExternalPaymentId::new("ext-42")),
    );

    assert!(t.wrong.is_empty(), "{:#?}", t.wrong);
    // A new endpoint needs a row here.
    assert_eq!(t.seen, endpoints());
}
