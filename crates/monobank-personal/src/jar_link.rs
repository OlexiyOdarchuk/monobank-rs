//! The link that opens a jar's top-up page with the amount and a comment filled in.

use core::fmt::{self, Write as _};

use monobank_core::{InvalidRequest, Result};
use monobank_types::{Currency, Money};

use crate::jar::{SEND_BASE_URL, ShortJarId, is_share_id};
use crate::prelude::*;
use crate::redact::Redacted;

/// The comment field of the page takes 160 characters, counted in UTF-16 units
/// (`maxlength="160"` in the page's HTML on 2026-12-17). A script that fills the field
/// is not stopped by `maxlength`, so a longer value may be cut without a word.
const COMMENT_MAX_UTF16_UNITS: usize = 160;

/// Characters that show nothing and are not whitespace to Rust: a comment of only these
/// is as empty as `""`.
const INVISIBLE: [char; 5] = [
    '\u{200B}', // zero width space
    '\u{200C}', // zero width non-joiner
    '\u{200D}', // zero width joiner
    '\u{2060}', // word joiner
    '\u{FEFF}', // zero width no-break space
];

/// A link that opens a jar's top-up page with the amount and a comment already filled
/// in: `https://send.monobank.ua/jar/<id>?a=250.50&t=<comment>`. Made by
/// [`ShortJarId::pay_link`] or [`JarPayLink::new`]; [`to_url`](Self::to_url) writes it.
///
/// Nothing is sent to the bank: the link is built from its parts, and it checks them
/// when it is written. Both the amount and the comment are optional; with neither, the
/// link is the plain share link of the jar. `Debug` hides the comment.
///
/// **Unofficial.** The bank does not document the `a` (amount) and `t` (comment)
/// parameters. They are known from a service that has used them in production, with an
/// order code as the comment, and from the page's own script and a run of the page in a
/// browser (2026-12-17): it lowercases the whole address, reads a query parameter by
/// name, turns `+` into a space and decodes it with `decodeURIComponent`. The page can
/// change without notice.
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
/// 1. For each order make a **random code of fixed length, in lowercase**, from an
///    alphabet without lookalikes, such as `abcdefghijkmnpqrstuvwxyz23456789` (no `0`,
///    `o`, `1`, `l`): the payer may retype it. Not an order number that counts up: it
///    can be guessed, and `7` is inside `17`. Store it with the order and the price.
/// 2. Give the payer `ShortJarId::pay_link().amount(price).comment(code).to_url()`.
/// 3. The bank sends each transaction of the jar to your
///    [webhook](crate::webhook::Receiver) (or read the jar's statement with
///    [`Client::statement`](crate::Client::statement): the jar's id works as the
///    account). Find the code in the comment **without regard to case** (lowercase the
///    comment, then search), and run the checks below.
///
/// The first example builds the link and decides what to do with a transaction; the
/// second takes the transaction from the receiver, which is the only safe source.
///
/// ```
/// use monobank_personal::jar::{JarPayLink, ShortJarId};
/// use monobank_personal::webhook::StatementEvent;
/// use monobank_personal::{AccountId, Currency, Money};
///
/// /// An order as your store keeps it. The code is lowercase and has no lookalikes, to be
/// /// easy to retype (see "Matching a payment to an order").
/// struct Order {
///     code: String,
///     price: Money,
///     open: bool,
/// }
///
/// #[derive(Debug, PartialEq)]
/// enum Verdict {
///     /// Not a payment for this order.
///     NotForThisOrder,
///     /// Pays the open order in full: confirm it, in one atomic step of your store.
///     Confirm,
///     /// Names the order but cannot confirm it (it is closed, expired or cancelled, or
///     /// the payment is less than the price): a person refunds or settles it.
///     Review,
/// }
///
/// fn judge(event: &StatementEvent, jar_account: &AccountId, order: &Order) -> Verdict {
///     let item = &event.statement_item;
///     // The payer may retype the code in any case, and add a name.
///     let named = item
///         .comment
///         .as_deref()
///         .is_some_and(|comment| comment.to_lowercase().contains(&order.code));
///     // Your jar, money in, this order's code.
///     if event.account != *jar_account || item.amount <= 0 || !named {
///         return Verdict::NotForThisOrder;
///     }
///     let in_full = item.amount_in(Currency::UAH).minor() >= order.price.minor();
///     if order.open && in_full {
///         Verdict::Confirm
///     } else {
///         Verdict::Review
///     }
/// }
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // The jar's share link, as its owner copied it from the app.
/// let jar = ShortJarId::from_link("https://send.monobank.ua/jar/3KnuZcZuKz")
///     .ok_or("not a jar link")?;
/// let mut order = Order {
///     code: "k7qf3m9t".to_owned(),
///     price: Money::new(250_50, Currency::UAH),
///     open: true,
/// };
///
/// // Every byte of the comment is written as `%XX`, letters too (see "Encoding").
/// let link = jar.pay_link().amount(order.price).comment(order.code.as_str()).to_url()?;
/// assert_eq!(
///     link,
///     "https://send.monobank.ua/jar/3KnuZcZuKz?a=250.50&t=%6B%37%71%66%33%6D%39%74",
/// );
///
/// // Made-up transactions for this example. On a server they come from the receiver.
/// let jar_account = AccountId::new("kKGVoZuHWzqVoZuH");
/// let event = |amount: i64, comment: &str| -> Result<StatementEvent, serde_json::Error> {
///     serde_json::from_value(serde_json::json!({
///         "account": "kKGVoZuHWzqVoZuH",
///         "statementItem": {
///             "id": "ZuHWzqkKGVo=", "time": 1554466347, "description": "Від: Тарас Ш.",
///             "mcc": 4829, "originalMcc": 4829, "hold": false,
///             "amount": amount, "operationAmount": amount, "currencyCode": 980,
///             "commissionRate": 0, "cashbackAmount": 0, "balance": amount,
///             "comment": comment,
///         },
///     }))
/// };
/// assert_eq!(judge(&event(250_50, "k7qf3m9t")?, &jar_account, &order), Verdict::Confirm);
/// // Retyped in capitals, with a name: still this order.
/// assert_eq!(
///     judge(&event(300_00, "Taras K7QF3M9T")?, &jar_account, &order),
///     Verdict::Confirm,
/// );
/// // Less than the price: for a person.
/// assert_eq!(judge(&event(100_00, "k7qf3m9t")?, &jar_account, &order), Verdict::Review);
/// // No code: not this order's.
/// assert_eq!(
///     judge(&event(250_50, "thanks")?, &jar_account, &order),
///     Verdict::NotForThisOrder,
/// );
/// // A late payment, after the order was closed: for a person, not dropped.
/// order.open = false;
/// assert_eq!(judge(&event(250_50, "k7qf3m9t")?, &jar_account, &order), Verdict::Review);
/// # Ok(())
/// # }
/// ```
///
/// The receiver checks the bank's signature and skips an event it has already handled.
/// Take transactions only from it (or from [`webhook::verify`](crate::webhook::verify)
/// before [`webhook::parse`](crate::webhook::parse)):
///
/// ```no_run
/// use monobank_personal::AccountId;
/// use monobank_personal::webhook::{HeaderMap, Receiver, StatementEvent, WebhookError, WebhookEvent};
///
/// // `judge` of the example above, then your store: see "Checks" below.
/// # async fn settle(_: &StatementEvent, _: &AccountId) -> Result<(), std::io::Error> { Ok(()) }
/// async fn on_post(
///     receiver: Receiver,
///     jar_account: AccountId,
///     headers: HeaderMap,
///     body: Vec<u8>,
/// ) -> Result<(), WebhookError> {
///     // A task of its own: it runs to the end even if the bank hangs up.
///     tokio::spawn(async move {
///         receiver
///             .handle(&headers, &body, |event| async move {
///                 match event {
///                     WebhookEvent::StatementItem(event) => settle(&event, &jar_account).await,
///                     _ => Ok(()), // a type this SDK does not know yet
///                 }
///             })
///             .await
///     })
///     .await
///     .map_err(WebhookError::handler)?
/// }
/// ```
///
/// # Checks when a transaction arrives
///
/// The payer can change the amount and the comment: the page shows both as fields that
/// can be edited, and anyone can top up a jar without your link at all. So the link is
/// a convenience for an honest payer, not a guarantee. For every transaction, check:
///
/// 1. **It is a signed event.** Take it from the [`Receiver`](crate::webhook::Receiver)
///    (or after [`verify`](crate::webhook::verify)), never from a body you only parsed:
///    anyone who knows your URL can POST a made-up payment.
/// 2. It is on **your jar's account**, and it is money in.
/// 3. **The amount** is at least the price.
/// 4. **The comment** has the order's code (without regard to case).
/// 5. **The order is still open.**
///
/// Late payments do happen: a payer opens the link, leaves, and pays days later, after
/// the order expired or was cancelled, at an old price, or less than the price. Confirm
/// only an order that is still open and paid in full. Send every other payment that
/// names an order to a person, to refund or settle by hand: do not drop it.
///
/// A real server also makes the check and the confirmation one atomic step of its store
/// (`UPDATE orders SET paid = true WHERE id = ? AND open`, a compare-and-set), and
/// records `statementItem.id` so that a transaction counts once: the webhook and the
/// statement can both deliver the same one, and the bank may deliver a webhook again.
/// Also plan for the payer who deletes the code (the order stays unpaid: give them a
/// way to show a receipt) and who pays twice.
///
/// # The page lowercases the address
///
/// The page lowercases the whole address (`window.location.href.toLowerCase()`, seen on
/// 2026-12-17) before it reads `a` and `t`. A comment written bare, as `K7QF3M9T`, would
/// reach the payer's form as `k7qf3m9t`. That is why every byte of the comment is
/// percent-encoded (see "Encoding"): a letter written as `%4B` keeps its case through
/// the lowercasing and is read as `K`, so the form shows the comment as you wrote it,
/// capitals included (checked in a browser on 2026-12-17). The payer can still retype
/// the code in any case, so match without regard to case, and use lowercase codes
/// from an alphabet without lookalikes, which are the easiest to retype.
///
/// # Limits
///
/// - **Comment: at most 160 characters**, counted in UTF-16 units (an emoji is 2; as
///   `str::encode_utf16().count()`), before encoding. This is the `maxlength` of the
///   page's comment field (its HTML, 2026-12-17), not a published limit of the bank,
///   and a longer value may be cut without a word, which could remove your code. So
///   [`to_url`](Self::to_url) refuses a longer comment. Keep it short anyway. The field
///   is labelled "Ім'я або коментар (необов'язково)", so the payer may also write a
///   name there.
/// - **Amount: UAH only**; the page's behaviour for a jar in another currency is not
///   known. The page **ignores an amount outside 10 to 29 999 UAH**: the field stays
///   empty and the payer types one (seen on 2026-12-17; the page's data for the jar
///   names the limits as `config.minAmount` and `config.maxAmount`, 1000 and 2999900
///   kopiyky). The link does not check this, so an amount of 5 kopiyky still gives a
///   link, which opens the page without an amount.
///
/// # Encoding
///
/// The amount is written as `250` or `250.50` from kopiyky, in integer maths, never
/// through a float. **Every byte of the comment's UTF-8 is written as `%XX`**, letters
/// and digits too (a space is `%20`, not `+`): the page lowercases the address, and a
/// percent-encoded letter keeps its case, while a bare one would not (see "The page
/// lowercases the address"). It also means that
/// `&`, `#`, `+` and `%` in the comment cannot end it early or change its meaning.
/// Cyrillic and emoji are written the same way.
#[derive(Clone, PartialEq, Eq)]
#[must_use]
#[doc(alias = "send.monobank.ua")]
#[doc(alias = "payment link")]
#[doc(alias = "jar link")]
pub struct JarPayLink {
    jar: ShortJarId,
    amount: Option<Money>,
    comment: Option<String>,
}

