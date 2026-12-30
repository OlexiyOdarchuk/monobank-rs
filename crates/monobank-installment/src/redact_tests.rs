//! `Debug` of every type with personal data: fake values in, none of them out.

use core::fmt;

use jiff::civil::date;
use monobank_types::{Currency, Money};

use crate::common::{Initial, UrlOrigin};
use crate::guarantee::GuaranteeLetter;
use crate::order::{CreateOrderRequest, OrderInvoice, Product, SalesChannel};
use crate::prelude::*;
use crate::qr::QrCartRequest;
use crate::validate::ClientValidation;
use crate::{Iban, Phone, QrId, StoreOrderId};

/// Fake personal data: an IBAN, a phone, a name, a tax number, an ЄДРПОУ code.
const IBAN: &str = "UA213223130000026007233566001";
const PHONE: &str = "+380671234567";
const NAME: &str = "Шевченко Тарас";
const INN: &str = "3456789012";
const EDRPOU: &str = "12345678";

/// A callback URL in `Debug`, with `std`, or without it, where there is no URL parser
/// and nothing of the URL is shown.
const fn callback(with_std: &'static str, without: &'static str) -> &'static str {
    if cfg!(feature = "std") {
        with_std
    } else {
        without
    }
}

/// Checks that none of `hidden` is in `{:?}` or `{:#?}` of `value`, and all of `shown`
/// are in `{:?}`.
fn check<T: fmt::Debug>(value: &T, hidden: &[&str], shown: &[&str]) {
    let debug = format!("{value:?}");
    let pretty = format!("{value:#?}");
    for text in hidden {
        assert!(!debug.contains(text), "{text} in {debug}");
        assert!(!pretty.contains(text), "{text} in {pretty}");
    }
    for text in shown {
        assert!(debug.contains(text), "{text} not in {debug}");
    }
}

#[test]
fn phones_are_hidden_entirely() {
    let phone = Phone::new(PHONE);
    check(&phone, &[PHONE, "67", "4567"], &["Phone(***)"]);
}

#[test]
fn order_requests_hide_phones_goods_merchant_data_and_callback_paths() {
    let price = Money::new(249_999, Currency::UAH);
    let order = CreateOrderRequest::new(
        StoreOrderId::new("ORD-1042"),
        Phone::new(PHONE),
        price,
        OrderInvoice::new("INV-77", date(2026, 12, 24), SalesChannel::Internet),
        [3, 6],
        [Product::new(NAME, 1, price)],
    )
    .result_callback("https://shop.example:8443/cb/s3cret?phone=380671234567")
    .seller_phone(Phone::new("+380501112233"))
    .merchant_store_name(NAME)
    .merchant_edrpou(EDRPOU)
    .merchant_iban(Iban::new(IBAN));
    check(
        &order,
        &[
            PHONE,
            "380671234567",
            "+380501112233",
            NAME,
            "Тарас",
            EDRPOU,
            IBAN,
            "s3cret",
            "Ш***",
        ],
        &[
            "store_name: Some(***)",
            "ORD-1042",
            "INV-77",
            "249999",
            callback(
                "https://shop.example:8443/***",
                "result_callback: Some(***)",
            ),
            "UA***6001",
        ],
    );
}

#[test]
fn qr_carts_hide_goods_and_callback_paths() {
    let cart = QrCartRequest::new(
        QrId::new("qr-5"),
        StoreOrderId::new("ORD-1042"),
        [Product::new(NAME, 2, Money::new(10_000, Currency::UAH))],
        "myshop://installment/cb?phone=380671234567",
    );
    check(
        &cart,
        &[NAME, "380671234567", "/cb"],
        &[
            "qr-5",
            "ORD-1042",
            callback("myshop://***", "result_callback: ***"),
        ],
    );
}

