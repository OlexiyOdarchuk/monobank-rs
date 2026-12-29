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
/// `//` (`mailto:`) nothing is shown, `***`. Without `std` there is no URL parser: a
/// plain http(s), ws(s) or ftp origin is still shown, and one the parser would rewrite
/// (an IP address in another form, IPv6, IDNA) shows only its scheme.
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
        #[cfg(not(feature = "std"))]
        return without_parser(self.0, f);
        #[cfg(feature = "std")]
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("***")
        }
    }
}

/// The rule of [`UrlOrigin`] without a URL parser, for `no_std`. It shows an origin only
/// where the text already is the parser's form of it (lower case aside), so it never
/// shows more than the parser would; anything else with `scheme://` shows the scheme.
#[cfg(any(not(feature = "std"), test))]
fn without_parser(text: &str, f: &mut impl fmt::Write) -> fmt::Result {
    if text.is_empty() {
        return f.write_str("\"\"");
    }
    let Some((scheme, rest)) = text.split_once(':') else {
        return f.write_str("***");
    };
    let mut chars = scheme.chars();
    let is_scheme = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    let Some(after) = rest.strip_prefix("//").filter(|_| is_scheme) else {
        return f.write_str("***");
    };
    let scheme = scheme.to_ascii_lowercase();
    // The schemes whose origin is scheme, host and port, with their default ports.
    let default_port = match scheme.as_str() {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => return write!(f, "{scheme}://***"),
    };
    match plain_origin(after, default_port) {
        Some((host, Some(port))) => write!(f, "{scheme}://{host}:{port}/***"),
        Some((host, None)) => write!(f, "{scheme}://{host}/***"),
        None => write!(f, "{scheme}://***"),
    }
}

/// The host (lower case) and the port (none if the default) of the authority at the
/// start of `after`, if the parser would show them as they are written.
#[cfg(any(not(feature = "std"), test))]
fn plain_origin(after: &str, default_port: u16) -> Option<(String, Option<u16>)> {
    // For these schemes the parser reads `\` as `/`.
    let end = after.find(['/', '?', '#', '\\']).unwrap_or(after.len());
    let authority = after.get(..end)?;
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, rest)| rest);
    let (host, port) = match host_port.split_once(':') {
        Some((host, port)) => (host, port),
        None => (host_port, ""),
    };
    if !plain_host(host) {
        return None;
    }
    let port = if port.is_empty() {
        None
    } else {
        let value = port.bytes().try_fold(0u16, |n, b| {
            let digit = b.checked_sub(b'0').filter(|d| *d <= 9)?;
            n.checked_mul(10)?.checked_add(u16::from(digit))
        })?;
        (value != default_port).then_some(value)
    };
    Some((host.to_ascii_lowercase(), port))
}