impl fmt::Debug for JarPayLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The comment is the order code, which ties a payment to a person.
        f.debug_struct("JarPayLink")
            .field("jar", &self.jar)
            .field("amount", &self.amount)
            .field("comment", &self.comment.as_ref().map(|_| Redacted))
            .finish()
    }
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
    /// [`to_url`](Self::to_url) checks it. The page ignores an amount outside 10 to
    /// 29 999 UAH (see [`JarPayLink`]).
    pub fn amount(mut self, amount: Money) -> Self {
        self.amount = Some(amount);
        self
    }

    /// Fills in the comment (`t`). It must have a visible character, no control
    /// characters (the page's field is one line) and at most 160 UTF-16 units;
    /// [`to_url`](Self::to_url) checks it. An empty comment is an error, not "no
    /// comment": it would be the order code that went missing. Leave `comment` out to
    /// send none. The payer's form shows the comment as written, capitals included (see
    /// [`JarPayLink`]).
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
    /// - the comment is empty, only whitespace or invisible characters (a zero-width
    ///   space, say), has a control character (a line break, say), or is longer than
    ///   160 UTF-16 units.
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
    /// // A valid link, but the page ignores an amount under 10 UAH: the payer types one.
    /// let link = jar.pay_link().amount(Money::new(5, Currency::UAH)).to_url()?;
    /// assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?a=0.05");
    ///
    /// // Every byte of the comment is `%XX`: spaces, `&`, `#`, `+` and letters.
    /// let link = jar.pay_link().comment("a b&c#d+e").to_url()?;
    /// assert_eq!(
    ///     link,
    ///     "https://send.monobank.ua/jar/3KnuZcZuKz?t=%61%20%62%26%63%23%64%2B%65",
    /// );
    ///
    /// // What would send a payer to pay the wrong thing is an error, not a plain link.
    /// assert!(jar.pay_link().amount(Money::new(100, Currency::USD)).to_url().is_err());
    /// assert!(jar.pay_link().amount(Money::new(0, Currency::UAH)).to_url().is_err());
    /// assert!(jar.pay_link().comment("").to_url().is_err());
    /// assert!(jar.pay_link().comment("x".repeat(161)).to_url().is_err());
    /// # Ok(())
    /// # }
    /// ```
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
    ///     .comment("k7qf3m9t")
    ///     .to_url()?;
    /// assert_eq!(
    ///     link,
    ///     "https://send.monobank.ua/jar/3KnuZcZuKz?a=250.50&t=%6B%37%71%66%33%6D%39%74",
    /// );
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
    if comment
        .chars()
        .all(|c| c.is_whitespace() || INVISIBLE.contains(&c))
    {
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
    // Counted before encoding, as the page counts what it shows.
    if comment.encode_utf16().count() > COMMENT_MAX_UTF16_UNITS {
        return Err(InvalidRequest::new(format!(
            "the comment of a jar link is longer than {COMMENT_MAX_UTF16_UNITS} characters \
             (UTF-16 units), which the page's field takes; a longer one may be cut"
        ))
        .into());
    }
    Ok(comment)
}

