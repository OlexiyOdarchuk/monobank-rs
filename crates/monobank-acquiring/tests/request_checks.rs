//! What the calls refuse before anything is sent: card data in the wrong places, goods of a
//! refund that cannot be right, addresses the bank cannot call, no currency.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside them"
)]

use monobank_acquiring::invoice::{
    CancelRequest, CardData, CardNumberType, DeviceTokenData, DirectPaymentRequest,
    FinalizeRequest, InvoiceRequest, SyncCardData, SyncPaymentRequest, SyncPaymentSource,
};
use monobank_acquiring::order::FiscalItem;
use monobank_acquiring::subscription::{Interval, SubscriptionRequest, SubscriptionWebhooks};
use monobank_acquiring::wallet::{WalletPaymentRequest, WalletPaymentSource};
use monobank_acquiring::{
    CardToken, Currency, Decimal, Error, InitiationKind, InvoiceId, Money, Result, calls,
};
use monobank_core::Call;

/// The number and the expiry of the spec's examples.
const PAN: &str = "4242424242424242";
const EXP: &str = "0642";
const CVV: &str = "123";

fn uah() -> Money {
    Money::new(4200, Currency::UAH)
}

/// The text of the refusal that `call` must be.
fn refused<T>(call: Result<Call<T>>) -> String {
    match call {
        Err(error @ Error::InvalidRequest(_)) => error.to_string(),
        other => panic!("{other:?}"),
    }
}

fn direct(pan: &str, exp: &str, cvv: &str) -> Result<Call<impl Sized>> {
    let request = DirectPaymentRequest::new(uah(), CardData::new(pan, exp, cvv));
    calls::payment_direct(&request)
}

fn sync(source: SyncPaymentSource) -> Result<Call<impl Sized>> {
    calls::sync_payment(&SyncPaymentRequest::new(uah(), source))
}

fn card(pan: &str, exp: &str, eci: &str) -> SyncCardData {
    SyncCardData::new(pan, CardNumberType::Fpan, exp, eci)
}

#[test]
fn card_data_in_the_wrong_order_is_refused() {
    drop(direct(PAN, EXP, CVV).unwrap());
    // Every other order of the three.
    for (pan, exp, cvv) in [
        (PAN, CVV, EXP),
        (EXP, PAN, CVV),
        (EXP, CVV, PAN),
        (CVV, PAN, EXP),
        (CVV, EXP, PAN),
    ] {
        let text = refused(direct(pan, exp, cvv));
        for value in [PAN, EXP, CVV] {
            assert!(!text.contains(value), "{text}");
        }
    }
}

#[test]
fn card_data_has_its_shape() {
    // 12 to 19 digits (ISO/IEC 7812).
    for pan in ["424242424242", "4242424242424242424"] {
        drop(direct(pan, EXP, CVV).unwrap());
    }
    for pan in [
        "",
        " ",
        "42424242424",
        "42424242424242424242",
        "4242 4242 4242 4242",
        "424242******4242",
        "４２４２４２４２４２４２４２４２",
    ] {
        assert!(refused(direct(pan, EXP, CVV)).contains("pan"), "{pan:?}");
    }
    // 4 digits on an American Express card.
    for cvv in ["123", "1234"] {
        drop(direct(PAN, EXP, cvv).unwrap());
    }
    for exp in ["0142", "1242"] {
        drop(direct(PAN, exp, CVV).unwrap());
    }
    for exp in ["", "0042", "1342", "642", "06/42", "062042", "+642", "ab42"] {
        assert!(refused(direct(PAN, exp, CVV)).contains("exp"), "{exp:?}");
    }
    for cvv in ["", "12", "12345", "12a", " 123"] {
        assert!(refused(direct(PAN, EXP, cvv)).contains("cvv"), "{cvv:?}");
    }
}

#[test]
fn the_data_of_a_sync_payment_has_its_shape() {
    drop(sync(SyncPaymentSource::Card(card(PAN, EXP, "02"))).unwrap());
    drop(sync(SyncPaymentSource::Card(card(PAN, EXP, "02").cvv(CVV))).unwrap());
    // A wallet may give no ECI: the spec requires the field, not a value.
    for eci in ["", "7", "212"] {
        drop(sync(SyncPaymentSource::Card(card(PAN, EXP, eci))).unwrap());
        let data = DeviceTokenData::new(PAN, EXP, eci);
        drop(sync(SyncPaymentSource::ApplePay(data)).unwrap());
    }
    for wrong in [
        card(EXP, PAN, "02"),
        card(PAN, "02", EXP),
        card("02", EXP, PAN),
        card(PAN, EXP, EXP),
        card(PAN, EXP, " "),
        card(PAN, EXP, "2a"),
        card(PAN, EXP, "02").cvv("12345"),
        card(PAN, EXP, "02").cvv(""),
    ] {
        refused(sync(SyncPaymentSource::Card(wrong)));
    }
    for source in [SyncPaymentSource::ApplePay, SyncPaymentSource::GooglePay] {
        drop(sync(source(DeviceTokenData::new(PAN, EXP, "02"))).unwrap());
        for (token, exp, eci) in [
            (EXP, PAN, "02"),
            (PAN, "02", EXP),
            ("02", EXP, PAN),
            ("", EXP, "02"),
            (PAN, EXP, " "),
            (PAN, EXP, "0642"),
        ] {
            let text = refused(sync(source(DeviceTokenData::new(token, exp, eci))));
            assert!(!text.contains(PAN), "{text}");
        }
    }
}

