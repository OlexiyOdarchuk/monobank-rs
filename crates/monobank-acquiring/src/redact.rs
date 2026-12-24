//! `Debug` output without personal data, card data or the paths of your URLs.

use core::fmt;

use crate::prelude::*;

/// Stands in for a value with personal data (a name, a tax number) in `Debug`, so
/// `tracing::debug!(?row)` does not write it to a log.
pub(crate) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// A name as its first letter and `***`: enough to tell two apart in a log.
pub(crate) struct Initial<'a>(pub(crate) &'a str);

impl fmt::Debug for Initial<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(first) = self.0.chars().next() {
            write!(f, "{first}")?;
        }
        f.write_str("***")
    }
}

/// `Some(***)` or `None`: shows whether an optional value is there, not what it is.
pub(crate) fn redact_opt<T>(value: Option<&T>) -> Option<Redacted> {
    value.map(|_| Redacted)
}

/// A URL as its origin and `/***`: the path or query of a webhook or redirect URL is
/// often its only secret, and may carry an order number or a phone. A scheme with no
/// origin of its own (`myshop://`) shows only the scheme, as `myshop://***`; without
/// `//` (`mailto:`) nothing is shown, `***`. Without `std` (no URL parser), `***`.
pub(crate) struct UrlOrigin<'a>(pub(crate) &'a str);

impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(feature = "std")]
        if let Ok(url) = url::Url::parse(self.0) {
            // http(s), ws(s) and ftp: scheme, host and port.
            if url.origin().is_tuple() {
                return write!(f, "{}/***", url.origin().ascii_serialization());
            }
            // An app's own scheme (`myapp://`) has an opaque origin (`null`), and its
            // "host" or path can carry anything: the scheme only. Without `//` after
            // the colon the "scheme" may be a user name of a mistyped URL
            // (`ivan:secret@host`), so nothing is shown.
            if has_authority(self.0, url.scheme()) {
                return write!(f, "{}://***", url.scheme());
            }
        }
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("***")
        }
    }
}

/// Whether `text` is `scheme://...`: the parser lowercases the scheme, and ASCII case
/// does not change its length.
#[cfg(feature = "std")]
fn has_authority(text: &str, scheme: &str) -> bool {
    text.get(scheme.len()..)
        .is_some_and(|rest| rest.starts_with("://"))
}

/// `Some(origin/***)` or `None`, for an optional URL.
pub(crate) fn origin_opt(url: Option<&String>) -> Option<UrlOrigin<'_>> {
    url.map(|url| UrlOrigin(url))
}

/// A map of your own data as its keys, each value `***`: the keys are names you chose,
/// the values may be anything, a buyer's phone included.
pub(crate) struct KeysOnly<'a>(pub(crate) Vec<&'a str>);

impl fmt::Debug for KeysOnly<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|key| (key, Redacted)))
            .finish()
    }
}

/// The size of a large value (a PDF in base64) instead of the value.
pub(crate) struct Len(pub(crate) usize);

impl fmt::Debug for Len {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0)
    }
}

/// A card number for `Debug`: its last four digits (`***1111`), as a card mask is
/// shown elsewhere in the SDK, or `***` for a value too short to be a card number.
pub(crate) struct PanMask<'a>(pub(crate) &'a str);

