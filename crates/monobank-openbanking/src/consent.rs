//! Account-access consents: the customer's permission to read their accounts.
//!
//! The flow, from the spec:
//!
//! 1. [`Client::create_consent`] names the accounts and what to read on each
//!    ([`AccountAccess`]); the consent starts as [`ConsentStatus::Received`].
//! 2. [`Client::start_consent_authorisation`] opens the customer's confirmation; send
//!    them to its `_links.scaRedirect` when it has one.
//! 3. Poll [`Client::consent_status`] until [`ConsentStatus::Valid`] (or a final
//!    refusal).
//! 4. Read with the consent's id: [`Client::accounts`], [`Client::balances`],
//!    [`Client::transactions`].
//! 5. [`Client::revoke_consent`] when the customer leaves your service.
//!
//! `frequencyPerDay` is a budget of account calls a day that you commit to. The spec
//! does not say how the bank answers when it is spent, nor which calls count against
//! it: pace yourself (the account calls give the consent id to the client's rate
//! limiter as its key). A read repeated after a temporary failure may count as well, so
//! leave room for repeats or turn them off
//! ([`RetryPolicy::none`](crate::RetryPolicy::none)).

use core::fmt;

use jiff::civil::Date;
use monobank_core::RetryClass;
use monobank_core::{ApiRequest, Call, InvalidRequest, Result, StatusCode};
use serde::{Deserialize, Serialize};

#[allow(
    unused_imports,
    reason = "doc links, and the async impl when it is built"
)]
use crate::LinkClient as Client;
#[cfg(feature = "blocking")]
use crate::blocking;
use crate::common::{
    AuthorisationId, ConsentId, CurrencyCode, Href, Iban, Psu, ScaApproach, ScaStatus, UrlOrigin,
    blank_as_none, header_text, lenient_link, lenient_links, needed_link, not_blank,
    null_as_default, require,
};
use crate::prelude::*;

pub(crate) const CONSENTS: &str = "/v2/consents/account-access";
const CONSENT: &str = "/v2/consents/account-access/{consentId}";
const CONSENT_AUTHORISATIONS: &str = "/v2/consents/account-access/{consentId}/authorisations";
const CONSENT_STATUS: &str = "/v2/consents/account-access/{consentId}/status";

const CREATED: &[StatusCode] = &[StatusCode::CREATED];
/// The spec answers a delete with 204; a 200 says as much, as nothing is read from it.
const DELETED: &[StatusCode] = &[StatusCode::NO_CONTENT, StatusCode::OK];

/// The header of the customer's return URL.
pub(crate) const TPP_REDIRECT_URI: &str = "TPP-Redirect-URI";

monobank_core::string_enum! {
    /// Where a consent is in its life (`consentStatus`).
    #[doc(alias = "consentStatus")]
    pub enum ConsentStatus {
        /// Created; the customer has not confirmed it yet.
        Received = "received",
        /// The customer declined.
        Rejected = "rejected",
        /// Confirmed: the account calls work with it.
        Valid = "valid",
        /// Past its `validTo`.
        Expired = "expired",
        /// The customer withdrew it in the bank's app.
        RevokedByPsu = "revokedByPsu",
        /// You withdrew it ([`Client::revoke_consent`]).
        TerminatedByTpp = "terminatedByTpp",
        /// A newer consent of yours replaced it.
        ReplacedByTpp = "replacedByTpp",
    }
}

impl ConsentStatus {
    /// Whether the account calls work with the consent: [`Valid`](Self::Valid).
    #[must_use]
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid)
    }

    /// Whether it can no longer become valid: every state but
    /// [`Received`](Self::Received) and [`Valid`](Self::Valid). A state this version
    /// does not know is not final, so polling goes on.
    #[must_use]
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Rejected
                | Self::Expired
                | Self::RevokedByPsu
                | Self::TerminatedByTpp
                | Self::ReplacedByTpp
        )
    }
}

monobank_core::string_enum! {
    /// What a consent covers (`consentType`). A new consent is always
    /// [`Detailed`](Self::Detailed); [`AccountList`](Self::AccountList) can come back
    /// when reading one.
    #[doc(alias = "consentType")]
    pub enum ConsentType {
        /// Only the list of accounts.
        AccountList = "accountList",
        /// The named accounts, with the named rights on each.
        Detailed = "detailed",
    }
}

monobank_core::string_enum! {
    /// What may be read on an account (`accessRightsCodes`). A new consent with
    /// [`Unknown`](Self::Unknown) is refused before sending: the spec lists only these.
    #[doc(alias = "accessRightsCodes")]
    #[doc(alias = "rights")]
    pub enum AccessRight {
        /// The account's details (the spec does not say more).
        AccountDetails = "accountDetails",
        /// Its balances: [`Client::balances`].
        Balances = "balances",
        /// Its statement: [`Client::transactions`].
        Transactions = "transactions",
    }
}

/// Whether a consent may be used again until it expires (`recurringIndicator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[doc(alias = "recurringIndicator")]
pub enum Recurrence {
    /// Usable until `validTo`, up to `frequencyPerDay` times a day (`true`).
    Recurring,
    /// For one reading (`false`).
    OneOff,
}

impl Serialize for Recurrence {
    fn serialize<S: serde::Serializer>(&self, s: S) -> core::result::Result<S::Ok, S::Error> {
        s.serialize_bool(matches!(self, Self::Recurring))
    }
}

