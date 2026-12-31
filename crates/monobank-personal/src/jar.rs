//! Public jars («банки»): a jar's balance and goal, without a token.
//!
//! A jar is a savings or fundraising account anyone can top up through a link such as
//! `https://send.monobank.ua/jar/3KnuZcZuKz`. Its balance is public, which is what
//! donation widgets and progress bars show. Two endpoints give it:
//!
//! | Call | Endpoint | Takes |
//! |---|---|---|
//! | [`JarClient::by_long_id`] | `GET https://api.monobank.ua/bank/jar/{longJarId}` | the long id (32 characters) |
//! | [`JarClient::by_short_id`] | `POST https://send.monobank.ua/api/handler` | the short id of the share link (9 or 10 characters) |
//!
//! **Unofficial.** Neither endpoint is in the bank's published specs. They are known
//! from the bank's API community chat and go-monobank-sdk, and checked by hand on
//! 2026-12-16; the shape, the errors and the limits can change without notice. Fields
//! of the answers that no one has documented are left out. monobank's support confirmed
//! on 2026-12-23 that there is no official API for jars, so this module follows what
//! the bank's own pages are seen to use.
//!
//! Limits are not published, and both hosts answer HTTP 429 (`errCode` `TMR`) when
//! called too often (`/bank/jar` did so once on 2026-12-16; how often is too often was
//! not measured). `send.monobank.ua` has tighter limits (go-monobank-sdk): look
//! the long id up by the share link once ([`JarPage::long_jar_id`]), keep it, poll the
//! balance with [`JarClient::by_long_id`], and cache what you show, as a widget seen by
//! many people would otherwise call the bank for each of them. A client-side
//! [`IntervalLimiter`](crate::IntervalLimiter) keeps the calls apart.
//!
//! To send a payer to the jar's page with the amount and a comment (such as an order
//! code) already filled in, build the link with [`ShortJarId::pay_link`]
//! ([`JarPayLink`]); it needs no call to the bank.
//!
//! ```no_run
//! use monobank_personal::jar::{JarClient, ShortJarId};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let client = JarClient::new();
//!
//! // Once: from the share link to the long id. Store it.
//! let short = ShortJarId::from_link("https://send.monobank.ua/jar/3KnuZcZuKz")
//!     .ok_or("not a jar link")?;
//! let page = client.by_short_id(&short).await?;
//! let long = page.long_jar_id.ok_or("not a jar")?;
//!
//! // Then, as often as the widget refreshes.
//! let jar = client.by_long_id(&long).await?;
//! let amount = jar.amount().ok_or("no balance in the answer")?;
//! match jar.goal() {
//!     Some(goal) => println!("{}: {amount} of {goal}", jar.title),
//!     None => println!("{}: {amount}", jar.title),
//! }
//! # Ok(())
//! # }
//! ```

use core::fmt;

use monobank_core::{
    Answer, ApiError, ApiRequest, Call, Error, InvalidRequest, Method, Result, RetryClass,
    StatusCode, decode_json, read_json,
};
use monobank_types::{Currency, Money};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[cfg(feature = "blocking")]
use crate::blocking;
use crate::prelude::*;
use crate::redact::Redacted;
use monobank_core::id_type;

pub use crate::jar_link::JarPayLink;
#[cfg(feature = "tokio")]
pub use with_tokio::{JarClient, JarClientBuilder};

/// Where the share links of jars live.
pub(crate) const SEND_BASE_URL: &str = "https://send.monobank.ua";

const LONG_ID_ROUTE: &str = "/bank/jar/{longJarId}";
pub(crate) const SHORT_ID_ROUTE: &str = "/api/handler";

id_type! {
    /// The long id of a jar (`longJarId`, also sent as `extJarId`): 32 characters.
    ///
    /// It is in the URL of the jar's widget, and in [`JarPage::long_jar_id`].
    #[doc(alias = "longJarId")]
    #[doc(alias = "extJarId")]
    pub struct LongJarId;
}

id_type! {
    /// The short id of a jar: the last part of its share link
    /// `https://send.monobank.ua/jar/<id>` (`clientId` in the request of
    /// [`JarClient::by_short_id`], `jarId` in [`Jar`]), 9 or 10 characters.
    #[doc(alias = "clientId")]
    #[doc(alias = "jarId")]
    pub struct ShortJarId;
}

