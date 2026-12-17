//! The link that opens a jar's top-up page with the amount and a comment filled in.

use std::fmt::Write as _;

use monobank_core::{InvalidRequest, Result};
use monobank_types::{Currency, Money};

use crate::jar::{SEND_BASE_URL, ShortJarId, is_share_id};

/// A link that opens a jar's top-up page with the amount and a comment already filled
/// in: `https://send.monobank.ua/jar/<id>?a=250.50&t=<comment>`. Made by
/// [`ShortJarId::pay_link`] or [`JarPayLink::new`]; [`to_url`](Self::to_url) writes it.
///
/// Nothing is sent to the bank: the link is built from its parts, and it checks them
/// when it is written. Both the amount and the comment are optional; with neither, the
/// link is the plain share link of the jar.
///
/// **Unofficial.** The bank does not document the `a` (amount) and `t` (comment)
/// parameters. They are known from a service that has used them in production, with an
/// order code as the comment, and from the page's own script (read on 2026-12-17): it
/// reads a query parameter by name and decodes it with `decodeURIComponent`, after
/// turning `+` into a space. The page can change without notice.
///
/// **Intended use.** Jars are for fundraising and savings; to sell goods or services,
/// use acquiring (plata by mono, the `monobank-acquiring` crate), which gives each
/// payment its own invoice, status and signed callback.
///
/// # Matching a payment to an order
///
/// The pattern this link is made for: put a code that is unique to the order in the
/// comment, receive the jar's transactions, and find the code in
/// [`StatementItem::comment`](crate::StatementItem::comment).
///
/// 1. For each order make a **random code of fixed length** (not an order number that
///    counts up: it can be guessed, and `7` is inside `17`). Store it with the order and
///    the amount you expect.
/// 2. Give the payer `ShortJarId::pay_link().amount(price).comment(code).to_url()`.
/// 3. The bank sends each transaction of the jar to your
///    [webhook](crate::webhook::Receiver) (or read the jar's statement with
///    [`Client::statement`](crate::Client::statement): the jar's id works as the
///    account). Find the code in the comment, check the jar, the amount and that the
///    order is not paid yet, then confirm the order.
///
/// ```
/// use monobank_personal::jar::{JarPayLink, ShortJarId};
/// use monobank_personal::webhook::{WebhookEvent, parse};
/// use monobank_personal::{AccountId, Currency, Money};
///
/// // What you keep for an order.
/// struct Order {
///     code: String,
///     price: Money,
///     paid: bool,
/// }
///
/// // The payer can change the amount and the comment on the bank's page, and anyone
/// // can pay into the jar, so every check below is needed.
/// fn confirm(event: &WebhookEvent, jar_account: &AccountId, order: &mut Order) -> bool {
///     let Some(event) = event.as_statement_item() else {
///         return false;
///     };
///     let item = &event.statement_item;
///     let paid_enough = item.amount_in(Currency::UAH).minor() >= order.price.minor();
///     let named = item.comment.as_deref().is_some_and(|c| c.contains(&order.code));
///     // `event.account` is the account the money came to: your jar, not another one.
///     if order.paid || event.account != *jar_account || !paid_enough || !named {
///         return false;
///     }
///     order.paid = true;
///     true
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // The jar's share link, as its owner copied it from the app.
/// let jar = ShortJarId::from_link("https://send.monobank.ua/jar/3KnuZcZuKz")
///     .ok_or("not a jar link")?;
/// let mut order = Order {
///     code: "K7QF3M9T".to_owned(),
///     price: Money::new(250_50, Currency::UAH),
///     paid: false,
/// };
///
/// let link = jar.pay_link().amount(order.price).comment(order.code.as_str()).to_url()?;
/// assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?a=250.50&t=K7QF3M9T");
///
/// // Later, the bank's webhook for the jar's account.
/// let body = r#"{"type":"StatementItem","data":{"account":"kKGVoZuHWzqVoZuH","statementItem":{"id":"ZuHWzqkKGVo=","time":1554466347,"description":"Від: Тарас Ш.","mcc":4829,"originalMcc":4829,"hold":false,"amount":25050,"operationAmount":25050,"currencyCode":980,"commissionRate":0,"cashbackAmount":0,"balance":25050,"comment":"K7QF3M9T"}}}"#;
/// let event = parse(body.as_bytes())?;
/// let jar_account = AccountId::new("kKGVoZuHWzqVoZuH");
/// assert!(confirm(&event, &jar_account, &mut order));
/// // The bank may deliver the same event again: the order is confirmed once.
/// assert!(!confirm(&event, &jar_account, &mut order));
/// # Ok(())
/// # }
/// ```
///
/// # The payer can change the amount and the comment
///
/// The page shows both as fields the payer can edit, and anyone can top up a jar
/// without using your link at all. So the link is a convenience for an honest payer, not
/// a guarantee: **a server must check the amount and the comment of every transaction
/// when it arrives**, as above, and never trust that a link was used. Also plan for the
/// payer who deletes the code (the order stays unpaid: give them a way to show a
/// receipt) and who pays twice (confirm once, handle the second payment by hand).
///
/// # Limits
///
/// - **Comment.** The comment field of the page has `maxlength="160"` (its HTML on
///   2026-12-17; the browser counts UTF-16 units, so an emoji is 2). The bank does not
///   publish a limit. A longer comment is not refused here, but the bank may cut it
///   (and a cut can remove your code) or refuse it: keep the comment short, with the
///   code first.
/// - **Amount.** Only hryvnias: the page's behaviour for a jar in another currency is
///   not known. The bank has its own smallest and largest amount, which it sends with
///   the page's data (`config.minAmount` and `config.maxAmount`, in kopiyky: 1000 and
///   2999900 for one jar on 2026-12-16); they are not checked here, and the page may
///   ignore or change an amount outside them.
///
/// # Encoding
///
/// The amount is written as `250` or `250.50` from kopiyky, in integer maths, never
/// through a float. The comment is percent-encoded from its UTF-8 bytes: every byte
/// except `A-Z a-z 0-9 - . _ ~` becomes `%XX`, so a space is `%20` (not `+`), and `&`,
/// `#`, `+` and `%` in the comment cannot end it early or change its meaning. Cyrillic
/// and emoji are encoded the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
#[doc(alias = "send.monobank.ua")]
#[doc(alias = "payment link")]
#[doc(alias = "jar link")]
pub struct JarPayLink {
    jar: ShortJarId,
    amount: Option<Money>,
    comment: Option<String>,
}