impl<'de> Deserialize<'de> for Recurrence {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> core::result::Result<Self, D::Error> {
        Ok(if bool::deserialize(d)? {
            Self::Recurring
        } else {
            Self::OneOff
        })
    }
}

/// An account, by its IBAN and currency, each optional in the spec (`account`,
/// `accountReferencePayment`).
///
/// `Debug` masks the IBAN.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "account")]
#[doc(alias = "accountReferencePayment")]
pub struct AccountReference {
    /// The IBAN (`iban`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iban: Option<Iban>,
    /// The currency, alpha-3 (`currency`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<CurrencyCode>,
}

impl AccountReference {
    /// The account with `iban`.
    #[must_use]
    pub fn new(iban: Iban) -> Self {
        Self {
            iban: Some(iban),
            currency: None,
        }
    }

    /// An account named without an IBAN, as the spec allows for an account of a
    /// consent and for the payer's. The payee's account needs one.
    #[must_use]
    pub fn without_iban() -> Self {
        Self {
            iban: None,
            currency: None,
        }
    }

    /// Its currency, alpha-3 (`"UAH"`; the spec's form is three capital letters, and a
    /// request with another is refused before sending). The bank answers
    /// `CURRENCY_MISMATCH` when it is not the account's.
    #[must_use]
    pub fn currency(mut self, currency: impl Into<CurrencyCode>) -> Self {
        self.currency = Some(currency.into());
        self
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.iban.as_ref().is_some_and(|iban| !iban.fits_pattern()) {
            return Err(InvalidRequest::new(
                "an account's IBAN does not fit the spec's pattern ([A-Z]{2}[0-9]{2}[a-zA-Z0-9]{1,30})",
            )
            .into());
        }
        // The spec's `currencyCode`: `[A-Z]{3}`.
        if let Some(currency) = &self.currency {
            let code = currency.as_str();
            if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
                return Err(InvalidRequest::new(
                    "an account's currency is not three capital letters (ISO 4217 alpha-3)",
                )
                .into());
            }
        }
        Ok(())
    }
}

/// An account and what may be read on it (`accountAccessRights`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "accountAccessRights")]
pub struct AccountRights {
    /// The account (`account`).
    pub account: AccountReference,
    /// What may be read on it (`rights`).
    #[serde(deserialize_with = "null_as_default")]
    pub rights: Vec<AccessRight>,
}

impl AccountRights {
    /// `rights` on `account`.
    #[must_use]
    pub fn new(account: AccountReference, rights: impl IntoIterator<Item = AccessRight>) -> Self {
        Self {
            account,
            rights: rights.into_iter().collect(),
        }
    }
}

/// The accounts a consent covers, by kind of account (`access`). Each kind is
/// optional, as the spec has it: a consent may name no account.
///
/// ```
/// use monobank_openbanking::consent::{AccessRight, AccountAccess, AccountReference, AccountRights};
/// use monobank_openbanking::Iban;
///
/// let access = AccountAccess::new().card(AccountRights::new(
///     AccountReference::new(Iban::new("UA413220010000026206347644036")).currency("UAH"),
///     [AccessRight::Balances, AccessRight::Transactions],
/// ));
/// # let _ = access;
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
#[doc(alias = "accountAccess")]
pub struct AccountAccess {
    /// Card accounts (`cards`).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub cards: Vec<AccountRights>,
    /// Current accounts (`payments`).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub payments: Vec<AccountRights>,
    /// Savings accounts (`savings`).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub savings: Vec<AccountRights>,
    /// Credit accounts (`loans`).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub loans: Vec<AccountRights>,
}

impl AccountAccess {
    /// No accounts yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a card account (`cards`).
    #[must_use]
    pub fn card(mut self, rights: AccountRights) -> Self {
        self.cards.push(rights);
        self
    }

    /// Adds a current account (`payments`).
    #[must_use]
    pub fn current(mut self, rights: AccountRights) -> Self {
        self.payments.push(rights);
        self
    }

    /// Adds a savings account (`savings`).
    #[must_use]
    pub fn savings(mut self, rights: AccountRights) -> Self {
        self.savings.push(rights);
        self
    }

    /// Adds a credit account (`loans`).
    #[must_use]
    pub fn loan(mut self, rights: AccountRights) -> Self {
        self.loans.push(rights);
        self
    }

    fn all(&self) -> impl Iterator<Item = &AccountRights> {
        self.cards
            .iter()
            .chain(&self.payments)
            .chain(&self.savings)
            .chain(&self.loans)
    }
}

/// A new consent: what [`Client::create_consent`] sends.
///
/// The constructor takes what the spec requires; [`redirect_uri`](Self::redirect_uri)
/// adds where the bank returns the customer. `Debug` masks the customer and the URL's
/// path.
///
/// ```
/// use jiff::civil::date;
/// use monobank_openbanking::consent::{
///     AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest, Recurrence,
/// };
/// use monobank_openbanking::{Iban, Psu};
///
/// let request = CreateConsentRequest::new(
///     Psu::new("203.0.113.7".parse().unwrap()).person(Iban::new("UA413220010000026206347644036")),
///     AccountAccess::new().card(AccountRights::new(
///         AccountReference::new(Iban::new("UA413220010000026206347644036")),
///         [AccessRight::Balances, AccessRight::Transactions],
///     )),
///     Recurrence::Recurring,
///     date(2026, 12, 31),
///     4,
/// )
/// .redirect_uri("https://tpp.example/consent/done");
/// # let _ = request;
/// ```
#[derive(Clone, PartialEq, Eq, Serialize)]
#[must_use]
pub struct CreateConsentRequest {
    access: AccountAccess,
    #[serde(rename = "consentType")]
    consent_type: ConsentType,
    #[serde(rename = "recurringIndicator")]
    recurrence: Recurrence,
    #[serde(rename = "validTo")]
    valid_to: Date,
    #[serde(rename = "frequencyPerDay")]
    frequency_per_day: u32,
    #[serde(skip)]
    psu: Psu,
    #[serde(skip)]
    redirect_uri: Option<String>,
}