impl ShortJarId {
    /// Takes the short id out of a share link: `https://send.monobank.ua/jar/3KnuZcZuKz`,
    /// or `https://send.monobank.ua/3KnuZcZuKz` (older links), with or without a query.
    /// The scheme and host may be in any case, with the default port.
    ///
    /// `None` if `link` is not a jar link of `send.monobank.ua`: another host, another
    /// page of the site (`/terms`), or an id that is not letters and digits. An older
    /// link without `/jar/` counts only when its id has 9 or 10 characters, as jar ids do.
    /// So another page of the site whose name is 9 or 10 letters or digits
    /// (`/documents`) is read as an id too: only the bank's answer says that it is no jar.
    ///
    /// ```
    /// use monobank_personal::jar::ShortJarId;
    ///
    /// let id = ShortJarId::from_link("https://send.monobank.ua/jar/3KnuZcZuKz?a=1");
    /// assert_eq!(id, Some(ShortJarId::new("3KnuZcZuKz")));
    /// assert_eq!(ShortJarId::from_link("https://example.com/jar/3KnuZcZuKz"), None);
    /// assert_eq!(ShortJarId::from_link("https://send.monobank.ua/terms"), None);
    /// ```
    #[must_use]
    pub fn from_link(link: &str) -> Option<Self> {
        let link = link.trim();
        // The default port of the scheme may be written out; no other port.
        let (rest, default_port) = match link.split_once("://") {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => (rest, ":443"),
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => (rest, ":80"),
            Some(_) => return None,
            None => (link, ":443"),
        };
        let (host, path) = rest.split_once('/')?;
        let host = host.to_ascii_lowercase();
        let host = host.strip_suffix(default_port).unwrap_or(&host);
        if host != "send.monobank.ua" {
            return None;
        }
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let path = path.strip_suffix('/').unwrap_or(path);
        let id = match path.strip_prefix("jar/") {
            Some(id) => id,
            // The lengths of every short id seen so far tell it from another page of the site.
            None if matches!(path.len(), 9 | 10) => path,
            None => return None,
        };
        is_share_id(id).then(|| Self::new(id))
    }
}

/// Whether `id` can be the last part of a share link: letters and digits, at least one.
/// [`ShortJarId::from_link`] takes only these, and [`JarPayLink`] writes only these, so
/// a link it makes always leads back to its id.
pub(crate) fn is_share_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

monobank_core::string_enum! {
    /// Whether a jar takes top-ups (`jarStatus`).
    pub enum JarStatus {
        /// Open: it can be topped up.
        Active = "ACTIVE",
        /// Closed by its owner.
        Closed = "CLOSED",
    }
}

/// A jar, as [`JarClient::by_long_id`] returns it.
///
/// `Debug` hides the owner's name and avatar, the title and the description.
/// `Serialize` writes the SDK's JSON form, which `Deserialize` reads back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct Jar {
    /// The short id (`jarId`): the last part of the jar's share link.
    pub jar_id: ShortJarId,
    /// The name of the jar (`title`). Empty if the answer has none.
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    pub title: String,
    /// The owner's text (`description`), if there is one.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
    /// The owner's first name and the first letter of the surname, as the bank shows
    /// it (`ownerName`): personal data. Empty if the answer has none.
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    pub owner_name: String,
    /// The URL of the owner's avatar (`ownerIcon`): personal data.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub owner_icon: Option<String>,
    /// The balance in minor units of [`currency`](Self::currency) (`amount`); see
    /// [`amount()`](Self::amount).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub amount: Option<i64>,
    /// The goal in minor units (`goal`), `0` without a goal; see
    /// [`goal()`](Self::goal).
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub goal: Option<i64>,
    /// The currency of the jar (`currency`).
    /// `None` if the answer has none or sends what is no code, such as 0.
    #[serde(
        default,
        deserialize_with = "monobank_core::serde_helpers::readable_or_noted",
        skip_serializing_if = "Option::is_none"
    )]
    pub currency: Option<Currency>,
    /// Whether the owner closed the jar (`closed`; observed). `None` when the answer does
    /// not say, so do not take it for an open one.
    #[serde(
        default,
        deserialize_with = "crate::wire::readable",
        skip_serializing_if = "Option::is_none"
    )]
    pub closed: Option<bool>,
}

impl Jar {
    /// The balance as [`Money`]; `None` if the answer has no balance or no currency.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        Some(Money::new(self.amount?, self.currency?))
    }

    /// The goal as [`Money`], `None` without a goal or a currency.
    #[must_use]
    pub fn goal(&self) -> Option<Money> {
        let goal = self.goal.filter(|goal| *goal != 0)?;
        Some(Money::new(goal, self.currency?))
    }
}

impl fmt::Debug for Jar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jar")
            .field("jar_id", &self.jar_id)
            // The owner's own text, hidden as a statement row's description is.
            .field("title", &Redacted)
            // Unlike the private jar's always-`***`, this shows whether there is a
            // description: that is useful when debugging and says nothing about the owner.
            .field("description", &self.description.as_ref().map(|_| Redacted))
            .field("owner_name", &Redacted)
            .field("owner_icon", &self.owner_icon.as_ref().map(|_| Redacted))
            .field("amount", &self.amount)
            .field("goal", &self.goal)
            .field("currency", &self.currency)
            .field("closed", &self.closed)
            .finish()
    }
}