impl JarPayLink {
    /// A link to the top-up page of the jar with this share id, with no amount and no
    /// comment yet. The same as [`ShortJarId::pay_link`].
    pub fn new(jar: ShortJarId) -> Self {
        Self {
            jar,
            amount: None,
            comment: None,
        }
    }

    /// Fills in the amount (`a`). It must be in UAH and above zero;
    /// [`to_url`](Self::to_url) checks it.
    pub fn amount(mut self, amount: Money) -> Self {
        self.amount = Some(amount);
        self
    }

    /// Fills in the comment (`t`). It must have a visible character and no control
    /// characters (the page's field is one line); [`to_url`](Self::to_url) checks it.
    /// An empty comment is an error, not "no comment": it would be the order code that
    /// went missing. Leave `comment` out to send none.
    pub fn comment(mut self, comment: impl Into<String>) -> Self {
        self.comment = Some(comment.into());
        self
    }

    /// The link, as text: `https://send.monobank.ua/jar/<id>`, then `?a=<amount>` and
    /// `&t=<comment>` for what was set. Nothing is sent to the bank.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest), with no link made, if:
    ///
    /// - the jar's id is empty or has anything but letters and digits;
    /// - the amount is not in UAH, or is zero or negative;
    /// - the comment is empty or only whitespace, or has a control character (a line
    ///   break, say).
    ///
    /// The message never has the id or the comment in it.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_personal::jar::ShortJarId;
    /// use monobank_personal::{Currency, Money};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let jar = ShortJarId::new("3KnuZcZuKz");
    ///
    /// // Round hryvnias have no decimals; kopiyky always have two.
    /// let link = jar.pay_link().amount(Money::new(250_00, Currency::UAH)).to_url()?;
    /// assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?a=250");
    /// let link = jar.pay_link().amount(Money::new(5, Currency::UAH)).to_url()?;
    /// assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?a=0.05");
    ///
    /// // Spaces, `&`, `#`, `+` and non-ASCII text are encoded.
    /// let link = jar.pay_link().comment("Замовлення #12 & +1").to_url()?;
    /// assert_eq!(
    ///     link,
    ///     "https://send.monobank.ua/jar/3KnuZcZuKz?t=%D0%97%D0%B0%D0%BC%D0%BE%D0%B2%D0%BB\
    ///      %D0%B5%D0%BD%D0%BD%D1%8F%20%2312%20%26%20%2B1",
    /// );
    ///
    /// // What would send a payer to pay the wrong thing is an error, not a plain link.
    /// assert!(jar.pay_link().amount(Money::new(100, Currency::USD)).to_url().is_err());
    /// assert!(jar.pay_link().amount(Money::new(0, Currency::UAH)).to_url().is_err());
    /// assert!(jar.pay_link().comment("").to_url().is_err());
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "send.monobank.ua")]
    pub fn to_url(&self) -> Result<String> {
        if !is_share_id(self.jar.as_str()) {
            return Err(InvalidRequest::new(
                "the jar's short id is empty or has characters other than letters and digits",
            )
            .into());
        }
        let amount = self.amount.map(amount_text).transpose()?;
        let comment = self.comment.as_deref().map(check_comment).transpose()?;

        let mut url = format!("{SEND_BASE_URL}/jar/{}", self.jar);
        let mut separator = '?';
        if let Some(amount) = amount {
            url.push(separator);
            url.push_str("a=");
            url.push_str(&amount);
            separator = '&';
        }
        if let Some(comment) = comment {
            url.push(separator);
            url.push_str("t=");
            percent_encode_into(&mut url, comment);
        }
        Ok(url)
    }
}