impl fmt::Debug for CreateConsentRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateConsentRequest")
            .field("access", &self.access)
            .field("recurrence", &self.recurrence)
            .field("valid_to", &self.valid_to)
            .field("frequency_per_day", &self.frequency_per_day)
            .field("psu", &self.psu)
            .field("redirect_uri", &self.redirect_uri.as_deref().map(UrlOrigin))
            .finish()
    }
}

impl CreateConsentRequest {
    /// A consent for `psu` (the `PSU-*` headers; the customer's address is required)
    /// to read `access` (`access`), `recurrence` (`recurringIndicator`), until
    /// `valid_to` (`validTo`), at most `frequency_per_day` times a day
    /// (`frequencyPerDay`, at least 1).
    pub fn new(
        psu: Psu,
        access: AccountAccess,
        recurrence: Recurrence,
        valid_to: Date,
        frequency_per_day: u32,
    ) -> Self {
        Self {
            access,
            consent_type: ConsentType::Detailed,
            recurrence,
            valid_to,
            frequency_per_day,
            psu,
            redirect_uri: None,
        }
    }

    /// Where the bank returns the customer after they confirm (`TPP-Redirect-URI`, an
    /// absolute URI). Optional in the spec, but a confirmation by redirect without it
    /// leaves the customer in the bank's page.
    ///
    /// Sent as given, so the text is checked when the request is sent: ASCII only
    /// (percent-encode the path and use punycode for the host); none of the characters
    /// RFC 3986 forbids (`"` `<` `>` `\` `^` `` ` `` `{` `|` `}`, and `[` `]` outside an
    /// IP literal host such as `[::1]`); every `%` starts an escape of two hex digits.
    /// `http` and `https` need `//`, a host without `%` and at most one `@` in the
    /// authority (`https://example.com/done`); other schemes, such as app redirects
    /// (`myapp:done`, `com.example.app:/oauth2redirect`), may have no host. Any scheme is
    /// taken, `javascript:`, `file:` and `data:` too: the spec asks only for an
    /// absolute URI, and the address is your app's own.
    pub fn redirect_uri(mut self, uri: impl Into<String>) -> Self {
        self.redirect_uri = Some(uri.into());
        self
    }

    fn check(&self) -> Result<()> {
        if self.frequency_per_day == 0 {
            return Err(InvalidRequest::new("frequencyPerDay must be at least 1").into());
        }
        for rights in self.access.all() {
            rights.account.check()?;
            if rights.rights.is_empty() {
                return Err(InvalidRequest::new("an account of the consent has no rights").into());
            }
            // `accessRightsCodes` is a closed enum in the spec.
            if rights
                .rights
                .iter()
                .any(|right| matches!(right, AccessRight::Unknown(_)))
            {
                return Err(InvalidRequest::new(
                    "an account of the consent has a right the spec does not list",
                )
                .into());
            }
        }
        Ok(())
    }
}

/// Adds `TPP-Redirect-URI` when there is one.
pub(crate) fn with_redirect(request: ApiRequest, uri: Option<&str>) -> Result<ApiRequest> {
    match uri {
        Some(uri) => {
            require(uri, "the redirect URI is empty")?;
            if let Some(problem) = redirect_uri_problem(uri, absolute_uri) {
                return Err(InvalidRequest::new(problem).into());
            }
            request.try_header(TPP_REDIRECT_URI, uri)
        }
        None => Ok(request),
    }
}

