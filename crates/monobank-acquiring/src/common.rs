//! Types more than one group of endpoints uses: card and wallet identifiers, personal
//! data that `Debug` hides, decimal numbers, payment options.

use core::fmt;
use core::str::FromStr;

use jiff::Timestamp;
use monobank_core::{ApiRequest, Call, InvalidRequest, Secret, StatusCode, id_type};
use monobank_types::Currency;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::prelude::*;

id_type! {
    /// The id of an invoice (`invoiceId`), handed out by
    /// [`Client::create_invoice`](crate::Client::create_invoice) and the payment calls.
    #[doc(alias = "invoiceId")]
    pub struct InvoiceId;
}

id_type! {
    /// A buyer's wallet of saved cards (`walletId`). Your backend makes it up when it
    /// asks to save a card ([`SaveCardData`]); the bank may answer with another one
    /// (see [`WalletData`](crate::invoice::WalletData)), and that one is the id to keep.
    #[doc(alias = "walletId")]
    pub struct WalletId;
}

id_type! {
    /// The code of a submerchant's terminal (`code`), from
    /// [`Client::submerchants`](crate::Client::submerchants).
    #[doc(alias = "code")]
    pub struct SubmerchantCode;
}

id_type! {
    /// The id of a split receiver (`splitReceiverId`, `id` in the receiver list): who is
    /// paid for a basket line in a split payment.
    #[doc(alias = "splitReceiverId")]
    pub struct SplitReceiverId;
}

// A module of its own: the code `id_type!` writes names the deprecated type.
mod employee_id {
    #![allow(deprecated)]

    use monobank_core::id_type;

    id_type! {
        /// The id of an employee who can get tips (`id`, `tipsEmployeeId`, `employeeId`).
        #[deprecated(
            since = "1.0.0",
            note = "gone from monobank's current acquiring docs (spec v2412 and the portal); \
                    may stop working"
        )]
        #[doc(alias = "tipsEmployeeId")]
        #[doc(alias = "employeeId")]
        pub struct EmployeeId;
    }
}

// Still public until a major release removes it.
#[allow(deprecated)]
pub use employee_id::EmployeeId;

id_type! {
    /// The RRN (Retrieval Reference Number) of a card operation in the payment system
    /// (`rrn`).
    #[doc(alias = "rrn")]
    pub struct Rrn;
}

id_type! {
    #[no_debug]
    /// A masked card number as the bank shows it (`maskedPan`, `444403******1902`).
    ///
    /// Personal data: `Debug` prints `MaskedPan(***)`; `Display` and
    /// [`as_str`](Self::as_str) give the mask.
    #[doc(alias = "maskedPan")]
    pub struct MaskedPan;
}

impl fmt::Debug for MaskedPan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MaskedPan(***)")
    }
}

id_type! {
    #[no_debug]
    /// An IBAN (`iban`): personal data when it is a person's account. `Debug` prints
    /// `Iban(***)`; `Display` and [`as_str`](Self::as_str) give the number.
    #[doc(alias = "iban")]
    pub struct Iban;
}

impl fmt::Debug for Iban {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Iban(***)")
    }
}

id_type! {
    #[no_debug]
    /// A buyer's e-mail address (`customerEmails`, `email`): personal data. `Debug`
    /// prints `Email(***)`; `Display` and [`as_str`](Self::as_str) give the address.
    /// The SDK does not check its form: the bank does.
    #[doc(alias = "email")]
    #[doc(alias = "customerEmails")]
    pub struct Email;
}

impl fmt::Debug for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Email(***)")
    }
}

/// The token of a saved card (`cardToken`): with your merchant token, it charges the
/// card ([`Client::wallet_payment`](crate::Client::wallet_payment)). Treat it as a
/// credential.
///
/// `Debug` prints `CardToken(***)` and there is no `Display`; read it with
/// [`expose_secret`](Self::expose_secret) where you store or send it. `Serialize` writes
/// the token itself, since that is how you store it with the rest of a model.
#[doc(alias = "cardToken")]
#[derive(Clone)]
pub struct CardToken(Secret);

impl CardToken {
    /// Wraps a token as the bank sent it.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self(Secret::new(token))
    }

    /// The token. Call it only where the token is stored or sent.
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        self.0.expose_secret()
    }
}

impl fmt::Debug for CardToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CardToken(***)")
    }
}