impl ShortJarId {
    /// Starts a [`JarPayLink`] to this jar's top-up page, to fill in an amount and a
    /// comment. See [`JarPayLink`] for what it is for and how to match the payment.
    ///
    /// ```
    /// use monobank_personal::jar::ShortJarId;
    /// use monobank_personal::{Currency, Money};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let link = ShortJarId::new("3KnuZcZuKz")
    ///     .pay_link()
    ///     .amount(Money::new(250_50, Currency::UAH))
    ///     .comment("K7QF3M9T")
    ///     .to_url()?;
    /// assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?a=250.50&t=K7QF3M9T");
    /// # Ok(())
    /// # }
    /// ```
    pub fn pay_link(&self) -> JarPayLink {
        JarPayLink::new(self.clone())
    }
}

/// `250` for 250.00 UAH, `250.50` for 250.50 UAH, from kopiyky in integer maths.
fn amount_text(amount: Money) -> Result<String> {
    if amount.currency() != Currency::UAH {
        return Err(InvalidRequest::new(format!(
            "a jar link takes an amount in UAH, not {}",
            amount.currency()
        ))
        .into());
    }
    let minor = amount.minor();
    if minor <= 0 {
        return Err(InvalidRequest::new("the amount of a jar link must be above zero").into());
    }
    let (whole, kopiyky) = (minor / 100, minor % 100);
    Ok(if kopiyky == 0 {
        whole.to_string()
    } else {
        format!("{whole}.{kopiyky:02}")
    })
}