/// What the share-link page of a jar shows, as [`JarClient::by_short_id`] returns it.
///
/// The fields come from another endpoint than [`Jar`] and have other names. Most are
/// optional, but an answer with none of a jar's own (the balance, the goal, the state,
/// the long id) is refused: the short id of a link may also belong to a person. `Debug` hides the owner's name, the jar's picture, the title and the
/// description. `Serialize` writes the SDK's JSON form (the long id as `extJarId`, the
/// currency as a number), which `Deserialize` reads back.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "JarPageWire")]
#[non_exhaustive]
pub struct JarPage {
    /// The name of the jar (`name`).
    pub name: String,
    /// The owner's text (`description`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The URL of the jar's picture (`avatar`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    /// The owner's first name and the first letter of the surname (`ownerName`):
    /// personal data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_name: Option<String>,
    /// The balance in minor units (`jarAmount`); see [`amount()`](Self::amount).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jar_amount: Option<i64>,
    /// The goal in minor units (`jarGoal`), `0` without a goal; see
    /// [`goal()`](Self::goal).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jar_goal: Option<i64>,
    /// The currency of the jar (`currency`; this endpoint sends it as text, `"980"`).
    /// `None` if the answer has none or sends what is no code, such as 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<Currency>,
    /// Whether the jar takes top-ups (`jarStatus`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jar_status: Option<JarStatus>,
    /// The long id for [`JarClient::by_long_id`] (`extJarId`; older answers called it
    /// `longJarId`, and either is read).
    #[serde(rename = "extJarId", skip_serializing_if = "Option::is_none")]
    pub long_jar_id: Option<LongJarId>,
    /// Whether the bank marks the jar as trusted (`isTrusted`).
    pub is_trusted: bool,
}

impl JarPage {
    /// The balance as [`Money`], if the page has a balance and a currency.
    #[must_use]
    pub fn amount(&self) -> Option<Money> {
        Some(Money::new(self.jar_amount?, self.currency?))
    }

    /// Whether the page has a field that only a jar has: a person's page, `{}` and an
    /// error of another shape have none.
    fn is_jar(&self) -> bool {
        self.jar_amount.is_some()
            || self.jar_goal.is_some()
            || self.jar_status.is_some()
            || self.long_jar_id.is_some()
    }

    /// The goal as [`Money`], `None` without a goal or a currency.
    #[must_use]
    pub fn goal(&self) -> Option<Money> {
        let goal = self.jar_goal.filter(|goal| *goal != 0)?;
        Some(Money::new(goal, self.currency?))
    }
}

impl fmt::Debug for JarPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JarPage")
            // The owner's own text, hidden as a statement row's description is.
            .field("name", &Redacted)
            // Whether there is one, unlike the private jar's always-`***`: see `Jar`.
            .field("description", &self.description.as_ref().map(|_| Redacted))
            // The owner's uploaded picture, often their photo: a stable link to them.
            .field("avatar", &self.avatar.as_ref().map(|_| Redacted))
            .field("owner_name", &self.owner_name.as_ref().map(|_| Redacted))
            .field("jar_amount", &self.jar_amount)
            .field("jar_goal", &self.jar_goal)
            .field("currency", &self.currency)
            .field("jar_status", &self.jar_status)
            .field("long_jar_id", &self.long_jar_id)
            .field("is_trusted", &self.is_trusted)
            .finish()
    }
}

/// The wire form of [`JarPage`]: the long id comes under one of two names, and a
/// derived `alias` would fail on an answer that has both.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct JarPageWire {
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    name: String,
    #[serde(default, deserialize_with = "crate::wire::readable")]
    description: Option<String>,
    #[serde(default, deserialize_with = "crate::wire::readable")]
    avatar: Option<String>,
    #[serde(default, deserialize_with = "crate::wire::readable")]
    owner_name: Option<String>,
    #[serde(default, deserialize_with = "crate::wire::readable")]
    jar_amount: Option<i64>,
    #[serde(default, deserialize_with = "crate::wire::readable")]
    jar_goal: Option<i64>,
    #[serde(
        default,
        deserialize_with = "monobank_core::serde_helpers::readable_or_noted"
    )]
    currency: Option<Currency>,
    #[serde(default, deserialize_with = "crate::wire::readable")]
    jar_status: Option<JarStatus>,
    #[serde(default, deserialize_with = "crate::wire::readable")]
    ext_jar_id: Option<LongJarId>,
    #[serde(default, deserialize_with = "crate::wire::readable")]
    long_jar_id: Option<LongJarId>,
    #[serde(default, deserialize_with = "crate::wire::readable_or_default")]
    is_trusted: bool,
}

impl From<JarPageWire> for JarPage {
    fn from(wire: JarPageWire) -> Self {
        let long_jar_id = [wire.ext_jar_id, wire.long_jar_id]
            .into_iter()
            .flatten()
            .find(|id| !id.as_str().is_empty());
        Self {
            name: wire.name,
            description: wire.description,
            avatar: wire.avatar,
            owner_name: wire.owner_name,
            jar_amount: wire.jar_amount,
            jar_goal: wire.jar_goal,
            currency: wire.currency,
            jar_status: wire.jar_status,
            long_jar_id,
            is_trusted: wire.is_trusted,
        }
    }
}