fn goods(name: &str, qty: u32, sum: i64) -> FiscalItem {
    FiscalItem::new(name, Decimal::from(qty), sum, "code-1")
}

#[test]
fn the_goods_of_a_refund_and_a_capture_are_checked_as_a_basket_is() {
    let invoice = || InvoiceId::new("p2_9ZgpZVsl3");
    let cancel = |item: FiscalItem| {
        let request = CancelRequest::partial(invoice(), 100).item(goods("Чай", 1, 100));
        calls::cancel_invoice(&request.item(item))
    };
    let finalize = |item: FiscalItem| {
        let request = FinalizeRequest::new(invoice(), 100).item(goods("Чай", 1, 100));
        calls::finalize_invoice(&request.item(item))
    };
    // A price of 0 is a gift.
    for good in [goods("Кава", 2, 2100), goods("Кава", 1, 0)] {
        drop(cancel(good.clone()).unwrap());
        drop(finalize(good).unwrap());
    }
    for wrong in [
        goods("", 1, 100),
        goods(" ", 1, 100),
        goods("Кава", 0, 100),
        goods("Кава", 1, -1),
        goods("Кава", 2, i64::MAX),
    ] {
        for text in [refused(cancel(wrong.clone())), refused(finalize(wrong))] {
            assert!(text.contains("line 1") && !text.contains("Кава"), "{text}");
        }
    }
}

#[test]
fn the_bank_calls_only_web_addresses() {
    let hooks = |url: &str| -> [Result<()>; 5] {
        let card = CardData::new(PAN, EXP, CVV);
        let token = WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3"));
        let subscription =
            |hooks| SubscriptionRequest::new(uah(), Interval::days(1)).webhooks(hooks);
        [
            calls::create_invoice(&InvoiceRequest::new(uah()).webhook_url(url)).map(drop),
            calls::payment_direct(&DirectPaymentRequest::new(uah(), card).webhook_url(url))
                .map(drop),
            calls::wallet_payment(
                &WalletPaymentRequest::new(token, uah(), InitiationKind::Merchant).webhook_url(url),
            )
            .map(drop),
            calls::create_subscription(&subscription(SubscriptionWebhooks::new().charge_url(url)))
                .map(drop),
            calls::create_subscription(&subscription(SubscriptionWebhooks::new().status_url(url)))
                .map(drop),
        ]
    };
    for url in [
        "https://shop.example/hook",
        "http://shop.example/hook",
        "HTTPS://shop.example/hook",
    ] {
        assert!(hooks(url).iter().all(Result::is_ok), "{url}");
    }
    for url in [
        "myshop://hook",
        "ftp://shop.example/hook",
        "ws://shop.example",
    ] {
        for refusal in hooks(url) {
            let text = refusal.unwrap_err().to_string();
            assert!(text.contains("http") && !text.contains("shop"), "{text}");
        }
    }
    // The buyer's browser may open an app.
    drop(calls::create_invoice(&InvoiceRequest::new(uah()).redirect_url("myshop://paid")).unwrap());
}

#[test]
fn currency_0_is_refused() {
    let none = Money::new(4200, Currency::new(0));
    let card = CardData::new(PAN, EXP, CVV);
    let token = WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3"));
    let source = SyncPaymentSource::Card(SyncCardData::new(PAN, CardNumberType::Fpan, EXP, "02"));
    for text in [
        refused(calls::create_invoice(&InvoiceRequest::new(none))),
        refused(calls::payment_direct(&DirectPaymentRequest::new(
            none, card,
        ))),
        refused(calls::sync_payment(&SyncPaymentRequest::new(none, source))),
        refused(calls::wallet_payment(&WalletPaymentRequest::new(
            token,
            none,
            InitiationKind::Merchant,
        ))),
        refused(calls::create_subscription(&SubscriptionRequest::new(
            none,
            Interval::days(1),
        ))),
    ] {
        assert!(text.contains("currency"), "{text}");
    }
}