/// What is wrong with a `TPP-Redirect-URI` (`format: uri`), if anything.
///
/// The WHATWG parser forgives a lot: it drops spaces around the URL and tabs and
/// newlines inside it, reads `https:///done` and `https:example.com` as having a host,
/// and keeps a bad `%` escape. The text is sent as given, not as parsed, so the text
/// itself is checked. `http` and `https` need `//`, a host without `%` and at most
/// one `@` in the authority; other schemes, such as the app redirects of RFC 8252
/// (`myapp:done`, `com.example.app:/oauth2redirect`), may have no host. Every scheme
/// is refused a byte past ASCII, a character RFC 3986 does not allow (`"` `<` `>` `\`
/// `^` `` ` `` `{` `|` `}`, and `[` `]` outside an IP literal host), and a `%` that
/// does not start an escape of two hex digits.
fn redirect_uri_problem(uri: &str, absolute: fn(&str) -> bool) -> Option<&'static str> {
    if !uri.is_ascii() {
        return Some(
            "the redirect URI has a character past ASCII: percent-encode the path and use punycode for the host",
        );
    }
    if uri
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Some("the redirect URI is not an absolute URI");
    }
    // The text up to the first `:` is the scheme (the parser checks it below); the
    // authority is what follows `//`, up to the path, query or fragment.
    let after_scheme = uri.split_once(':').map_or("", |(_, rest)| rest);
    let authority = after_scheme
        .strip_prefix("//")
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or_default());
    let host_port = authority.map(|authority| {
        authority
            .rsplit_once('@')
            .map_or(authority, |(_, host_port)| host_port)
    });
    // `format: uri` is RFC 3986, which has none of these anywhere, and `[` `]` only
    // around an IP literal at the start of the host. The parser escapes or accepts
    // them, while the bank gets the text.
    if uri
        .bytes()
        .any(|b| matches!(b, b'"' | b'<' | b'>' | b'^' | b'`' | b'{' | b'|' | b'}'))
    {
        return Some("the redirect URI has a character RFC 3986 does not allow");
    }
    let is_bracket = |b: &u8| matches!(b, b'[' | b']');
    let literal_brackets = host_port
        .filter(|host_port| host_port.starts_with('['))
        .and_then(|host_port| host_port.find(']').and_then(|end| host_port.get(..=end)))
        .map_or(0, |literal| literal.bytes().filter(is_bracket).count());
    if uri.bytes().filter(is_bracket).count() != literal_brackets
        || !matches!(literal_brackets, 0 | 2)
    {
        return Some("the redirect URI has [ or ] outside an IP literal host");
    }
    // The parser reads `\` as `/` in `http(s)` (`https://e.com\@evil.com/` goes to
    // `e.com`), while the bank gets the text; RFC 3986 has no `\` at all.
    if uri.contains('\\') {
        return Some("the redirect URI has a backslash");
    }
    if !absolute(uri) {
        return Some("the redirect URI is not an absolute URI");
    }
    // The scheme as the parser has it: what precedes the first `:`, which `absolute`
    // checked, in lowercase.
    let scheme = uri
        .split_once(':')
        .map_or(String::new(), |(scheme, _)| scheme.to_ascii_lowercase());
    let bytes = uri.as_bytes();
    let whole_escapes = bytes
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'%')
        .all(|(i, _)| {
            bytes
                .get(i + 1..i + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
        });
    if !whole_escapes {
        return Some("the redirect URI has a % that is not followed by two hex digits");
    }
    // Only `http` and `https` get the authority rules. Other schemes, `ws`, `wss` and
    // `ftp` included, are left as they are: harmless as a redirect, and an app's own
    // scheme (RFC 8252) has no authority at all.
    if matches!(scheme.as_str(), "http" | "https") {
        // A userinfo cannot hold a raw `@`; with two, the parser and the bank may
        // disagree on where the host starts.
        if authority.is_some_and(|authority| authority.matches('@').count() > 1) {
            return Some("the authority of the redirect URI has more than one @");
        }
        let host = host_port.map(|host_port| {
            if host_port.starts_with('[') {
                host_port
            } else {
                host_port.split(':').next().unwrap_or_default()
            }
        });
        if host.is_none_or(str::is_empty) {
            return Some("an http(s) redirect URI needs // and a host after the scheme");
        }
        // The parser decodes `e%2Ecom` to `e.com`; the bank gets the text.
        if host.is_some_and(|host| host.contains('%')) {
            return Some("the host of the redirect URI has a % escape");
        }
    }
    None
}

/// Whether the URL parser reads `uri` as an absolute URL (the parser of the URL
/// standard, as browsers and the bank's stack read it).
#[cfg(feature = "std")]
fn absolute_uri(uri: &str) -> bool {
    url::Url::parse(uri).is_ok()
}

/// Without `std` there is no URL parser here (`url` does not build for every chip):
/// [`absolute_uri_text`].
#[cfg(not(feature = "std"))]
fn absolute_uri(uri: &str) -> bool {
    absolute_uri_text(uri)
}

/// [`absolute_uri`] on the text, after the checks of [`redirect_uri_problem`]: never
/// looser than the parser, stricter where checking would need it (a host is ASCII
/// letters, digits and `-` in labels, four decimal numbers of 255 or less, or an IP
/// literal; punycode, which cannot be checked here, is refused).
#[cfg(any(not(feature = "std"), test))]
fn absolute_uri_text(uri: &str) -> bool {
    let Some((scheme, rest)) = uri.split_once(':') else {
        return false;
    };
    let mut scheme_chars = scheme.chars();
    if !scheme_chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        || !scheme_chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    let scheme = scheme.to_ascii_lowercase();
    let special = matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp");
    let Some(after_slashes) = rest.strip_prefix("//") else {
        // Without an authority: a path the parser always takes, but the special
        // schemes, which it reads with a host anyway (`wss:example.com`), need `//`.
        return !special && scheme != "file";
    };
    let authority = after_slashes
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let (userinfo, host_port) = match authority.rsplit_once('@') {
        Some((userinfo, host_port)) => (Some(userinfo), host_port),
        None => (None, authority),
    };
    let (host, port) = split_port(host_port);
    if scheme == "file" {
        // A file URL has no user, password or port; its host may be empty.
        return userinfo.is_none() && port.is_none() && (host.is_empty() || special_host(host));
    }
    if port.is_some_and(|port| !port.is_empty() && !valid_port(port)) {
        return false;
    }
    if host.is_empty() {
        // Only a non-special URL may have an empty host, and then nothing around it.
        return !special && userinfo.is_none() && port.is_none();
    }
    if special {
        special_host(host)
    } else {
        opaque_host(host)
    }
}