/// What `GET /bank/jar/{longJarId}` answers and [`Jar`] does not read, so a report does
/// not call it new.
const UNREAD_JAR_FIELDS: [&str; 1] = ["blago"];

/// What `send.monobank.ua` answers and [`JarPage`] does not read (go-monobank-sdk,
/// the fields of 2026-12-17), so a report does not call them new; `errCode` and
/// `errText` are the refusal's, which a success may carry empty.
const UNREAD_PAGE_FIELDS: [&str; 10] = [
    "Ps",
    "caption",
    "clientType",
    "config",
    "errCode",
    "errText",
    "googleApplePay",
    "isReplenishable",
    "jarType",
    "rate",
];

/// The body `send.monobank.ua` expects; `c` and `Pc` are the values the bank's own page
/// sends (go-monobank-sdk).
#[derive(Serialize)]
struct ShortIdRequest<'a> {
    c: &'static str,
    #[serde(rename = "clientId")]
    client_id: &'a str,
    #[serde(rename = "Pc")]
    pc: &'static str,
}

/// The bank answers some errors about jars with HTTP 200 and `{"errCode", "errText"}`.
#[derive(Deserialize)]
pub(crate) struct ErrorProbe {
    #[serde(default, rename = "errCode")]
    code: Option<serde_json::Value>,
}

impl ErrorProbe {
    fn is_error(body: &[u8]) -> bool {
        read_json::<Self>(body).is_ok_and(|probe| match probe.code {
            None | Some(serde_json::Value::Null) => false,
            Some(serde_json::Value::String(code)) => !code.is_empty(),
            Some(_) => true,
        })
    }
}

monobank_core::endpoints! {
    /// The pure forms of [`JarClient`]'s endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod jar_calls;
    #[cfg(feature = "tokio")]
    impl JarClient via send;
    impl blocking::JarClient via send;

    /// A jar by its long id: name, owner, balance, goal.
    ///
    /// `GET https://api.monobank.ua/bank/jar/{longJarId}`, no token. **Unofficial:**
    /// not in the bank's specs (see the [module docs](self)). Retried after a temporary
    /// failure (it only reads). Limits are not published (see the module docs): cache
    /// the answer instead of calling for every viewer.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: an unknown id answers HTTP 400 with
    ///   [`code`](ApiError::code) `DEFAULT_ERROR` and
    ///   [`description`](ApiError::description) `invalid alias` (observed); HTTP 429
    ///   with code `TMR` when called too often (observed; the limit is not published);
    ///   an `errCode` sent with HTTP 200, with [`status`](ApiError::status) 200; an HTML 403 when the bank's
    ///   edge blocked the IP address.
    /// - [`Error::InvalidRequest`]: `id` is blank, `.` or `..`; nothing was sent.
    /// - [`Error::Transport`]: no answer.
    /// - [`Error::Decode`]: the answer has another shape.
    /// - [`Error::ResponseTooLarge`]: the answer is past the size limit the SDK reads (a
    ///   proxy or a wrong base URL, not the bank).
    #[doc(alias = "/bank/jar/{longJarId}")]
    #[doc(alias = "/bank/jar")]
    pub fn by_long_id(&self, id: &LongJarId) -> Jar {
        long_id_call(id)?
    }

    /// What the share-link page of a jar shows, by the short id of the link; its
    /// [`long_jar_id`](JarPage::long_jar_id) is the id for
    /// [`by_long_id`](Self::by_long_id).
    ///
    /// `POST https://send.monobank.ua/api/handler` with
    /// `{"c": "hello", "clientId": <id>, "Pc": "random"}`, no token. **Unofficial:**
    /// not in the bank's specs (see the [module docs](self)). This host has tighter
    /// limits than `api.monobank.ua` (go-monobank-sdk): call it once per link and keep
    /// the long id.
    /// Retried after a temporary failure: although a `POST`, it only reads.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: the bank refused, with `errCode` and `errText` in
    ///   [`code`](ApiError::code) and [`description`](ApiError::description).
    ///   `send.monobank.ua` sends some of these with HTTP 200 (go-monobank-sdk saw
    ///   `NOT_FOUND` and `TMR`, too many requests); such an answer is an error too, with
    ///   [`status`](ApiError::status) 200.
    /// - [`Error::InvalidRequest`]: `id` is empty or blank; nothing was sent.
    /// - [`Error::Transport`]: no answer.
    /// - [`Error::Decode`]: the answer has another shape.
    /// - [`Error::MissingData`]: the answer has nothing of a jar, as for the page of a
    ///   person, whose links look the same.
    /// - [`Error::ResponseTooLarge`]: the answer is past the size limit the SDK reads (a
    ///   proxy or a wrong base URL, not the bank).
    #[doc(alias = "/api/handler")]
    #[doc(alias = "send.monobank.ua")]
    pub fn by_short_id(&self, id: &ShortJarId) -> JarPage {
        if monobank_core::is_blank(id.as_str()) {
            return Err(InvalidRequest::new("the short jar id is empty or blank").into());
        }
        short_id_call(id)?
    }
}