/// Appends `text` as the query value the page decodes with `decodeURIComponent`: every
/// byte of its UTF-8 as `%XX`, with no exception for letters. The page lowercases the
/// address before it reads the query, and a letter written as `%4B` keeps its case
/// (`%4b` still decodes to `K`), while a bare `K` would turn into `k`. A space is `%20`
/// because that is the one form every decoder reads as a space; `+` would need the
/// form-decoder's rule.
fn percent_encode_into(out: &mut String, text: &str) {
    for byte in text.bytes() {
        // Writing to a `String` cannot fail.
        let _ = write!(out, "%{byte:02X}");
    }
}

#[cfg(test)]
mod tests {
    use monobank_core::Error;
    use proptest::prelude::*;
    use url::Url;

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

    /// Reads a link the way the bank's page does (seen on 2026-12-17): the whole address
    /// is lowercased first, then `a` and `t` are read by name, with `+` as a space and
    /// `decodeURIComponent`. The path is not read back, as the page does not use it.
    fn read_by_the_page(link: &str) -> (Option<String>, Option<String>) {
        let (_, a, t) = parse(&link.to_lowercase());
        (a, t)
    }

    /// Writes `text` as `%XX` for every byte, independently of the code under test.
    fn all_hex(text: &str) -> String {
        text.bytes().map(|b| format!("%{b:02X}")).collect()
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
    fn the_amount_outside_the_pages_limits_still_makes_a_link() {
        // The page ignores it (the field stays empty); the SDK does not decide that.
        for minor in [1, 5, 999, 3_000_000] {
            assert!(
                ShortJarId::new(ID)
                    .pay_link()
                    .amount(uah(minor))
                    .to_url()
                    .is_ok()
            );
        }
    }

    #[test]
    fn every_byte_of_the_comment_is_percent_encoded() {
        let t = |comment: &str| {
            let link = url_of(&ShortJarId::new(ID).pay_link().comment(comment));
            link.strip_prefix("https://send.monobank.ua/jar/3KnuZcZuKz?t=")
                .unwrap()
                .to_owned()
        };
        // Letters and digits too: the page lowercases the address, and `%4B` keeps its
        // case where a bare `K` would not.
        assert_eq!(t("K7QF3M9T"), "%4B%37%51%46%33%4D%39%54");
        assert_eq!(t("k7qf3m9t"), "%6B%37%71%66%33%6D%39%74");
        assert_eq!(t("a-b.c_d~e"), "%61%2D%62%2E%63%5F%64%7E%65");
        assert_eq!(t("a b"), "%61%20%62");
        assert_eq!(t("a&b"), "%61%26%62");
        assert_eq!(t("a#b"), "%61%23%62");
        assert_eq!(t("a+b"), "%61%2B%62");
        assert_eq!(t("100%"), "%31%30%30%25");
        assert_eq!(t("a=b?c/d"), "%61%3D%62%3F%63%2F%64");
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
        // Only `%` and upper-case hex digits: nothing the lowercasing could change.
        let long = t("Замовлення #12 & +1 🥰 K7QF3M9T");
        assert!(
            long.split('%')
                .skip(1)
                .all(|pair| pair.len() == 2 && pair.bytes().all(|b| b.is_ascii_hexdigit())),
            "{long}"
        );
        assert!(
            long.bytes()
                .all(|b| b == b'%' || b.is_ascii_digit() || matches!(b, b'A'..=b'F')),
            "{long}"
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
    fn the_page_lowercases_the_address_and_still_reads_the_comment_back() {
        // What `window.location.href.toLowerCase()` does to the link before the page
        // reads `a` and `t`.
        for comment in [
            "K7QF3M9T",
            "k7qf3m9t",
            "Order ABC-123 #7 & Co + 100% 🥰",
            "ЗАМОВЛЕННЯ №12, Тарас",
            "ÉÀÜ ẞ İ",
        ] {
            let link = url_of(
                &ShortJarId::new(ID)
                    .pay_link()
                    .amount(uah(25_050))
                    .comment(comment),
            );
            let (a, t) = read_by_the_page(&link);
            assert_eq!(a.as_deref(), Some("250.50"), "{comment}");
            assert_eq!(t.as_deref(), Some(comment), "{comment}");
        }
        // The same read of a link with the capitals left bare would lose them: the
        // reason for the encoding.
        let bare = "https://send.monobank.ua/jar/3KnuZcZuKz?t=K7QF3M9T";
        assert_eq!(read_by_the_page(bare).1.as_deref(), Some("k7qf3m9t"));
    }

    #[test]
    fn comment_without_amount_starts_the_query_itself() {
        let link = url_of(&ShortJarId::new(ID).pay_link().comment("x"));
        assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?t=%78");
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
        assert_eq!(link, "https://send.monobank.ua/jar/3KnuZcZuKz?a=2&t=%62");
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
    fn a_comment_of_invisible_characters_is_as_empty_as_none() {
        let link = |comment: &str| ShortJarId::new(ID).pay_link().comment(comment);
        for blank in [
            "\u{200B}",
            "\u{200C}",
            "\u{200D}",
            "\u{FEFF}",
            "\u{2060}",
            "\u{200B}\u{200D} \u{FEFF}\u{a0}",
        ] {
            assert!(invalid(&link(blank)).contains("empty"), "{blank:?}");
        }
        // A visible character next to them is a comment.
        assert!(link("\u{200B}a").to_url().is_ok());
        assert!(link("a\u{FEFF}").to_url().is_ok());
    }

    #[test]
    fn the_comment_has_at_most_160_utf16_units() {
        let link = |comment: String| ShortJarId::new(ID).pay_link().comment(comment);
        // ASCII and Cyrillic: one unit each.
        assert!(link("a".repeat(160)).to_url().is_ok());
        assert!(link("Я".repeat(160)).to_url().is_ok());
        let message = invalid(&link("a".repeat(161)));
        assert!(message.contains("160"), "{message}");
        assert!(invalid(&link("Я".repeat(161))).contains("160"));
        // An emoji is two units: 80 fit, 81 do not.
        assert!(link("🥰".repeat(80)).to_url().is_ok());
        assert!(invalid(&link("🥰".repeat(81))).contains("160"));
        assert!(link(format!("{}a", "🥰".repeat(79))).to_url().is_ok());
        assert!(link(format!("{}aa", "🥰".repeat(80))).to_url().is_err());
        // Counted before encoding: 160 letters are 480 characters of link.
        let url = url_of(&link("a".repeat(160)));
        assert!(url.len() > 480, "{}", url.len());
        // The message does not quote the comment.
        assert!(!message.contains("aaaa"), "{message}");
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
    fn debug_hides_the_comment() {
        let link = ShortJarId::new(ID)
            .pay_link()
            .amount(uah(25_050))
            .comment("k7qf3m9t");
        let debug = format!("{link:?}");
        assert!(!debug.contains("k7qf3m9t"), "{debug}");
        assert!(debug.contains("***") && debug.contains(ID), "{debug}");
        // `{:#?}` too, and a link without a comment shows none.
        assert!(!format!("{link:#?}").contains("k7qf3m9t"));
        let plain = format!("{:?}", ShortJarId::new(ID).pay_link());
        assert!(plain.contains("comment: None"), "{plain}");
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
                id.pay_link().comment("k7qf3m9t #1 & 🥰"),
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
            // The page lowercases the link first; the amount has no letters to lose.
            let (page_a, _) = read_by_the_page(&link);
            prop_assert_eq!(page_a.as_deref(), Some(a.as_str()));
        }

        /// Any comment the builder takes is read back unchanged by a URL parser, also
        /// after the page has lowercased the whole address, and stays inside its own
        /// parameter.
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
            prop_assert!(link.ends_with(&all_hex(&comment)));
            let (path, a, t) = parse(&link);
            prop_assert_eq!(path, "/jar/3KnuZcZuKz");
            prop_assert_eq!(Money::parse_major(&a.unwrap(), Currency::UAH).unwrap(), uah(minor));
            prop_assert_eq!(t.as_deref(), Some(comment.as_str()));
            let (page_a, page_t) = read_by_the_page(&link);
            prop_assert_eq!(Money::parse_major(&page_a.unwrap(), Currency::UAH).unwrap(), uah(minor));
            prop_assert_eq!(page_t.as_deref(), Some(comment.as_str()));
            prop_assert_eq!(ShortJarId::from_link(&link), Some(ShortJarId::new(ID)));
        }

        /// The comment is taken exactly when it has at most 160 UTF-16 units.
        #[test]
        fn the_length_limit_counts_utf16_units(comment in "[a-zЯ🥰]{1,170}") {
            let units = comment.encode_utf16().count();
            let result = ShortJarId::new(ID).pay_link().comment(comment.as_str()).to_url();
            prop_assert_eq!(result.is_ok(), units <= 160);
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