/// The host and the port (`None` without a `:`) of `host[:port]`.
#[cfg(any(not(feature = "std"), test))]
fn split_port(host_port: &str) -> (&str, Option<&str>) {
    let host_end = if host_port.starts_with('[') {
        host_port.find(']').map_or(host_port.len(), |end| end + 1)
    } else {
        host_port.find(':').unwrap_or(host_port.len())
    };
    let (host, port) = host_port.split_at(host_end);
    (
        host,
        port.strip_prefix(':')
            .or_else(|| (!port.is_empty()).then_some(port)),
    )
}

/// Decimal digits, at most 65535.
#[cfg(any(not(feature = "std"), test))]
fn valid_port(port: &str) -> bool {
    port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
}

/// A host of a special scheme the parser takes as written: an IP literal, four
/// decimal numbers, or ASCII labels. Stricter than the parser, which also maps
/// Unicode, reads hex and octal numbers, and allows `_` and other symbols.
#[cfg(any(not(feature = "std"), test))]
fn special_host(host: &str) -> bool {
    if let Some(literal) = host.strip_prefix('[') {
        return ip6_literal(literal);
    }
    let labels: Vec<&str> = host.split('.').collect();
    let last = labels.last().copied().unwrap_or_default();
    // The parser reads a host whose last label is a number as an IPv4 address.
    if (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()))
        || last.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x"))
    {
        return host.parse::<core::net::Ipv4Addr>().is_ok();
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
            // Punycode the parser would check, and could refuse.
            && !label.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("xn--"))
    })
}

/// A host of another scheme: an IP literal, or the characters of RFC 3986's
/// `reg-name` (the parser refuses only a few others).
#[cfg(any(not(feature = "std"), test))]
fn opaque_host(host: &str) -> bool {
    if let Some(literal) = host.strip_prefix('[') {
        return ip6_literal(literal);
    }
    host.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=%".contains(&b))
}

/// `addr]`, the rest of an IPv6 literal after `[`.
#[cfg(any(not(feature = "std"), test))]
fn ip6_literal(literal: &str) -> bool {
    literal
        .strip_suffix(']')
        .is_some_and(|addr| addr.parse::<core::net::Ipv6Addr>().is_ok())
}

/// The links of a new consent (`_links`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ConsentLinks {
    /// Where its authorisation starts (`startAuthorisation`); the SDK builds that path
    /// itself ([`Client::start_consent_authorisation`]).
    #[serde(
        rename = "startAuthorisation",
        default,
        deserialize_with = "lenient_link",
        skip_serializing_if = "Option::is_none"
    )]
    pub start_authorisation: Option<Href>,
}

/// A new consent: what [`Client::create_consent`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CreatedConsent {
    /// Its id (`consentId`).
    #[serde(rename = "consentId", deserialize_with = "not_blank")]
    pub consent_id: ConsentId,
    /// Its state, [`ConsentStatus::Received`] for a new one (`consentStatus`).
    #[serde(
        rename = "consentStatus",
        default,
        deserialize_with = "blank_as_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub consent_status: Option<ConsentStatus>,
    /// Its links (`_links`).
    #[serde(rename = "_links", default, deserialize_with = "lenient_links")]
    pub links: ConsentLinks,
    /// The URL of the new consent (the `Location` header).
    #[serde(skip)]
    pub location: Option<Href>,
}

/// The links of an authorisation (`_links`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AuthorisationLinks {
    /// Where to send the customer to confirm (`scaRedirect`). For a payment the spec
    /// says it is there only with [`ScaApproach::Redirect`]; for a consent it gives no
    /// rule, so check for it rather than infer the approach from it.
    #[serde(
        rename = "scaRedirect",
        default,
        deserialize_with = "needed_link",
        skip_serializing_if = "Option::is_none"
    )]
    pub sca_redirect: Option<Href>,
    /// The authorisation's status (`scaStatus`; payments only).
    #[serde(
        rename = "scaStatus",
        default,
        deserialize_with = "lenient_link",
        skip_serializing_if = "Option::is_none"
    )]
    pub sca_status: Option<Href>,
}

/// A started authorisation (SCA) of a consent or a payment: what
/// [`Client::start_consent_authorisation`] and
/// [`Client::start_payment_authorisation`] return.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Authorisation {
    /// Its id (`authorisationId`).
    #[serde(rename = "authorisationId", deserialize_with = "not_blank")]
    pub authorisation_id: AuthorisationId,
    /// Its state (`scaStatus`).
    #[serde(rename = "scaStatus", deserialize_with = "not_blank")]
    pub sca_status: ScaStatus,
    /// Where to send the customer (`_links`).
    #[serde(rename = "_links", default, deserialize_with = "null_as_default")]
    pub links: AuthorisationLinks,
    /// How the customer confirms, as the bank chose (the `ASPSP-SCA-Approach`
    /// header).
    #[serde(skip)]
    pub sca_approach: Option<ScaApproach>,
    /// The URL of the authorisation (the `Location` header; payments only).
    #[serde(skip)]
    pub location: Option<Href>,
}