/// The call of `by_long_id`.
fn long_id_call(id: &LongJarId) -> Result<Call<Jar>> {
    let request = ApiRequest::get(LONG_ID_ROUTE)
        .param("longJarId", id.as_str())
        // `IntervalLimiter::per_key` then paces each jar on its own.
        .limiter_key(id.as_str());
    let path = request.path()?;
    let call = Call::new_at(request, move |answer: &Answer<'_>, now| {
        read_jar(Method::GET, LONG_ID_ROUTE, &path, answer, now)
    });
    Ok(call
        .with_model_on::<Jar>(StatusCode::OK)
        .with_known_fields(&UNREAD_JAR_FIELDS))
}

/// The call of `by_short_id`.
fn short_id_call(id: &ShortJarId) -> Result<Call<JarPage>> {
    let request = ApiRequest::post(SHORT_ID_ROUTE)
        .json(&ShortIdRequest {
            c: "hello",
            client_id: id.as_str(),
            pc: "random",
        })?
        // A lookup: sending it twice changes nothing.
        .retry(RetryClass::Safe)
        // `IntervalLimiter::per_key` then paces each jar on its own.
        .limiter_key(id.as_str());
    let call = Call::new_at(request, |answer: &Answer<'_>, now| {
        let page: JarPage = read_jar(Method::POST, SHORT_ID_ROUTE, SHORT_ID_ROUTE, answer, now)?;
        if page.is_jar() {
            Ok(page)
        } else {
            Err(Error::MissingData(
                "the page has nothing of a jar; the link may lead to a person",
            ))
        }
    });
    // The 200 is the page (or an error, which is not compared): the report of
    // undocumented behaviour names what `JarPage` does not read.
    Ok(call
        .with_model_on::<JarPage>(StatusCode::OK)
        .with_known_fields(&UNREAD_PAGE_FIELDS))
}

/// Reads an answer about a jar, where an error may come with HTTP 200 and
/// `{"errCode", "errText"}`: that is [`Error::Api`]. `now` is for a `Retry-After` date in
/// it, which `finish` reads only for other statuses (hence `Call::new_at`).
fn read_jar<T: DeserializeOwned>(
    method: Method,
    route: &'static str,
    path: &str,
    answer: &Answer<'_>,
    now: Option<jiff::Timestamp>,
) -> Result<T> {
    if ErrorProbe::is_error(answer.body()) {
        return Err(ApiError::from_answer(method, route, path, answer, now).into());
    }
    decode_json(method, route, answer)
}

/// The async client (`tokio` feature).
#[cfg(feature = "tokio")]
mod with_tokio {
    use core::fmt;

    use monobank_core::{Call, NoAuth, Result, Transport, TransportBuilder};

    use super::{SEND_BASE_URL, SHORT_ID_ROUTE};
    use crate::public::API_BASE_URL;
    use crate::redact::UrlOrigin;
    // Names the docs link to; the code needs them only through paths.
    #[cfg(doc)]
    use crate::Error;

    /// A client for public jars. No token is needed.
    ///
    /// It talks to two hosts: `https://api.monobank.ua` ([`by_long_id`](Self::by_long_id))
    /// and `https://send.monobank.ua` ([`by_short_id`](Self::by_short_id)). `new` never
    /// fails and does no I/O; `builder` changes the defaults (see [`JarClientBuilder`]).
    /// Cheap to clone: clones share the connection pools and the rate limiter.
    ///
    /// A client belongs to one tokio runtime, the one that serves its open connections: a call
    /// from another runtime can wait on them until it times out. Make a client for each
    /// runtime, also in tests (each `#[tokio::test]` has its own).
    ///
    /// ```no_run
    /// use monobank_personal::jar::{JarClient, LongJarId};
    ///
    /// # async fn run() -> monobank_personal::Result<()> {
    /// let client = JarClient::new();
    /// let jar = client.by_long_id(&LongJarId::new("2zQL6sqnKgTYi7e69271YYWKTXTfMK8g")).await?;
    /// if let Some(amount) = jar.amount() {
    ///     println!("{}: {amount}", jar.title);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[derive(Debug, Clone)]
    pub struct JarClient {
        api: Transport,
        send: Transport,
    }

    impl Default for JarClient {
        fn default() -> Self {
            Self::new()
        }
    }

    impl JarClient {
        /// A client with the defaults: the bank's two hosts, the SDK's own HTTP client
        /// (built on the first call), [`RetryPolicy::default`](crate::RetryPolicy::default),
        /// no rate limiter.
        #[must_use]
        pub fn new() -> Self {
            Self {
                api: Transport::new(API_BASE_URL),
                send: Transport::new(SEND_BASE_URL),
            }
        }