/// The comment as it is, if the page's one-line field can carry it as it is.
fn check_comment(comment: &str) -> Result<&str> {
    if comment.trim().is_empty() {
        return Err(InvalidRequest::new(
            "the comment of a jar link is empty (leave it out to send none)",
        )
        .into());
    }
    // A text field drops line breaks from a value, so a code that has one would reach
    // the payer's page changed, and not match.
    if comment.chars().any(char::is_control) {
        return Err(InvalidRequest::new(
            "the comment of a jar link has a control character (a line break, say)",
        )
        .into());
    }
    Ok(comment)
}

/// Appends `text` as the query value the page decodes with `decodeURIComponent`: every
/// byte of its UTF-8 that is not unreserved (RFC 3986) as `%XX`. A space is `%20`
/// because that is the one form every decoder reads as a space; `+` would need the
/// form-decoder's rule.
fn percent_encode_into(out: &mut String, text: &str) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            // Writing to a `String` cannot fail.
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

#[cfg(test)]
mod tests {
    use monobank_core::Error;
    use monobank_core::reqwest::Url;
    use proptest::prelude::*;

    use super::*;

    const ID: &str = "3KnuZcZuKz";

    fn uah(minor: i64) -> Money {
        Money::new(minor, Currency::UAH)
    }

    fn url_of(link: &JarPayLink) -> String {
        link.to_url().unwrap()
    }

    /// Reads a link back the way any URL parser does: the path, `a` and `t` decoded.
    fn parse(link: &str) -> (String, Option<String>, Option<String>) {
        let url = Url::parse(link).unwrap();
        let value = |name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        (url.path().to_owned(), value("a"), value("t"))
    }

    fn invalid(link: &JarPayLink) -> String {
        match link.to_url() {
            Err(Error::InvalidRequest(e)) => e.message().to_owned(),
            other => panic!("expected InvalidRequest, got {other:?}"),
        }
    }

    #[test]
    fn plain_link_without_amount_and_comment() {
        assert_eq!(
            url_of(&ShortJarId::new(ID).pay_link()),
            "https://send.monobank.ua/jar/3KnuZcZuKz"
        );
    }

    #[test]
    fn amount_is_whole_or_two_decimals() {
        let a = |minor| url_of(&JarPayLink::new(ShortJarId::new(ID)).amount(uah(minor)));
        let base = "https://send.monobank.ua/jar/3KnuZcZuKz?a=";
        assert_eq!(a(25_000), format!("{base}250"));
        assert_eq!(a(25_050), format!("{base}250.50"));
        assert_eq!(a(25_099), format!("{base}250.99"));
        assert_eq!(a(25_001), format!("{base}250.01"));
        assert_eq!(a(100), format!("{base}1"));
        assert_eq!(a(1), format!("{base}0.01"));
        assert_eq!(a(99), format!("{base}0.99"));
        assert_eq!(a(i64::MAX), format!("{base}92233720368547758.07"));
    }

    #[test]
    fn amount_must_be_positive_uah() {
        let link = |money| ShortJarId::new(ID).pay_link().amount(money);
        assert!(invalid(&link(uah(0))).contains("above zero"));
        assert!(invalid(&link(uah(-100))).contains("above zero"));
        assert!(invalid(&link(uah(i64::MIN))).contains("above zero"));
        // The currency is named; the amount is not.
        let message = invalid(&link(Money::new(12_345, Currency::USD)));
        assert!(
            message.contains("UAH") && message.contains("USD"),
            "{message}"
        );
        assert!(!message.contains("12345"), "{message}");
        // The currency is checked first: a zero in dollars is not "above zero".
        assert!(invalid(&link(Money::new(0, Currency::EUR))).contains("EUR"));
    }

