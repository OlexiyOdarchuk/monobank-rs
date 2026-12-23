//! `Debug` output without personal data, card data or the paths of your URLs.

use std::fmt;

use url::Url;

/// Stands in for a value with personal data (a name, a tax number) in `Debug`, so
/// `tracing::debug!(?row)` does not write it to a log.
pub(crate) struct Redacted;

impl fmt::Debug for Redacted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// `Some(***)` or `None`: shows whether an optional value is there, not what it is.
pub(crate) fn redact_opt<T>(value: Option<&T>) -> Option<Redacted> {
    value.map(|_| Redacted)
}

/// A URL as its origin and `/***`: the path or query of a webhook or redirect URL is
/// often its only secret, and may carry an order number.
pub(crate) struct UrlOrigin<'a>(pub(crate) &'a str);

impl fmt::Debug for UrlOrigin<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match Url::parse(self.0) {
            Ok(url) if url.has_host() => {
                write!(f, "{}/***", url.origin().ascii_serialization())
            }
            _ if self.0.is_empty() => f.write_str("\"\""),
            _ => f.write_str("***"),
        }
    }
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

/// A card number for `Debug`: the first six and the last four digits, as on a receipt
/// (PCI DSS allows no more), or `***` for a value too short to be a card number.
pub(crate) struct PanMask<'a>(pub(crate) &'a str);

impl fmt::Debug for PanMask<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pan = self.0;
        let digits = pan.len();
        // Fewer than 13 characters is no card number; showing 10 of them would show
        // almost all of it.
        match (pan.get(..6), pan.get(digits.saturating_sub(4)..)) {
            (Some(head), Some(tail)) if digits >= 13 && pan.is_ascii() => {
                write!(f, "\"{head}******{tail}\"")
            }
            _ => f.write_str("***"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pan_mask_keeps_six_and_four() {
        assert_eq!(
            format!("{:?}", PanMask("4242424242424242")),
            "\"424242******4242\""
        );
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
}