        /// A builder to change the defaults: timeouts, a proxy, test servers, retries, a
        /// rate limiter.
        ///
        /// ```
        /// use monobank_personal::jar::JarClient;
        ///
        /// # fn run() -> monobank_personal::Result<()> {
        /// let client = JarClient::builder()
        ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
        ///     .user_agent("myshop/2.1")
        ///     .base_url("http://127.0.0.1:9000")
        ///     .send_base_url("http://127.0.0.1:9001")
        ///     .build()?;
        /// # let _ = client;
        /// # Ok(())
        /// # }
        /// ```
        pub fn builder() -> JarClientBuilder {
            JarClientBuilder {
                transport: Transport::builder(API_BASE_URL),
                send_base_url: None,
            }
        }

        /// Runs a call of this client: [`by_short_id`](Self::by_short_id)'s on
        /// `send.monobank.ua`, the others on `api.monobank.ua`.
        pub(crate) async fn send<T>(&self, call: Call<T>) -> Result<T> {
            let transport = if call.request().route() == SHORT_ID_ROUTE {
                &self.send
            } else {
                &self.api
            };
            transport.execute_call(call, &NoAuth).await
        }
    }

    /// Changes the defaults of a [`JarClient`]; made by [`JarClient::builder`].
    ///
    /// The settings apply to both hosts, except the addresses: [`base_url`](Self::base_url)
    /// replaces `https://api.monobank.ua` ([`JarClient::by_long_id`]) and
    /// [`send_base_url`](Self::send_base_url) replaces `https://send.monobank.ua`
    /// ([`JarClient::by_short_id`]). Both hosts share one rate limiter. Each call gives it
    /// the jar's id as the key ([`RateLimitContext::key`](crate::RateLimitContext::key)):
    /// the long id for `by_long_id`, the short id for `by_short_id`, so
    /// `IntervalLimiter::per_key` paces each jar on its own. The route
    /// ([`RateLimitContext::route`](crate::RateLimitContext::route):
    /// `/bank/jar/{longJarId}` or `/api/handler`) tells the hosts apart.
    ///
    /// Only [`build`](Self::build) can fail, for a URL that is invalid or plain `http` to
    /// another machine.
    #[derive(Clone)]
    #[must_use]
    pub struct JarClientBuilder {
        transport: TransportBuilder,
        send_base_url: Option<String>,
    }