    #[test]
    fn comment_is_percent_encoded() {
        let t = |comment: &str| {
            let link = url_of(&ShortJarId::new(ID).pay_link().comment(comment));
            link.strip_prefix("https://send.monobank.ua/jar/3KnuZcZuKz?t=")
                .unwrap()
                .to_owned()
        };
        assert_eq!(t("K7QF3M9T"), "K7QF3M9T");
        assert_eq!(t("a-b.c_d~e"), "a-b.c_d~e");
        assert_eq!(t("a b"), "a%20b");
        assert_eq!(t("a&b"), "a%26b");
        assert_eq!(t("a#b"), "a%23b");
        assert_eq!(t("a+b"), "a%2Bb");
        assert_eq!(t("100%"), "100%25");
        assert_eq!(t("a=b?c/d"), "a%3Db%3Fc%2Fd");
        // Cyrillic: two bytes each, upper-case hex.
        assert_eq!(
            t("Замовлення"),
            "%D0%97%D0%B0%D0%BC%D0%BE%D0%B2%D0%BB%D0%B5%D0%BD%D0%BD%D1%8F"
        );
        // Emoji: four bytes.
        assert_eq!(t("🥰"), "%F0%9F%A5%B0");
        assert_eq!(
            t("Дякую 🥰"),
            "%D0%94%D1%8F%D0%BA%D1%83%D1%8E%20%F0%9F%A5%B0"
        );
    }

    #[test]
    fn a_url_parser_reads_back_the_same_amount_and_comment() {
        let comment = "Замовлення №12 & #3 + 100% 🥰 a=b?c/d é";
        let link = url_of(
            &ShortJarId::new(ID)
                .pay_link()
                .amount(uah(1_234_567))
                .comment(comment),
        );
        let (path, a, t) = parse(&link);
        assert_eq!(path, "/jar/3KnuZcZuKz");
        assert_eq!(a.as_deref(), Some("12345.67"));
        assert_eq!(t.as_deref(), Some(comment));
        // One `?`, one `&`, no `#`: the comment cannot add or end a parameter.
        assert_eq!(link.matches('?').count(), 1);
        assert_eq!(link.matches('&').count(), 1);
        assert!(!link.contains('#'));
        assert!(link.is_ascii());
    }

    #[test]
    fn comment_without_amount_starts_the_query_itself() {
        let link = url_of(&ShortJarId::new(ID).pay_link().comment("x"));
        assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?t=x");
    }

    #[test]
    fn setting_twice_keeps_the_last() {
        let link = url_of(
            &ShortJarId::new(ID)
                .pay_link()
                .amount(uah(100))
                .amount(uah(200))
                .comment("a")
                .comment("b"),
        );
        assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?a=2&t=b");
    }

    #[test]
    fn a_blank_or_multiline_comment_is_an_error() {
        let link = |comment: &str| ShortJarId::new(ID).pay_link().comment(comment);
        for blank in ["", " ", "  \u{a0} ", "\t"] {
            assert!(invalid(&link(blank)).contains("empty"), "{blank:?}");
        }
        for bad in ["a\nb", "a\r\nb", "a\tb", "a\0b", "a\u{7f}b", "\u{85}x"] {
            assert!(invalid(&link(bad)).contains("control"), "{bad:?}");
        }
        // Whitespace inside text, and a comment that is only a symbol, are fine.
        assert!(link(" a ").to_url().is_ok());
        assert!(link("🥰").to_url().is_ok());
    }

    #[test]
    fn the_message_never_holds_the_comment_or_the_id() {
        let message = invalid(&ShortJarId::new("a/b").pay_link().comment("secret-code"));
        assert!(!message.contains("a/b"), "{message}");
        let message = invalid(&ShortJarId::new(ID).pay_link().comment("secret\ncode"));
        assert!(
            !message.contains("secret") && !message.contains(ID),
            "{message}"
        );
    }

    #[test]
    fn a_bad_id_is_an_error_not_a_wrong_link() {
        for id in [
            "", "a/b", "a?b", "a#b", "a b", "a.b", "..", "ід", "a%2Fb", "a\n",
        ] {
            let message = invalid(&ShortJarId::new(id).pay_link().amount(uah(100)));
            assert!(message.contains("short id"), "{id:?}: {message}");
        }
    }