/// A host name of ASCII letters, digits and hyphens, or a dotted IPv4 address in its
/// one canonical form: what the parser leaves as it is (lower case aside). It rewrites
/// IPv6, IDNA, percent-escapes and the other forms of IPv4 (`127.1`, `0x7f.0.0.1`).
#[cfg(any(not(feature = "std"), test))]
fn plain_host(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let names = labels.iter().all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case("xn--"))
    });
    if !names {
        return false;
    }
    // A last label that is a number makes the whole host an IPv4 address to the parser.
    let numeric = |label: &str| label.bytes().all(|b| b.is_ascii_digit());
    let last = labels.last().copied().unwrap_or_default();
    let hex = last.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x"));
    if !numeric(last) && !hex {
        return true;
    }
    labels.len() == 4
        && labels.iter().all(|label| {
            numeric(label)
                && (*label == "0" || !label.starts_with('0'))
                && label.parse::<u8>().is_ok()
        })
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
            ("UA1234567", "Iban(***)"),
            ("UA123Ї4567", "Iban(***)"),
        ] {
            assert_eq!(format!("{:?}", crate::Iban::new(iban)), shown);
        }
    }

    #[test]
    fn card_mask_boundaries() {
        for (card, shown) in [
            ("12345", "MaskedPan(***)"),
            ("123456", "MaskedPan(***)"),
            ("1234567", "MaskedPan(***)"),
            ("12Ї34567", "MaskedPan(***)"),
        ] {
            assert_eq!(format!("{:?}", crate::MaskedPan::new(card)), shown);
        }
    }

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

    fn light(text: &str) -> String {
        let mut out = String::new();
        without_parser(text, &mut out).unwrap();
        out
    }

    /// The shared cases hold without the parser too.
    #[test]
    fn url_origin_cases_without_the_parser() {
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
            ("ivan:secret@host.example", "***"),
        ] {
            assert_eq!(light(url), shown, "{url}");
        }
    }

    #[test]
    fn without_the_parser_an_origin_is_shown_only_in_the_parsers_form() {
        for (url, shown) in [
            // Case, default ports, ports with leading zeros, the end of the authority.
            ("HTTPS://Shop.Example/x", "https://shop.example/***"),
            ("https://e.example:443/x", "https://e.example/***"),
            ("http://e.example:80", "http://e.example/***"),
            ("http://e.example:0080/", "http://e.example/***"),
            ("https://e.example:08443/", "https://e.example:8443/***"),
            ("https://e.example:/", "https://e.example/***"),
            ("https://e.example?order=1", "https://e.example/***"),
            ("https://e.example#f", "https://e.example/***"),
            ("https://e.example\\path", "https://e.example/***"),
            ("https://a@b@e.example/", "https://e.example/***"),
            ("ws://e.example/", "ws://e.example/***"),
            ("wss://e.example:443/", "wss://e.example/***"),
            ("ftp://e.example:21/", "ftp://e.example/***"),
            ("https://127.0.0.1:8080/x", "https://127.0.0.1:8080/***"),
            ("https://my-shop.example/", "https://my-shop.example/***"),
            // Forms the parser would rewrite or refuse: the scheme only.
            ("https://e.example:99999/", "https://***"),
            ("https://e.example:8a/", "https://***"),
            ("https://[::1]/x", "https://***"),
            ("https://127.1/x", "https://***"),
            ("https://0x7f.0.0.1/", "https://***"),
            ("https://010.0.0.1/", "https://***"),
            ("https://256.0.0.1/", "https://***"),
            ("https://e.123/", "https://***"),
            ("https://exa mple.example/", "https://***"),
            ("https://xn--e1afmkfd.example/", "https://***"),
            ("https://магазин.example/", "https://***"),
            ("https://user@/x", "https://***"),
            ("https:///x", "***"),
            ("https://e.example./", "https://***"),
            ("https://e..example/", "https://***"),
            ("https://e_shop.example/", "https://***"),
            // No origin of their own, or no `//`.
            ("file:///etc/passwd", "***"),
            ("https:/e.example", "***"),
            ("1http://e.example", "***"),
            ("a@b://e.example", "***"),
            ("://e.example", "***"),
        ] {
            assert_eq!(light(url), shown, "{url}");
        }
    }

    /// Never more than the parser: the same text, or the scheme only, or nothing.
    #[cfg(feature = "std")]
    fn agrees_with_the_parser(text: &str) -> Result<(), String> {
        let parsed = format!("{:?}", UrlOrigin(text));
        let light = light(text);
        let scheme_only = light.strip_suffix("://***").is_some_and(|scheme| {
            text.get(..scheme.len() + 3)
                .is_some_and(|start| start.eq_ignore_ascii_case(&format!("{scheme}://")))
        });
        if light == parsed || light == "***" || scheme_only {
            Ok(())
        } else {
            Err(format!("{text:?}: parser {parsed}, without it {light}"))
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn without_the_parser_never_more_than_the_parser() {
        use proptest::prelude::*;
        let config = ProptestConfig::with_cases(4096);
        let urlish = "(HTTPS?|https?|wss?|ftp|file|myapp|x)(://|:/|:)([a-zA-Z0-9@:._\\-]{0,6}\\.){0,3}[a-zA-Z0-9@:\\[\\]._-]{0,12}(:[0-9]{0,6})?([/?#\\\\][a-z0-9]{0,4})?";
        proptest!(config, |(text in urlish)| {
            prop_assert!(agrees_with_the_parser(&text).is_ok(), "{}", agrees_with_the_parser(&text).unwrap_err());
        });
        proptest!(ProptestConfig::with_cases(2048), |(text in "\\PC{0,40}")| {
            prop_assert!(agrees_with_the_parser(&text).is_ok(), "{}", agrees_with_the_parser(&text).unwrap_err());
        });
        // Where both should show the origin, they agree exactly.
        for text in [
            "https://e.example:8443/x",
            "http://127.0.0.1:80/",
            "HTTP://A.B/c",
        ] {
            assert_eq!(light(text), format!("{:?}", UrlOrigin(text)), "{text}");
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