    impl fmt::Debug for JarClientBuilder {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            // Only the origin: the text is not checked yet and may hold a password or a
            // query string.
            let send_origin = self.send_base_url.as_deref().map(UrlOrigin);
            f.debug_struct("JarClientBuilder")
                .field("transport", &self.transport)
                .field("send_base_url", &send_origin)
                .finish()
        }
    }

    impl JarClientBuilder {
        monobank_core::transport_builder_methods!(transport);

        /// Sends [`JarClient::by_short_id`] to another address instead of
        /// `https://send.monobank.ua`: a test server, a proxy. `build` checks it by the
        /// same rules as [`base_url`](Self::base_url).
        pub fn send_base_url(mut self, url: impl Into<String>) -> Self {
            self.send_base_url = Some(url.into());
            self
        }

        /// Makes the client. Its HTTP clients are built on the first call to each host, or
        /// here with `configure_reqwest_0_13`.
        ///
        /// # Errors
        ///
        /// - [`Error::InvalidRequest`] if a base URL is not an absolute `http` or `https`
        ///   URL, or has a user name, password, query or fragment.
        /// - [`Error::InsecureUrl`] if a base URL is plain `http` to a host other than
        ///   this machine, without
        ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
        /// - [`Error::InvalidRequest`] if the application name given to
        ///   [`user_agent`](Self::user_agent) is empty or has anything but visible ASCII and
        ///   spaces.
        pub fn build(self) -> Result<JarClient> {
            // A clone shares the rate limiter. Each transport builds its own HTTP client
            // (on its first call, or here with `configure_reqwest_0_13`): two hosts, two
            // connection pools anyway.
            let send = self.transport.clone().default_base_url(SEND_BASE_URL);
            let send = match self.send_base_url {
                Some(url) => send.base_url(url),
                None => send,
            }
            .build()?;
            let api = self.transport.build()?;
            Ok(JarClient { api, send })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::JarClient;

        /// A changed address holds reports of the host it replaces, and only of that
        /// one; the bank's own addresses hold none.
        #[test]
        fn only_a_changed_address_holds_the_reports_of_its_host() {
            let held = |transport: &monobank_core::Transport| {
                !format!("{:?}", transport.report_via()).contains("held: None")
            };
            let local = "http://127.0.0.1:9";
            for (builder, api, send) in [
                (JarClient::builder(), false, false),
                (JarClient::builder().base_url(local), true, false),
                (JarClient::builder().send_base_url(local), false, true),
                (
                    JarClient::builder().base_url(local).send_base_url(local),
                    true,
                    true,
                ),
            ] {
                let client = builder.build().unwrap();
                assert_eq!((held(&client.api), held(&client.send)), (api, send));
            }
            let client = JarClient::builder().base_url(local).build().unwrap();
            assert_eq!(
                client.send.base_url().unwrap().as_str(),
                "https://send.monobank.ua/"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_id_from_links() {
        let id = |link| ShortJarId::from_link(link).map(|id| id.as_str().to_owned());
        for link in [
            "https://send.monobank.ua/jar/3KnuZcZuKz",
            "https://send.monobank.ua/jar/3KnuZcZuKz/",
            "https://send.monobank.ua/jar/3KnuZcZuKz?ref=x#y",
            "HTTPS://SEND.monobank.ua/jar/3KnuZcZuKz",
            "https://send.monobank.ua:443/jar/3KnuZcZuKz",
            "http://send.monobank.ua:80/jar/3KnuZcZuKz",
            "send.monobank.ua/jar/3KnuZcZuKz",
            "https://send.monobank.ua/3KnuZcZuKz",
            "  http://send.monobank.ua/3KnuZcZuKz ",
        ] {
            assert_eq!(id(link).as_deref(), Some("3KnuZcZuKz"), "{link}");
        }
        // Some short ids have 9 characters.
        for link in [
            "https://send.monobank.ua/jar/3KnuZcZuK",
            "https://send.monobank.ua/3KnuZcZuK",
            "https://send.monobank.ua/3KnuZcZuK/?a=1",
        ] {
            assert_eq!(id(link).as_deref(), Some("3KnuZcZuK"), "{link}");
        }
        // Another page of the site with 9 or 10 letters cannot be told from an older link.
        let page = "https://send.monobank.ua/documents";
        assert_eq!(id(page).as_deref(), Some("documents"));
        for link in [
            "",
            "3KnuZcZuKz",
            "https://send.monobank.ua/",
            "https://send.monobank.ua/jar/",
            "https://send.monobank.ua/jar",
            "https://send.monobank.ua/terms",
            "https://send.monobank.ua/3KnuZcZu",
            "https://send.monobank.ua/3KnuZcZuKz1",
            "https://send.monobank.ua/3KnuZcZu-",
            "https://send.monobank.ua/api/handler",
            "https://send.monobank.ua:8443/jar/3KnuZcZuKz",
            "https://send.monobank.ua:80/jar/3KnuZcZuKz",
            "http://send.monobank.ua:443/jar/3KnuZcZuKz",
            "ftp://send.monobank.ua/jar/3KnuZcZuKz",
            "https://send.monobank.ua.evil.com/jar/3KnuZcZuKz",
            "https://evil.com/send.monobank.ua/jar/3KnuZcZuKz",
            "https://send.monobank.ua/jar/3Knu/ZcZuKz",
            "https://send.monobank.ua/jar/..",
        ] {
            assert_eq!(id(link), None, "{link}");
        }
    }

    // A jar's owner names it: a broken character there must not lose the jar, nor one in
    // an error's text the error.
    #[test]
    fn a_broken_character_does_not_lose_the_jar_or_the_error() {
        let headers = monobank_core::Headers::new();
        let read = |body: &[u8]| {
            let answer = Answer::new(StatusCode::OK, &headers, body);
            read_jar::<serde_json::Value>(Method::GET, "/x", "/x", &answer, None)
        };
        let named: [&[u8]; 2] = [b"{\"title\":\"\xd0\"}", br#"{"title":"\ud83d"}"#];
        for body in named {
            assert_eq!(read(body).unwrap()["title"], "\u{fffd}");
        }
        let refused: [&[u8]; 2] = [
            b"{\"errCode\":\"TMR\",\"errText\":\"\xd0\"}",
            br#"{"errCode":"\ud83d","errText":"no"}"#,
        ];
        for body in refused {
            assert!(matches!(read(body), Err(Error::Api(_))));
        }
    }

    #[test]
    fn error_probe() {
        assert!(ErrorProbe::is_error(
            br#"{"errCode":"TMR","errText":"Too many requests"}"#
        ));
        assert!(ErrorProbe::is_error(br#"{"errCode":1001}"#));
        // One byte order mark before the answer is skipped.
        assert!(ErrorProbe::is_error(
            "\u{feff}{\"errCode\":\"TMR\"}".as_bytes()
        ));
        assert!(!ErrorProbe::is_error(br#"{"errCode":"","name":"x"}"#));
        assert!(!ErrorProbe::is_error(br#"{"errCode":null,"name":"x"}"#));
        assert!(!ErrorProbe::is_error(br#"{"name":"x"}"#));
        assert!(!ErrorProbe::is_error(b"[]"));
        assert!(!ErrorProbe::is_error(b"not json"));
    }

    #[test]
    fn page_takes_either_name_of_the_long_id() {
        let page = |json: &str| serde_json::from_str::<JarPage>(json).unwrap().long_jar_id;
        let long = |id: &str| Some(LongJarId::new(id));
        assert_eq!(page(r#"{"extJarId":"ext"}"#), long("ext"));
        assert_eq!(page(r#"{"longJarId":"old"}"#), long("old"));
        assert_eq!(page(r#"{"extJarId":"ext","longJarId":"old"}"#), long("ext"));
        assert_eq!(page(r#"{"extJarId":"","longJarId":"old"}"#), long("old"));
        assert_eq!(page(r#"{"name":"x"}"#), None);
    }

    // The title and the description are the owner's own text, and fundraising texts
    // often carry a card, a phone or a name (#323): `Debug` hides both, as the private
    // `client_info::Jar` does, and says only whether there is a description. Ids and
    // amounts stay, so a log line still finds the jar.
    #[test]
    fn debug_hides_the_owner_s_texts_and_keeps_ids_and_amounts() {
        let title = "Збір для Івана Петренка";
        let text = "Картка 4441111111111112, тел. +380501234567";
        let jar: Jar = serde_json::from_value(serde_json::json!({
            "jarId": "5BZHrPrJwr", "title": title, "description": text,
            "amount": 150, "goal": 700, "currency": 980
        }))
        .unwrap();
        let page: JarPage = serde_json::from_value(serde_json::json!({
            "name": title, "description": text, "jarAmount": 150, "jarGoal": 700,
            "avatar": "https://example.com/avatars/owner-photo.jpg",
            "currency": "980", "extJarId": "ext-1", "isTrusted": true
        }))
        .unwrap();
        for debug in [
            format!("{jar:?}"),
            format!("{jar:#?}"),
            format!("{page:?}"),
            format!("{page:#?}"),
        ] {
            for hidden in [
                "4441111111111112",
                "380501234567",
                "Івана",
                "Збір",
                "Картка",
                "owner-photo",
            ] {
                assert!(!debug.contains(hidden), "{hidden} in {debug}");
            }
            assert!(debug.contains("150") && debug.contains("700"), "{debug}");
        }
        let debug = format!("{jar:?}");
        assert!(
            debug.contains("5BZHrPrJwr") && debug.contains("title: ***"),
            "{debug}"
        );
        assert!(debug.contains("description: Some(***)"), "{debug}");
        let debug = format!("{page:?}");
        assert!(
            debug.contains("ext-1") && debug.contains("name: ***"),
            "{debug}"
        );
        assert!(debug.contains("avatar: Some(***)"), "{debug}");
        let bare: Jar = serde_json::from_value(serde_json::json!({
            "jarId": "a", "title": "t", "amount": 1, "currency": 980
        }))
        .unwrap();
        assert!(format!("{bare:?}").contains("description: None"));
    }

    #[test]
    fn round_trips_through_the_sdk_json_form() {
        let jar: Jar = serde_json::from_str(
            r#"{"jarId":"a","title":"t","description":"d","ownerName":"o","ownerIcon":"i","amount":150,"goal":7,"currency":980,"closed":true}"#,
        )
        .unwrap();
        let back: Jar = serde_json::from_str(&serde_json::to_string(&jar).unwrap()).unwrap();
        assert_eq!(back, jar);
        let page: JarPage = serde_json::from_str(
            r#"{"name":"n","description":"d","avatar":"a","ownerName":"o","jarAmount":1,"jarGoal":2,"currency":"980","jarStatus":"ACTIVE","longJarId":"l","isTrusted":true}"#,
        )
        .unwrap();
        let json = serde_json::to_value(&page).unwrap();
        assert_eq!(json["extJarId"], "l");
        assert_eq!(json["currency"], 980);
        let back: JarPage = serde_json::from_value(json).unwrap();
        assert_eq!(back, page);
    }

    #[test]
    fn missing_goal_and_owner_and_null_flags_decode() {
        let jar: Jar =
            serde_json::from_str(r#"{"jarId":"a","title":"t","amount":1,"currency":980}"#).unwrap();
        assert_eq!(
            (jar.goal, jar.goal(), jar.owner_name.as_str()),
            (None, None, "")
        );
        let page: JarPage = serde_json::from_str(r#"{"name":null,"isTrusted":null}"#).unwrap();
        assert_eq!((page.name.as_str(), page.is_trusted), ("", false));
    }

    #[test]
    fn money_accessors() {
        let jar: Jar = serde_json::from_str(
            r#"{"jarId":"a","title":"t","ownerName":"o","amount":150,"goal":0,"currency":980}"#,
        )
        .unwrap();
        assert_eq!(jar.amount(), Some(Money::new(150, Currency::UAH)));
        assert_eq!(jar.goal(), None);
        assert_eq!(jar.closed, None);
        let page: JarPage =
            serde_json::from_str(r#"{"jarAmount":150,"jarGoal":1000,"currency":"980"}"#).unwrap();
        assert_eq!(page.amount(), Some(Money::new(150, Currency::UAH)));
        assert_eq!(page.goal(), Some(Money::new(1000, Currency::UAH)));
        let page: JarPage = serde_json::from_str(r#"{"jarAmount":150,"jarGoal":0}"#).unwrap();
        assert_eq!((page.amount(), page.goal()), (None, None));
    }
}