impl PartialEq for CardToken {
    fn eq(&self, other: &Self) -> bool {
        self.expose_secret() == other.expose_secret()
    }
}

impl Eq for CardToken {}

impl From<String> for CardToken {
    fn from(token: String) -> Self {
        Self::new(token)
    }
}

impl From<&str> for CardToken {
    fn from(token: &str) -> Self {
        Self::new(token)
    }
}

impl Serialize for CardToken {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.expose_secret())
    }
}

impl<'de> Deserialize<'de> for CardToken {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// A non-negative decimal number with up to three digits after the point, sent as a
/// JSON number: a basket quantity (`qty`, `0.285` kg), a discount (`value`), the agent's
/// fee (`agentFeePercent`, `1.42`).
///
/// It is kept as a whole number of thousandths, so no binary floating point decides an
/// amount: `"0.285".parse()` is exactly 285 thousandths. On the wire it is a JSON number
/// (`2`, `0.285`), as the bank's spec types these fields (`number`).
///
/// ```
/// use monobank_acquiring::Decimal;
///
/// let kg: Decimal = "0.285".parse().unwrap();
/// assert_eq!(kg.thousandths(), 285);
/// assert_eq!(Decimal::from(2).to_string(), "2");
/// assert_eq!(kg.to_string(), "0.285");
/// assert!("0.2855".parse::<Decimal>().is_err()); // a fourth digit would be lost
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Decimal(u64);

/// The largest value a [`Decimal`] may have, in thousandths (just under 10^12). Below
/// 2^43 the gaps between `f64` values are under 0.001, so every value with three digits
/// after the point has its own `f64`, and the shortest text of that `f64` is the value's
/// own digits: that is how it goes on the wire.
const MAX_DECIMAL: u64 = 999_999_999_999_999;

impl Decimal {
    /// A value of `thousandths / 1000`, or `None` from 10^12 on (10^15 thousandths),
    /// where a JSON number could no longer carry three digits after the point exactly.
    #[must_use]
    pub const fn from_thousandths(thousandths: u64) -> Option<Self> {
        if thousandths > MAX_DECIMAL {
            None
        } else {
            Some(Self(thousandths))
        }
    }

    /// The value in thousandths.
    #[must_use]
    pub const fn thousandths(self) -> u64 {
        self.0
    }

    /// Whether the value is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }
}

impl From<u32> for Decimal {
    /// A whole number.
    fn from(whole: u32) -> Self {
        Self(u64::from(whole) * 1000)
    }
}

/// Why text is not a [`Decimal`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParseDecimalError;

impl fmt::Display for ParseDecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "not a non-negative decimal below 10^12 with at most three digits after the \
             point",
        )
    }
}

impl core::error::Error for ParseDecimalError {}

impl FromStr for Decimal {
    type Err = ParseDecimalError;

    /// Reads `2`, `2.5`, `0.285`. Extra digits after the third are accepted only when
    /// they are zeros (`1.2500`), as dropping any other would change the value.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(whole) || (text.contains('.') && !digits(fraction)) {
            return Err(ParseDecimalError);
        }
        let (kept, rest) = fraction.split_at(fraction.len().min(3));
        if rest.bytes().any(|b| b != b'0') {
            return Err(ParseDecimalError);
        }
        let whole: u64 = whole.parse().map_err(|_| ParseDecimalError)?;
        let mut thousandths = whole.checked_mul(1000).ok_or(ParseDecimalError)?;
        let mut scale = 100;
        for digit in kept.bytes() {
            thousandths = thousandths
                .checked_add(u64::from(digit - b'0') * scale)
                .ok_or(ParseDecimalError)?;
            scale /= 10;
        }
        Self::from_thousandths(thousandths).ok_or(ParseDecimalError)
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (whole, fraction) = (self.0 / 1000, self.0 % 1000);
        if fraction == 0 {
            return write!(f, "{whole}");
        }
        let text = format!("{fraction:03}");
        write!(f, "{whole}.{}", text.trim_end_matches('0'))
    }
}

impl Serialize for Decimal {
    /// A JSON number: an integer for a whole value, otherwise the nearest `f64`, which
    /// `serde_json` writes as the shortest text that reads back as that `f64`. Below 10^12
    /// that text is exactly this value's digits (see `MAX_DECIMAL`).
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.is_multiple_of(1000) {
            serializer.serialize_u64(self.0 / 1000)
        } else {
            #[allow(
                clippy::cast_precision_loss,
                clippy::float_arithmetic,
                reason = "below 10^15 thousandths the cast is exact and one division is \
                          correctly rounded, so the shortest form of the result is the \
                          decimal this value holds"
            )]
            let value = self.0 as f64 / 1000.0;
            serializer.serialize_f64(value)
        }
    }
}