/// A consent as the bank has it: what [`Client::consent`] returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Consent {
    /// The accounts and rights (`access`).
    pub access: AccountAccess,
    /// What it covers (`consentType`).
    #[serde(rename = "consentType")]
    pub consent_type: ConsentType,
    /// Whether it may be used again (`recurringIndicator`).
    #[serde(rename = "recurringIndicator")]
    pub recurrence: Recurrence,
    /// The last day it may be used (`validTo`).
    #[serde(rename = "validTo")]
    pub valid_to: Date,
    /// The account calls a day you committed to (`frequencyPerDay`).
    #[serde(rename = "frequencyPerDay")]
    pub frequency_per_day: u32,
    /// Its state (`consentStatus`).
    #[serde(rename = "consentStatus")]
    pub consent_status: ConsentStatus,
}

#[derive(Deserialize)]
pub(crate) struct StatusBody {
    #[serde(rename = "consentStatus")]
    consent_status: ConsentStatus,
}

/// The `ASPSP-SCA-Approach` header.
pub(crate) const ASPSP_SCA_APPROACH: &str = "ASPSP-SCA-Approach";

monobank_core::endpoints! {
    /// The pure forms of the consent calls, gathered in [`calls`](crate::calls).
    pub(crate) mod consent_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Creates a consent to read the customer's accounts.
    ///
    /// `POST /v2/consents/account-access`, answered `201 Created`.
    /// [Official docs](https://ob.mono.bank/#tag/Nadannya-i-vidklikannya-zgodi/paths/~1v2~1consents~1account-access/post).
    ///
    /// The consent starts as [`ConsentStatus::Received`] and is no use until the
    /// customer confirms it: go on with
    /// [`start_consent_authorisation`](Self::start_consent_authorisation). When the
    /// answer is lost there is no id to look the consent up by, and the API lists no
    /// consents: a new request may make a second one. Sent once,
    /// never repeated by the SDK: the API has no idempotency key, and a repeat makes a
    /// second consent.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400 (a wrong request; with
    ///   [`CURRENCY_MISMATCH`](crate::CURRENCY_MISMATCH) when a currency is not the
    ///   account's), 401 (the certificate is not accepted), 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest), nothing sent:
    ///   `frequencyPerDay` of 0, an account without rights, a right the spec does not
    ///   list ([`AccessRight::Unknown`]), an IBAN (of an account or the PSU) that does
    ///   not fit the spec's pattern, an account currency that is not three capital
    ///   letters, a redirect URI that is not an
    ///   absolute URI (see
    ///   [`CreateConsentRequest::redirect_uri`]), a header value that cannot be sent.
    /// - [`Error::Transport`](crate::Error::Transport): no answer, or one that broke
    ///   off or timed out; the consent may exist. A certificate the bank refuses usually ends here too, as the bank drops
    ///   the connection in the handshake.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): created, but the
    ///   answer cannot be read. A consent's id is in the body only
    ///   ([`DecodeError::body`](crate::DecodeError::body)).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # #[cfg(feature = "tokio")] mod example {
    /// use jiff::civil::date;
    /// use monobank_openbanking::consent::{
    ///     AccessRight, AccountAccess, AccountReference, AccountRights, CreateConsentRequest,
    ///     Recurrence,
    /// };
    /// use monobank_openbanking::{Client, Environment, Iban, Psu};
    ///
    /// # async fn run(client: Client) -> monobank_openbanking::Result<()> {
    /// let iban = Iban::new("UA973220010000026204373247216");
    /// let consent = client
    ///     .create_consent(
    ///         &CreateConsentRequest::new(
    ///             Psu::new("203.0.113.7".parse().unwrap()).person(iban.clone()),
    ///             AccountAccess::new().card(AccountRights::new(
    ///                 AccountReference::new(iban).currency("UAH"),
    ///                 [AccessRight::Balances, AccessRight::Transactions],
    ///             )),
    ///             Recurrence::Recurring,
    ///             date(2026, 12, 31),
    ///             4,
    ///         )
    ///         .redirect_uri("https://tpp.example/consent/done"),
    ///     )
    ///     .await?;
    /// let authorisation = client.start_consent_authorisation(&consent.consent_id).await?;
    /// if let Some(link) = authorisation.links.sca_redirect {
    ///     // Send the customer to `link.href`.
    /// #   let _ = link;
    /// }
    /// # Ok(())
    /// # }
    /// # }
    /// ```
    #[doc(alias = "/v2/consents/account-access")]
    #[doc(alias = "createConsent")]
    pub fn create_consent(&self, request: &CreateConsentRequest) -> CreatedConsent {
        request.check()?;
        let call = ApiRequest::post(CONSENTS)
            .json(request)?
            .expect(CREATED)
            .changes_state(
                "the consent may have been created: no call lists consents, and a new request \
                 may make a second one",
            );
        let call = request.psu.apply(call)?;
        let call = with_redirect(call, request.redirect_uri.as_deref())?;
        // No `with_answer_id`: the consent's id must not get into a log with the error.
        Call::<CreatedConsent>::json(call).map_with_headers(|mut created, headers| {
            created.location = header_text(headers, "location").map(|href| Href { href });
            created
        })
    }

    /// Starts the customer's confirmation (SCA) of a consent.
    ///
    /// `POST /v2/consents/account-access/{consentId}/authorisations`, answered
    /// `201 Created`.
    /// [Official docs](https://ob.mono.bank/#tag/Nadannya-i-vidklikannya-zgodi/paths/~1v2~1consents~1account-access~1{consentId}~1authorisations/post).
    ///
    /// Send the customer to [`AuthorisationLinks::sca_redirect`] when it is there; the
    /// bank's choice of approach is in [`Authorisation::sca_approach`]. Then poll
    /// [`consent_status`](Self::consent_status). Sent once.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` is blank;
    ///   nothing sent (the pure form refuses it when the path is built).
    /// - [`Error::Transport`](crate::Error::Transport): no answer, or one that broke
    ///   off or timed out; read the consent's status before trying again.
    /// - [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge): started, but the
    ///   answer cannot be read (an `scaRedirect` that is no link or has no address
    ///   too). An authorisation's id is taken for payments only; here
    ///   read [`DecodeError::body`](crate::DecodeError::body).
    #[doc(alias = "/v2/consents/account-access/{consentId}/authorisations")]
    #[doc(alias = "startConsentAuthorisation")]
    pub fn start_consent_authorisation(&self, consent: &ConsentId) -> Authorisation {
        let call = ApiRequest::post(CONSENT_AUTHORISATIONS)
            .param("consentId", consent.as_str())
            .expect(CREATED)
            .changes_state(
                "an authorisation may have been started: read the consent's status before \
                 you try again",
            );
        authorisation(call)
    }

    /// Reads a consent: its accounts and rights, validity and state.
    ///
    /// `GET /v2/consents/account-access/{consentId}`.
    /// [Official docs](https://ob.mono.bank/#tag/Nadannya-i-vidklikannya-zgodi/paths/~1v2~1consents~1account-access~1{consentId}/get).
    ///
    /// Repeated after a temporary failure (it only reads).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` is blank;
    ///   nothing sent (the pure form refuses it when the path is built).
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/consents/account-access/{consentId}")]
    #[doc(alias = "getConsent")]
    pub fn consent(&self, consent: &ConsentId) -> Consent {
        ApiRequest::get(CONSENT).param("consentId", consent.as_str())
    }

    /// Reads only the state of a consent: what to poll while the customer confirms.
    ///
    /// `GET /v2/consents/account-access/{consentId}/status`.
    /// [Official docs](https://ob.mono.bank/#tag/Nadannya-i-vidklikannya-zgodi/paths/~1v2~1consents~1account-access~1{consentId}~1status/get).
    ///
    /// Poll with a pause (the spec does not say whether it counts against
    /// `frequencyPerDay`). Repeated after a temporary failure.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` is blank;
    ///   nothing sent (the pure form refuses it when the path is built).
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::Decode`](crate::Error::Decode),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    #[doc(alias = "/v2/consents/account-access/{consentId}/status")]
    #[doc(alias = "getConsentStatus")]
    pub fn consent_status(&self, consent: &ConsentId) -> ConsentStatus {
        let call = ApiRequest::get(CONSENT_STATUS).param("consentId", consent.as_str());
        Call::<StatusBody>::json(call).map(|body| body.consent_status)
    }

    /// Revokes a consent: call it when the customer leaves your service.
    ///
    /// `DELETE /v2/consents/account-access/{consentId}`, answered `204 No Content`.
    /// [Official docs](https://ob.mono.bank/#tag/Nadannya-i-vidklikannya-zgodi/paths/~1v2~1consents~1account-access~1{consentId}/delete).
    ///
    /// The spec does not name the state it leaves the consent in
    /// ([`ConsentStatus::TerminatedByTpp`] is the likely one).
    ///
    /// Repeated after a lost connection, 429 and 5xx, as the client's
    /// [`RetryPolicy`](crate::RetryPolicy) says. A 404 on a repeat that follows an
    /// attempt which may have reached the bank is success; a 404 at once is an error.
    /// After any error, read [`consent_status`](Self::consent_status): an error here
    /// does not say what state the consent is in.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`](crate::Error::Api): 400, 401, 500.
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): `consent` is blank;
    ///   nothing sent (the pure form refuses it when the path is built).
    /// - [`Error::Transport`](crate::Error::Transport): no answer; it may be revoked.
    #[doc(alias = "/v2/consents/account-access/{consentId}")]
    #[doc(alias = "deleteConsent")]
    pub fn revoke_consent(&self, consent: &ConsentId) -> () {
        let call = ApiRequest::delete(CONSENT)
            .param("consentId", consent.as_str())
            .expect(DELETED)
            // Revoking twice ends the same way; a 404 on a repeat means the first
            // attempt revoked it.
            .retry(RetryClass::Safe)
            .changes_state("the consent may have been revoked: read its status")
            .gone_if_repeated();
        Call::empty(call)
    }
}