impl fmt::Debug for PanMask<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pan = self.0;
        // Fewer than 13 characters is no card number; its last four would be a third
        // of it.
        match pan.get(pan.len().saturating_sub(4)..) {
            Some(tail) if pan.len() >= 13 && pan.is_ascii() => write!(f, "***{tail}"),
            _ => f.write_str("***"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same cases in every API crate: the origin of an http(s) URL, the scheme of
    /// an app URL with `//`, nothing of anything else.
    #[test]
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
            ("myapp://x", "myapp://***"),
            ("MyApp://pay/1042?code=77", "myapp://***"),
            ("myapp:done", "***"),
            // A mistyped URL: its "scheme" is a user name.
            ("ivan:secret@host.example", "***"),
        ] {
            assert_eq!(format!("{:?}", UrlOrigin(url)), shown, "{url}");
        }
    }

    #[test]
    fn pan_mask_keeps_six_and_four() {
        assert_eq!(format!("{:?}", PanMask("4242424242424242")), "***4242");
        assert_eq!(format!("{:?}", PanMask("123456789012")), "***");
        assert_eq!(format!("{:?}", PanMask("")), "***");
        assert_eq!(format!("{:?}", PanMask("4242424242424€42")), "***");
        assert_eq!(format!("{:?}", redact_opt(Some(&1))), "Some(***)");
    }

    #[test]
    fn url_origin_drops_the_path_and_query() {
        assert_eq!(
            format!(
                "{:?}",
                UrlOrigin("https://shop.example:8443/mono/s3cret?order=1042#x")
            ),
            "https://shop.example:8443/***"
        );
        assert_eq!(format!("{:?}", UrlOrigin("not a url")), "***");
        assert_eq!(format!("{:?}", UrlOrigin("mailto:a@b.example")), "***");
        assert_eq!(
            format!("{:?}", UrlOrigin("myshop://pay/order/1042?code=77")),
            "myshop://***"
        );
        assert_eq!(format!("{:?}", UrlOrigin("")), "\"\"");
        assert_eq!(format!("{:?}", origin_opt(None)), "None");
        assert_eq!(format!("{:?}", KeysOnly(vec!["phone"])), "{\"phone\": ***}");
        assert_eq!(format!("{:?}", Len(3)), "<3 bytes>");
    }

    /// Text that must never be in a `Debug`: paths, queries and fragments of URLs, and
    /// free text you or the buyer wrote.
    const HIDDEN: [&str; 7] = [
        "s3cret",
        "order=1042",
        "#frag",
        "Іваненко",
        "Петро",
        "call me",
        "+380",
    ];

    fn assert_hidden(debug: &str) {
        for text in HIDDEN {
            assert!(!debug.contains(text), "{text} in {debug}");
        }
        assert!(debug.contains("https://shop.example/***"), "{debug}");
    }

    const URL: &str = "https://shop.example/mono/s3cret?order=1042#frag";

    fn order() -> crate::order::MerchantPaymInfo {
        crate::order::MerchantPaymInfo::new()
            .reference("Іваненко order")
            .destination("for Петро")
            .comment("call me")
            .metadata("phone", "+380000000000")
    }

    #[test]
    fn requests_show_the_origin_of_urls_and_hide_free_text() {
        use std::time::Duration;

        use monobank_types::{Currency, Money};

        use crate::common::{CardToken, InitiationKind};
        use crate::invoice::{
            CardData, CardNumberType, DirectPaymentRequest, InvoiceRequest, SyncCardData,
            SyncPaymentRequest, SyncPaymentSource,
        };
        use crate::subscription::{Interval, SubscriptionRequest, SubscriptionWebhooks};
        use crate::wallet::{WalletPaymentRequest, WalletPaymentSource};

        let amount = Money::new(42_00, Currency::UAH);
        let invoice = InvoiceRequest::new(amount)
            .merchant_paym_info(order())
            .redirect_url(URL)
            .success_url(URL)
            .fail_url(URL)
            .webhook_url(URL);
        let debug = format!("{invoice:?}");
        assert_hidden(&debug);
        assert_eq!(
            debug.matches("https://shop.example/***").count(),
            4,
            "{debug}"
        );
        assert!(debug.contains("\"phone\": ***"), "{debug}");

        let card = CardData::new("4242424242424242", "1230", "123");
        let direct = DirectPaymentRequest::new(amount, card)
            .merchant_paym_info(order())
            .webhook_url(URL)
            .redirect_url(URL);
        assert_hidden(&format!("{direct:?}"));

        let wallet = WalletPaymentRequest::new(
            WalletPaymentSource::Card(CardToken::new("67XZtXdR4NpKU3")),
            amount,
            InitiationKind::Merchant,
        )
        .merchant_paym_info(order())
        .redirect_url(URL)
        .webhook_url(URL);
        assert_hidden(&format!("{wallet:?}"));

        let sync = SyncPaymentRequest::new(
            amount,
            SyncPaymentSource::Card(SyncCardData::new(
                "4242424242424242",
                CardNumberType::Fpan,
                "1230",
                "05",
            )),
        )
        .reference("Іваненко order")
        .destination("for Петро");
        let debug = format!("{sync:?}");
        for text in HIDDEN {
            assert!(!debug.contains(text), "{text} in {debug}");
        }

        let subscription = SubscriptionRequest::new(amount, Interval::months(1))
            .redirect_url(URL)
            .webhooks(SubscriptionWebhooks::new().charge_url(URL).status_url(URL))
            .validity(Duration::from_secs(60));
        let debug = format!("{subscription:?}");
        assert_hidden(&debug);
        assert_eq!(
            debug.matches("https://shop.example/***").count(),
            3,
            "{debug}"
        );
    }

    #[test]
    fn responses_show_the_origin_of_urls_and_hide_free_text() {
        use crate::invoice::{FiscalCheck, PaymentResult};
        use crate::merchant::StatementItem;

        let payment: PaymentResult = serde_json::from_str(&format!(
            r#"{{"invoiceId":"p2_x","tdsUrl":"{URL}","status":"processing","amount":1,"ccy":980,
            "createdDate":"2026-12-16T10:00:00Z","modifiedDate":"2026-12-16T10:00:00Z"}}"#
        ))
        .unwrap();
        assert_hidden(&format!("{payment:?}"));

        let check: FiscalCheck = serde_json::from_str(&format!(
            r#"{{"id":"c1","type":"sale","status":"done","taxUrl":"{URL}","file":"Іваненко",
            "fiscalizationSource":"checkbox"}}"#
        ))
        .unwrap();
        let debug = format!("{check:?}");
        assert_hidden(&debug);
        assert!(debug.contains("<16 bytes>"), "{debug}");

        let item: StatementItem = serde_json::from_str(
            r#"{"invoiceId":"p2_x","status":"success","date":"2026-12-16T10:00:00Z","amount":1,
            "ccy":980,"reference":"Іваненко order","destination":"for Петро",
            "metadata":{"phone":"+380000000000"}}"#,
        )
        .unwrap();
        let debug = format!("{item:?}");
        for text in HIDDEN {
            assert!(!debug.contains(text), "{text} in {debug}");
        }
        assert!(debug.contains("\"phone\": ***"), "{debug}");
    }

    #[test]
    #[allow(deprecated)] // the deprecated `Employee` must still hide the name
    fn receipts_goods_and_refund_references_are_hidden() {
        use crate::InvoiceId;
        use crate::common::Decimal;
        use crate::invoice::{CancelOperation, CancelRequest, Receipt};
        use crate::merchant::Employee;
        use crate::order::{BasketItem, FiscalItem};

        let receipt: Receipt = serde_json::from_str(r#"{"file":"Іваненко"}"#).unwrap();
        assert_eq!(format!("{receipt:?}"), "Receipt { file: <16 bytes> }");

        let basket = BasketItem::new("Табуретка", Decimal::from(1), 1, "stool")
            .header("for Петро")
            .footer("call me");
        let fiscal = FiscalItem::new("Табуретка", Decimal::from(1), 1, "stool")
            .header("for Петро")
            .footer("call me");
        let refund = CancelRequest::full(InvoiceId::new("p2_x"))
            .ext_ref("Іваненко refund")
            .item(fiscal.clone());
        let operation: CancelOperation = serde_json::from_str(
            r#"{"status":"success","createdDate":"2026-12-16T10:00:00Z",
            "modifiedDate":"2026-12-16T10:00:00Z","extRef":"Іваненко refund"}"#,
        )
        .unwrap();
        let employee: Employee =
            serde_json::from_str(r#"{"id":"e1","name":"Петро","extRef":"Іваненко"}"#).unwrap();
        for debug in [
            format!("{basket:?}"),
            format!("{fiscal:?}"),
            format!("{refund:?}"),
            format!("{operation:?}"),
            format!("{employee:?}"),
        ] {
            for text in HIDDEN {
                assert!(!debug.contains(text), "{text} in {debug}");
            }
        }
    }

    /// Checks that none of `hidden` is in `{:?}` or `{:#?}` of `value`, and all of
    /// `shown` are in `{:?}`.
    fn check<T: fmt::Debug>(value: &T, hidden: &[&str], shown: &[&str]) {
        let debug = format!("{value:?}");
        for text in hidden {
            assert!(!debug.contains(text), "{text} in {debug}");
            let pretty = format!("{value:#?}");
            assert!(!pretty.contains(text), "{text} in {pretty}");
        }
        for text in shown {
            assert!(debug.contains(text), "{text} not in {debug}");
        }
    }

    /// Fake personal data: a test card number, an IBAN, a phone, a name, an e-mail, a
    /// tax number.
    const CARD: &str = "4111111111111111";
    const BIN: &str = "411111";
    const IBAN: &str = "UA213223130000026007233566001";
    const PHONE: &str = "+380671234567";
    const NAME: &str = "Шевченко Тарас";
    const EMAIL: &str = "taras@example.com";
    const EDRPOU: &str = "3456789012";

    #[test]
    fn card_numbers_show_only_the_last_four() {
        let card = crate::invoice::CardData::new(CARD, "1230", "123");
        check(&card, &[CARD, BIN, "1230"], &["***1111"]);
    }

    #[test]
    fn goods_names_and_icons_are_hidden() {
        use crate::common::Decimal;
        use crate::order::{BasketItem, FiscalItem, MerchantPaymInfo};

        let basket = BasketItem::new(NAME, Decimal::from(1), 4200, "sku-1")
            .icon("https://cdn.shop.example/u/taras.png");
        check(
            &basket,
            &[NAME, "taras.png"],
            &["sku-1", "4200", "icon: Some(***)"],
        );
        let fiscal = FiscalItem::new(NAME, Decimal::from(1), 4200, "sku-1");
        check(&fiscal, &[NAME], &["sku-1", "4200"]);
        let info = MerchantPaymInfo::new()
            .customer_email(EMAIL)
            .basket_item(basket);
        check(&info, &[NAME, EMAIL, PHONE], &["sku-1"]);
    }

    #[test]
    fn merchant_name_and_code_are_hidden() {
        use crate::merchant::MerchantDetails;

        let merchant: MerchantDetails = serde_json::from_str(&format!(
            r#"{{"merchantId":"m-12","merchantName":"{NAME}","edrpou":"{EDRPOU}"}}"#
        ))
        .unwrap();
        check(&merchant, &[NAME, EDRPOU, "Тарас"], &["m-12", "Ш***"]);
    }

    #[test]
    fn tap_to_phone_masked_pan_is_hidden() {
        use crate::t2p::T2pPayment;

        // `cardMask` is the card's brand, despite its name (see `T2pPayment`).
        let payment: T2pPayment = serde_json::from_str(
            r#"{"amount":4200,"ccy":"980","maskedPan":"411111******1111",
            "cardMask":"Visa","transactionId":"tr-77","rrn":"r-88"}"#,
        )
        .unwrap();
        check(
            &payment,
            &[BIN, "******1111"],
            &["4200", "tr-77", "r-88", "Visa"],
        );
    }

    #[test]
    fn monopay_key_names_are_hidden() {
        use crate::monopay::{MonopayKey, MonopayKeyImport};

        let import = MonopayKeyImport::new("BASE64KEY").name(NAME);
        check(&import, &[NAME], &["BASE64KEY", "key_name: Some(***)"]);
        let key: MonopayKey = serde_json::from_str(&format!(
            r#"{{"keyId":"k-5","keyValue":"BASE64KEY","keyName":"{NAME}"}}"#
        ))
        .unwrap();
        check(&key, &[NAME], &["k-5", "key_name: Some(***)"]);
    }

    #[test]
    fn bank_links_show_only_their_origin() {
        use crate::invoice::CreatedInvoice;
        use crate::qr::QrCashDesk;
        use crate::subscription::CreatedSubscription;

        let invoice: CreatedInvoice = serde_json::from_str(
            r#"{"invoiceId":"p2_x","pageUrl":"https://pay.mbnk.biz/p2_x?phone=380671234567",
            "appUrl":"monobank://pay/p2_x?phone=380671234567"}"#,
        )
        .unwrap();
        check(
            &invoice,
            &["380671234567", "/pay/"],
            &["p2_x", "https://pay.mbnk.biz/***", "monobank://***"],
        );
        let desk: QrCashDesk = serde_json::from_str(
            r#"{"qrId":"q-1","shortQrId":"s-1","amountType":"merchant",
            "pageUrl":"https://pay.mbnk.biz/q-1?n=380671234567"}"#,
        )
        .unwrap();
        check(
            &desk,
            &["380671234567"],
            &["q-1", "https://pay.mbnk.biz/***"],
        );
        let subscription: CreatedSubscription = serde_json::from_str(
            r#"{"subscriptionId":"sub-1","pageUrl":"https://pay.mbnk.biz/sub-1?n=380671234567"}"#,
        )
        .unwrap();
        check(
            &subscription,
            &["380671234567"],
            &["sub-1", "https://pay.mbnk.biz/***"],
        );
    }

    #[test]
    fn redirect_links_of_any_scheme_show_only_the_scheme_or_origin() {
        use monobank_types::{Currency, Money};

        use crate::invoice::InvoiceRequest;

        let invoice = InvoiceRequest::new(Money::new(42_00, Currency::UAH))
            .redirect_url("myshop://paid/1042?phone=380671234567")
            .webhook_url("https://user:pw@shop.example:8443/hook/s3cret?iban=UA21");
        check(
            &invoice,
            &["380671234567", "s3cret", "user:pw", "UA21", "/paid"],
            &["myshop://***", "https://shop.example:8443/***", "4200"],
        );
    }

    #[test]
    fn receivers_and_submerchants_hide_codes_names_and_ibans() {
        use crate::merchant::Submerchant;
        use crate::split::SplitReceiverDetails;

        let receiver: SplitReceiverDetails = serde_json::from_str(&format!(
            r#"{{"id":"sr-1","edrpou":"{EDRPOU}","name":"{NAME}","status":"active","iban":"{IBAN}"}}"#
        ))
        .unwrap();
        check(&receiver, &[EDRPOU, NAME, IBAN], &["sr-1", "Active"]);
        let submerchant: Submerchant = serde_json::from_str(&format!(
            r#"{{"code":"sub-9","edrpou":"{EDRPOU}","iban":"{IBAN}","owner":"{NAME}"}}"#
        ))
        .unwrap();
        check(&submerchant, &[EDRPOU, NAME, IBAN], &["sub-9"]);
    }
}