monobank_core::string_enum! {
    /// How an invoice takes the money (`paymentType`).
    #[doc(alias = "paymentType")]
    pub enum PaymentType {
        /// The money is taken at once (the default).
        Debit = "debit",
        /// The money is blocked on the card for 9 days and taken by
        /// [`Client::finalize_invoice`](crate::Client::finalize_invoice); a hold not
        /// finalized in 9 days is cancelled. Only in hryvnias (`ccy` 980).
        Hold = "hold",
        /// Checks a card without taking money: the amount must be 0 and the card must
        /// be saved ([`SaveCardData`]). Invoices only: the calls that pay with card data or a
        /// saved card refuse it before sending.
        Verification = "verification",
    }
}

monobank_core::string_enum! {
    /// Who starts a payment with card data or a saved card (`initiationKind`).
    #[doc(alias = "initiationKind")]
    pub enum InitiationKind {
        /// The merchant, without the buyer confirming it: a regular charge.
        Merchant = "merchant",
        /// The buyer, who pays with a saved card or card data on the spot. The payment
        /// may need 3-D Secure, so give a redirect URL.
        Client = "client",
    }
}

/// Asks the bank to save (tokenize) the card after the payment (`saveCardData`).
///
/// Tokenization is off by default: monobank's support turns it on for a merchant. The
/// bank answers with the [`WalletData`](crate::invoice::WalletData) of the card in the
/// invoice status and in webhooks; the `walletId` there is the one to keep once its
/// status is `created` (if the card is already saved, even under another wallet, the
/// bank gives back the wallet of the first token and ignores yours).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
#[doc(alias = "saveCardData")]
pub struct SaveCardData {
    /// Whether to save the card (`saveCard`).
    pub save_card: bool,
    /// The buyer's wallet (`walletId`), made up by your backend.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallet_id: Option<WalletId>,
}

impl SaveCardData {
    /// Saves the card into `wallet`.
    #[must_use]
    pub fn new(wallet: WalletId) -> Self {
        Self {
            save_card: true,
            wallet_id: Some(wallet),
        }
    }

    /// Saves the card without naming a wallet.
    #[must_use]
    pub fn without_wallet() -> Self {
        Self {
            save_card: true,
            wallet_id: None,
        }
    }
}

/// Reads a date field the SDK keeps as text: a date-time with a UTC offset gives its
/// instant. That is RFC 3339 (`2024-06-01T14:15:22Z`, `2026-02-02T15:04:05+03:00`) or
/// the wider ISO 8601 forms jiff reads (a space for `T`, no seconds, `+0300` or `+03`,
/// `,5` fractions, a `[Europe/Kyiv]` annotation), as the `Timestamp` fields of the
/// crate decode; a leap second reads as `:59`. A plain date, a time without an offset,
/// an empty or a missing value give `None`: there is no instant in them without
/// guessing a time zone.
pub(crate) fn instant(text: Option<&str>) -> Option<Timestamp> {
    text?.parse().ok()
}

/// Writes a secret into a request body, the one place it leaves its wrapper.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's serialize_with passes a reference to the field"
)]
pub(crate) fn expose<S: Serializer>(secret: &&Secret, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(secret.expose_secret())
}

/// [`expose`] for an optional secret.
#[allow(
    clippy::ref_option,
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's serialize_with passes a reference to the field"
)]
pub(crate) fn expose_opt<S: Serializer>(
    secret: &Option<&Secret>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match secret {
        Some(secret) => serializer.serialize_str(secret.expose_secret()),
        None => serializer.serialize_none(),
    }
}

/// A JSON object as is; anything else (`null`, a number, a list) as an empty object,
/// for a field the bank does not document and whose shape it may change.
pub(crate) fn object_or_empty<'de, D>(
    deserializer: D,
) -> Result<serde_json::Map<String, serde_json::Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::Object(map) => map,
        _ => serde_json::Map::new(),
    })
}