    #[test]
    fn pay_link_and_new_agree() {
        let id = ShortJarId::new(ID);
        assert_eq!(id.pay_link(), JarPayLink::new(id.clone()));
        assert_eq!(
            id.pay_link().amount(uah(100)).comment("c"),
            JarPayLink::new(id).amount(uah(100)).comment("c")
        );
    }

    #[test]
    fn the_link_leads_back_to_the_same_id() {
        let long = "x".repeat(32);
        for id in ["3KnuZcZuKz", "a", "ABC123xyz0", long.as_str()] {
            let id = ShortJarId::new(id);
            for link in [
                id.pay_link(),
                id.pay_link().amount(uah(25_050)),
                id.pay_link().comment("K7QF3M9T #1 & 🥰"),
                id.pay_link().amount(uah(25_000)).comment("Дякую"),
            ] {
                let url = url_of(&link);
                assert_eq!(ShortJarId::from_link(&url), Some(id.clone()), "{url}");
            }
        }
    }

    proptest! {
        /// The `a` of the link, read back as hryvnias and kopiyky, is the amount.
        #[test]
        fn the_amount_round_trips(minor in 1_i64..=i64::MAX) {
            let link = url_of(&ShortJarId::new(ID).pay_link().amount(uah(minor)));
            let (_, a, _) = parse(&link);
            let a = a.unwrap();
            prop_assert_eq!(Money::parse_major(&a, Currency::UAH).unwrap(), uah(minor));
            // `250` for round amounts, exactly two decimals otherwise; no sign, no float
            // notation.
            if minor % 100 == 0 {
                prop_assert!(a.bytes().all(|b| b.is_ascii_digit()), "{}", a);
            } else {
                let (whole, kopiyky) = a.split_once('.').unwrap();
                prop_assert!(whole.bytes().all(|b| b.is_ascii_digit()) && !whole.is_empty());
                prop_assert_eq!(kopiyky.len(), 2);
                prop_assert!(kopiyky.bytes().all(|b| b.is_ascii_digit()));
            }
            // No leading zeros except for `0.xx`.
            prop_assert!(!a.starts_with("00") && (!a.starts_with('0') || a.starts_with("0.")), "{}", a);
        }

        /// Any comment the builder takes is read back unchanged by a URL parser, and
        /// stays inside its own parameter.
        #[test]
        fn the_comment_round_trips(
            comment in "\\PC{1,60}".prop_filter("needs a visible character", |c| !c.trim().is_empty()),
            minor in 1_i64..1_000_000_000,
        ) {
            let link = url_of(&ShortJarId::new(ID).pay_link().amount(uah(minor)).comment(comment.as_str()));
            prop_assert!(link.is_ascii());
            prop_assert_eq!(link.matches('?').count(), 1);
            prop_assert_eq!(link.matches('&').count(), 1);
            prop_assert!(!link.contains('#'));
            let (path, a, t) = parse(&link);
            prop_assert_eq!(path, "/jar/3KnuZcZuKz");
            prop_assert_eq!(Money::parse_major(&a.unwrap(), Currency::UAH).unwrap(), uah(minor));
            prop_assert_eq!(t.as_deref(), Some(comment.as_str()));
            prop_assert_eq!(ShortJarId::from_link(&link), Some(ShortJarId::new(ID)));
        }

        /// Any id that is letters and digits comes back from its own link; any other
        /// is refused.
        #[test]
        fn the_id_survives_from_link(id in "[A-Za-z0-9]{1,40}", other in "\\PC{0,12}") {
            let link = url_of(&ShortJarId::new(id.as_str()).pay_link().amount(uah(100)).comment("c"));
            prop_assert_eq!(ShortJarId::from_link(&link), Some(ShortJarId::new(id.as_str())));
            if other.is_empty() || !other.bytes().all(|b| b.is_ascii_alphanumeric()) {
                prop_assert!(ShortJarId::new(other.as_str()).pay_link().to_url().is_err());
            }
        }
    }
}