#[test]
fn guarantee_letters_hide_people_codes_accounts_and_seals() {
    let letter: GuaranteeLetter = serde_json::from_str(&format!(
        r#"{{"header":{{"request_id":"req-1","organization_id":"21133352"}},
        "expansion":{{"customer":{{"first_name":"Тарас","last_name":"Шевченко","inn":"{INN}",
        "document":{{"passport":{{"number":"548967","series":"АК"}}}}}},
        "payment_destination":{{"dest_id":"{EDRPOU}","dest_name":"{NAME}","dest_mfo":"305299",
        "dest_acc_number":"{IBAN}"}},
        "bank":{{"agreement":"КД-0001","bank_name":"ПАТ Банк","bank_executive":"Петренко Іван"}},
        "sign":"SIGNATURE-BASE64","stamp":"STAMP-BASE64"}}}}"#
    ))
    .unwrap();
    check(
        &letter,
        &[
            INN,
            "548967",
            EDRPOU,
            NAME,
            "Тарас",
            IBAN,
            "Петренко",
            "SIGNATURE-BASE64",
            "STAMP-BASE64",
        ],
        &["req-1", "КД-0001", "305299", "UA***6001"],
    );
}

#[test]
fn client_validation_hides_the_person() {
    let validation: ClientValidation = serde_json::from_str(&format!(
        r#"{{"found":true,"client":{{"first_name":"Тарас","last_name":"Шевченко","inn":"{INN}"}}}}"#
    ))
    .unwrap();
    check(&validation, &["Тарас", "Шевченко", INN], &["found: true"]);
}

#[test]
fn order_details_hide_the_card_and_account() {
    let details: crate::order::OrderDetails = serde_json::from_str(&format!(
        r#"{{"store_order_id":"ORD-1042","maskedCard":"4111 11** **** 1111","iban":"{IBAN}"}}"#
    ))
    .unwrap();
    check(
        &details,
        &[IBAN, "4111 11"],
        &["ORD-1042", "***1111", "UA***6001"],
    );
}

#[test]
fn initials_hide_single_characters() {
    for (name, shown) in [("", "***"), ("A", "***"), ("Ї", "***"), ("Їж", "Ї***")] {
        assert_eq!(format!("{:?}", Initial(name)), shown);
    }
}

#[test]
fn iban_mask_boundaries() {
    for (iban, shown) in [
        ("UA12345", "Iban(***)"),
        ("UA123456", "Iban(***)"),
        ("UA1234567", "Iban(UA***4567)"),
        ("UA123Ї4567", "Iban(***)"),
    ] {
        assert_eq!(format!("{:?}", Iban::new(iban)), shown);
    }
}

#[test]
fn card_mask_boundaries() {
    for (card, shown) in [
        ("12345", "MaskedCard(***)"),
        ("123456", "MaskedCard(***)"),
        ("1234567", "MaskedCard(***4567)"),
        ("12Ї34567", "MaskedCard(***)"),
    ] {
        assert_eq!(format!("{:?}", crate::MaskedCard::new(card)), shown);
    }
}

/// The same cases in every API crate: the origin of an http(s) URL, the scheme of
/// an app URL with `//`, nothing of anything else.
#[test]
#[cfg(feature = "std")]
fn url_origin_cases() {
    for (url, shown) in [
        (
            "https://e.example:8443/s3cret?order=1042#x",
            "https://e.example:8443/***",
        ),
        ("http://ivan:secret@e.example/p", "http://e.example/***"),
        ("", "\"\""),
        ("not a url", "***"),
        ("mailto:ivan@e.example", "***"),
        ("myapp://shop/x", "myapp://***"),
        ("HTTPS://Shop.Example:443/x", "https://shop.example/***"),
        ("https:x", "***"),
        ("https:/x/y", "***"),
        ("https:///x/y", "***"),
        ("http:///x", "***"),
        ("blob:https://h/x", "***"),
        ("file:///etc/passwd", "***"),
        ("MyApp://pay/1042?code=77", "myapp://***"),
        ("myapp:done", "***"),
        // A mistyped URL: its "scheme" is a user name.
        ("ivan:secret@host.example", "***"),
    ] {
        assert_eq!(format!("{:?}", UrlOrigin(url)), shown, "{url}");
    }
}

/// Without `std` only an empty URL shows as empty; of any other nothing is shown, not
/// even the host.
#[test]
#[cfg(not(feature = "std"))]
fn without_std_a_url_shows_nothing() {
    for (url, shown) in [
        ("", "\"\""),
        ("https://e.example:8443/s3cret?order=1042#x", "***"),
        ("myapp://pay/1042?code=77", "***"),
        ("not a url", "***"),
    ] {
        assert_eq!(format!("{:?}", UrlOrigin(url)), shown, "{url}");
    }
}