/// Refuses an id that is empty or blank before anything is sent: in a query string the
/// transport would send it as is, and the bank would answer a vague 400.
pub(crate) fn require_id(value: &str, what: &'static str) -> monobank_core::Result<()> {
    if monobank_core::is_blank(value) {
        Err(InvalidRequest::new(what).into())
    } else {
        Ok(())
    }
}

/// Refuses an address the bank calls (`webHookUrl`, `chargeUrl`, `statusUrl`) that is not
/// `http` or `https`, or not [as written](check_written). `None` passes.
pub(crate) fn check_url(url: Option<&str>, what: &str) -> monobank_core::Result<()> {
    check_written(url, what)?;
    let web = |url: &str| {
        url.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
        })
    };
    if url.is_none_or(web) {
        Ok(())
    } else {
        let text = format!("{what} must be https or http: the bank calls it");
        Err(InvalidRequest::new(text).into())
    }
}

/// Refuses an address whose text a URL parser would read another way than it is written:
/// the bank gets the text. `None` passes.
///
/// A build without `std` has no such parser and checks only that a host is there.
fn check_written(url: Option<&str>, what: &str) -> monobank_core::Result<()> {
    #[cfg(not(feature = "std"))]
    use monobank_core::ensure_explicit_host as ensure;
    #[cfg(feature = "std")]
    use monobank_core::ensure_url_as_written as ensure;
    url.map_or(Ok(()), |url| ensure(url, what))
}

/// [`check_written`] for an address the buyer's browser opens (`redirectUrl`): it may be an
/// application's own (`myshop://paid`) and may end with a fragment (`#/orders/42`),
/// which a browser keeps.
pub(crate) fn check_return_url(url: Option<&str>, what: &str) -> monobank_core::Result<()> {
    let Some((address, fragment)) = url.map(|url| url.split_once('#').unwrap_or((url, ""))) else {
        return Ok(());
    };
    if fragment
        .chars()
        .any(|c| c.is_whitespace() || c.is_control())
    {
        let text = format!("{what} must not have spaces, line breaks or other control characters");
        return Err(InvalidRequest::new(text).into());
    }
    check_written(Some(address), what)
}

/// Refuses an amount that is not positive: the bank's endpoints that take one move that
/// much money, and zero or less is a bug of the caller, not a request.
pub(crate) fn require_positive(amount: i64, what: &'static str) -> monobank_core::Result<()> {
    if amount > 0 {
        Ok(())
    } else {
        Err(InvalidRequest::new(what).into())
    }
}

/// Refuses the currency 0, which is no currency (a field that was never filled in).
pub(crate) fn require_currency(currency: Currency) -> monobank_core::Result<()> {
    if currency.numeric() == 0 {
        Err(InvalidRequest::new("the currency is 0, which is no currency").into())
    } else {
        Ok(())
    }
}

/// Refuses `verification` where the spec's `paymentType` is `debit` or `hold` only:
/// the calls that pay with card data or a saved card.
pub(crate) fn require_no_verification(
    payment_type: Option<&PaymentType>,
) -> monobank_core::Result<()> {
    if payment_type.is_some_and(|kind| kind.as_str() == PaymentType::Verification.as_str()) {
        Err(InvalidRequest::new("paymentType here is debit or hold, not verification").into())
    } else {
        Ok(())
    }
}