/// The call of a new authorisation: its body, and the data of its headers. The caller takes
/// the id for the errors, for a payment's authorisation only.
pub(crate) fn authorisation(request: ApiRequest) -> Call<Authorisation> {
    Call::<Authorisation>::json(request).map_with_headers(|mut started, headers| {
        started.sca_approach = header_text(headers, ASPSP_SCA_APPROACH).map(ScaApproach::from);
        started.location = header_text(headers, "location").map(|href| Href { href });
        started
    })
}

#[cfg(test)]
mod tests {
    use super::{absolute_uri, absolute_uri_text, redirect_uri_problem};

    /// Both checks of an absolute URI: the parser's (with `std`) and the text's.
    type Check = (&'static str, fn(&str) -> bool);
    const CHECKS: [Check; 2] = [("parser", absolute_uri), ("text", absolute_uri_text)];

    #[test]
    fn redirect_uris_are_checked_as_sent() {
        for good in [
            "https://example.com/redirect",
            "https://example.com/done?next=%2Fhome%20page#top",
            "HTTPS://Example.com:8443/done",
            "http://user@127.0.0.1:8080/done",
            "https://[2001:db8::1]/done",
            "https://example.com",
            "https://example.com?x=1",
            "myapp:done",
            "com.example.app:/oauth2redirect",
            "myapp://",
            "myapp:%41",
            "https://example.com/%E2%82",
            // The spec asks only for an absolute URI, and the address is the app's own.
            "javascript:alert(1)",
            "file:///tmp/done",
            "data:text/plain,done",
            "https://[::1]:8080/x",
            "https://user@[2001:db8::1]/x",
            "wss://example.com/socket",
            "ftp://example.com/done",
        ] {
            for (name, check) in CHECKS {
                assert_eq!(redirect_uri_problem(good, check), None, "{name}: {good}");
            }
        }
        for bad in [
            "not a uri",
            "payment/done",
            "https://",
            " https://example.com/redirect",
            "https://example.com/re\tdirect",
            "https:///done",
            "https:example.com/done",
            "https:/example.com/done",
            "HTTP:example.com",
            "https://:443/done",
            "https://user@/done",
            "https:\\\\example.com/done",
            "https://example.com/%zz",
            "https://example.com/done%",
            "https://example.com/done%4",
            "myapp:done%g1",
            // The parser turns `\` into `/` in `http(s)`, but the text is sent as given.
            "https:\\e.com",
            "https://e.com\\@evil.com/",
            "myapp:done\\x",
            // A `%` in the host.
            "https://e%2Ecom/",
            "https://user@e%2Ecom:443/",
            // RFC 3986 has none of these anywhere, and `[` `]` only around an IP literal.
            "https://e.com/a|b{c}",
            "https://e.com/\"x\"",
            "https://e.com/<x>",
            "https://e.com/a^b",
            "https://e.com/`x`",
            "https://e.com/a[1]",
            "https://e.com/?q=]",
            "https://[::1]]/x",
            "https://[[::1]/x",
            "myapp:[x]",
            // A userinfo cannot hold a raw `@`.
            "https://a@b@c/",
            "http://a@b@example.com/done",
        ] {
            for (name, check) in CHECKS {
                assert!(redirect_uri_problem(bad, check).is_some(), "{name}: {bad}");
            }
        }
        // Bytes past ASCII are refused before the header builder, with a hint.
        for bad in [
            "https://example.com/café",
            "https://bücher.example/done",
            "myapp:готово",
        ] {
            let problem = redirect_uri_problem(bad, absolute_uri).unwrap_or_default();
            assert!(
                problem.contains("percent-encode the path and use punycode for the host"),
                "{bad}: {problem}"
            );
        }
    }

    /// Hosts, ports and the rest that URIs of the agreement test below are made of: ones
    /// the parser takes and ones it refuses.
    #[cfg(feature = "std")]
    const SCHEMES: [&str; 8] = [
        "https://",
        "http://",
        "wss://",
        "ftp://",
        "file://",
        "myapp://",
        "HTTPS://",
        "a+b.c-d://",
    ];
    #[cfg(feature = "std")]
    const HOSTS: [&str; 30] = [
        "example.com",
        "EXAMPLE.com",
        "a-b.example",
        "",
        "[::1]",
        "[2001:db8::1]",
        "[::ffff:1.2.3.4]",
        "[1:2:3]",
        "[zz]",
        "user@example.com",
        "user:pw@example.com",
        "@example.com",
        "xn--",
        "xn--bcher-kva.example",
        "ex!ample.com",
        "ex_ample.com",
        "ex%41mple.com",
        "ex~ample.com",
        "255.255.255.255",
        "255.255.255.256",
        "1.2.3.4",
        "01.2.3.4",
        "0x7f.1",
        "123",
        "a.123",
        "a..b",
        "a.",
        "-a.com",
        "ex*ample.com",
        "ex$ample.com",
    ];
    #[cfg(feature = "std")]
    const PORTS: [&str; 6] = ["", ":", ":443", ":65535", ":65536", ":8a"];
    #[cfg(feature = "std")]
    const TAILS: [&str; 4] = ["", "/done", "/done?x=1#top", "?x"];

    /// Never looser: what the text check takes, the parser takes too. The corpus must
    /// hold URIs the parser refuses for the test to mean anything.
    #[cfg(feature = "std")]
    #[test]
    fn the_text_check_accepts_nothing_the_parser_refuses() {
        let (mut text_ok, mut parser_refused) = (0, 0);
        for scheme in SCHEMES {
            for host in HOSTS {
                for port in PORTS {
                    for tail in TAILS {
                        let uri = format!("{scheme}{host}{port}{tail}");
                        let parser = redirect_uri_problem(&uri, absolute_uri);
                        if redirect_uri_problem(&uri, absolute_uri_text).is_none() {
                            text_ok += 1;
                            assert_eq!(parser, None, "{uri}");
                        }
                        if parser.is_some() {
                            parser_refused += 1;
                        }
                    }
                }
            }
        }
        for uri in [
            "myapp:done",
            "mailto:a@b.example",
            "javascript:alert(1)",
            "a:",
            "1a:x",
            "a b:x",
        ] {
            if redirect_uri_problem(uri, absolute_uri_text).is_none() {
                assert_eq!(redirect_uri_problem(uri, absolute_uri), None, "{uri}");
            }
        }
        assert!(
            text_ok > 500 && parser_refused > 500,
            "{text_ok} {parser_refused}"
        );
    }
}