/// A call that changes something and whose answer the spec documents as empty: a success
/// is a 200 or 204 with an empty body or any JSON but a refusal (`errCode`). `note` says what to check when
/// the outcome is unknown.
pub(crate) fn empty(request: ApiRequest, note: &'static str) -> Call<()> {
    let request = request
        .expect(&[StatusCode::OK, StatusCode::NO_CONTENT])
        .changes_state(note);
    Call::empty(request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks() {
        assert!(require_id("a", "x").is_ok());
        assert!(require_id(" ", "x").is_err());
        assert!(require_positive(1, "x").is_ok());
        assert!(require_positive(0, "x").is_err());
        assert!(require_positive(-1, "x").is_err());
    }

    #[test]
    fn decimal_parses_and_prints() {
        let d = |s: &str| s.parse::<Decimal>();
        assert_eq!(d("2").unwrap().thousandths(), 2000);
        assert_eq!(d("0.285").unwrap().thousandths(), 285);
        assert_eq!(d("1.42").unwrap().thousandths(), 1420);
        assert_eq!(d("1.2500").unwrap().thousandths(), 1250);
        for bad in [
            "", ".", "1.", ".5", "-1", "1.2345", "1e3", "a", "1.2.3", " 1",
        ] {
            assert!(d(bad).is_err(), "{bad:?}");
        }
        assert!(d("999999999999.999").is_ok());
        assert!(d("1000000000000").is_err());
        assert!(d("99999999999999999999").is_err());
        assert_eq!(d("0.285").unwrap().to_string(), "0.285");
        assert_eq!(d("1.420").unwrap().to_string(), "1.42");
        assert_eq!(Decimal::from(3).to_string(), "3");
        assert!(Decimal::default().is_zero());
        assert_eq!(Decimal::from_thousandths(1_000_000_000_000_000), None);
    }

    #[test]
    fn decimal_serializes_as_a_json_number_with_its_digits() {
        let json = |s: &str| serde_json::to_string(&s.parse::<Decimal>().unwrap()).unwrap();
        assert_eq!(json("2"), "2");
        assert_eq!(json("0.285"), "0.285");
        assert_eq!(json("0.145"), "0.145");
        assert_eq!(json("1.42"), "1.42");
        assert_eq!(json("123456.789"), "123456.789");
        assert_eq!(json("999999999999.999"), "999999999999.999");
        assert_eq!(json("999999999999.001"), "999999999999.001");
        assert_eq!(json("123456789012.345"), "123456789012.345");
        // Every value with three digits in a wide range keeps them.
        for t in (0..200_000_u64).step_by(7) {
            let d = Decimal::from_thousandths(t).unwrap();
            assert_eq!(serde_json::to_string(&d).unwrap(), d.to_string());
        }
    }

    #[test]
    fn secrets_and_personal_data_stay_out_of_debug() {
        let token = CardToken::new("67XZtXdR4NpKU3");
        assert_eq!(format!("{token:?}"), "CardToken(***)");
        assert_eq!(serde_json::to_string(&token).unwrap(), "\"67XZtXdR4NpKU3\"");
        let back: CardToken = serde_json::from_str("\"67XZtXdR4NpKU3\"").unwrap();
        assert_eq!(back, token);
        assert_eq!(
            format!("{:?}", MaskedPan::new("444403******1902")),
            "MaskedPan(***)"
        );
        assert_eq!(format!("{:?}", Email::new("a@b.c")), "Email(***)");
        assert_eq!(format!("{:?}", Iban::new("UA21")), "Iban(***)");
    }

    #[test]
    fn urls_are_sent_only_as_they_read() {
        for url in [
            None,
            Some("https://shop.ua/hook?x=1"),
            Some("https://shop.ua:8443/%D1%8F"),
        ] {
            assert!(
                check_url(url, "u").is_ok() && check_return_url(url, "u").is_ok(),
                "{url:?}"
            );
        }
        for url in [
            "",
            " ",
            "shop.ua/hook",
            "https:/shop.ua/hook",
            "https:shop.ua",
            "myshop:paid",
        ] {
            assert!(check_url(Some(url), "u").is_err(), "{url}");
            assert!(check_return_url(Some(url), "u").is_err(), "{url}");
        }
        for url in [
            "https://shop.ua/#/orders/42",
            "myshop://paid",
            "myshop://paid#1",
        ] {
            assert!(check_return_url(Some(url), "u").is_ok(), "{url}");
        }
        assert!(check_return_url(Some("https://shop.ua/#a b"), "u").is_err());
    }

    /// What needs the URL parser: a build without `std` has none.
    #[cfg(feature = "std")]
    #[test]
    fn urls_a_parser_reads_another_way_are_refused() {
        for url in [
            " https://shop.ua",
            "https://shop.ua/a b",
            "https://shop.ua/\n",
            "https://user:pass@shop.ua/",
            "https://shop.ua/../x",
        ] {
            assert!(check_url(Some(url), "u").is_err(), "{url}");
            assert!(check_return_url(Some(url), "u").is_err(), "{url}");
        }
        // Only a browser knows what to do with a fragment.
        for url in [
            "https://shop.ua/#/orders/42",
            "https://shop.ua#",
            "myshop://paid#1",
        ] {
            assert!(check_url(Some(url), "u").is_err(), "{url}");
            assert!(check_return_url(Some(url), "u").is_ok(), "{url}");
        }
        let text = check_url(Some("https://u:secret@shop.ua"), "webHookUrl")
            .unwrap_err()
            .to_string();
        assert!(
            text.contains("webHookUrl") && !text.contains("secret"),
            "{text}"
        );
    }
}
