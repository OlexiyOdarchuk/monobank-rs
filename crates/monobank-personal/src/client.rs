//! The client of the personal API with a token: client info, webhook, statements, payments.

#[cfg(any(feature = "tokio", feature = "blocking"))]
use core::time::Duration;

use monobank_core::{
    Answer, ApiRequest, Call, DecodeError, Error, InvalidRequest, Method, Result, RetryClass,
    Secret, StatusCode, decode_json, is_blank,
};
use serde::Serialize;

#[cfg(feature = "blocking")]
use crate::blocking;
use crate::client_info::ClientInfo;
use crate::payment::{CreatedPayment, PaymentId, PaymentRequest, PaymentStatus};
use crate::url_check::check_webhook_url;
#[cfg(feature = "tokio")]
pub use with_tokio::{Client, ClientBuilder};

/// How long a statement stream (`Client::statement_stream`,
/// `blocking::Client::statement_iter`) waits between its own calls by default: the bank
/// allows one statement call per 60 s.
#[cfg(any(feature = "tokio", feature = "blocking"))]
pub const DEFAULT_STATEMENT_PACING: Duration = Duration::from_secs(60);

monobank_core::endpoints! {
    /// The pure forms of [`Client`]'s endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod client_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// The client: name, accounts, jars, the webhook URL, and the clients who gave
    /// them access as an accountant.
    ///
    /// `GET /personal/client-info`.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1client-info/get).
    ///
    /// The bank allows one call per 60 s (the spec): keep the answer. Retried after a
    /// temporary failure (it only reads). No limiter key: with
    /// [`IntervalLimiter::per_key`](crate::IntervalLimiter::per_key) it shares one
    /// interval with the other calls that have none.
    ///
    /// A persistent HTTP 500 with `ibus.DealsDepo 500` can affect just one client.
    /// Bank staff confirmed a bank-side incident in October 2026. Contact the bank
    /// if it persists after retries. Webhooks may still arrive.
    /// For HTTP 400 `VPN_BLOCKED`, see [`ApiError::is_vpn_blocked`](crate::ApiError::is_vpn_blocked).
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: HTTP 401 or 403 for a wrong or revoked token or denied access
    ///   ([`is_unauthorized`](crate::ApiError::is_unauthorized),
    ///   [`is_forbidden`](crate::ApiError::is_forbidden)); HTTP 429 when called more
    ///   than once in 60 s ([`is_rate_limited`](crate::ApiError::is_rate_limited)). The
    ///   spec lists no error responses.
    /// - [`Error::InvalidRequest`]: the token is empty or has characters a header
    ///   cannot carry.
    /// - [`Error::Transport`]: no answer (network, TLS, timeout).
    /// - [`Error::Decode`]: the answer has another shape.
    /// - [`Error::ResponseTooLarge`]: the answer is past the size limit the SDK reads (a
    ///   proxy or a wrong base URL, not the bank).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_personal::calls;
    ///
    /// # fn main() -> monobank_personal::Result<()> {
    /// // The async client sends it: `let info = client.client_info().await?;`, then
    /// // `info.account_by_iban("UA73...")` finds an account.
    /// let call = calls::client_info()?;
    /// assert_eq!(call.request().path_and_query()?, "/personal/client-info");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/client-info")]
    #[doc(alias = "client-info")]
    pub fn client_info(&self) -> ClientInfo {
        ApiRequest::get("/personal/client-info")
    }

    /// Creates a payment and sends a push for confirmation in the app.
    ///
    /// `POST /personal/payment/create`.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Platezhi-kliyenta/paths/~1personal~1payment~1create/post).
    ///
    /// Enable payments for the token at <https://api.monobank.ua/>. The bank chooses
    /// the source card unless [`PaymentRequest::account`] is set. Confirmation expires
    /// after three minutes. The spec lists
    /// HTTP 429 without a rate.
    ///
    /// The call is never repeated automatically. After a timeout, a 5xx or an answer
    /// that cannot be decoded, the payment may exist. Repeating it with the same
    /// `externalId` is safe, because the bank refuses that id again for 24 hours (a 400,
    /// `duplicate externalId`). The first answer's `paymentId` is then unknown, and the
    /// spec has no lookup by `externalId`, so [`Self::payment_status`] cannot be asked:
    /// learn the outcome from the final status, which carries `externalId`, at the
    /// callback URL (or at the token's webhook), or from the owner's app.
    ///
    /// Without [`callback_url`](PaymentRequest::callback_url) the bank sends the final
    /// status to the token's webhook, if one is set, where [`webhook::Receiver`](crate::webhook::Receiver)
    /// hands it over as [`WebhookEvent::Payment`](crate::webhook::WebhookEvent::Payment)
    /// (or answers 401 if it comes unsigned). How the bank signs these callbacks is
    /// unknown until a live check, so give a callback URL of its own.
    ///
    /// The limiter key is the route, `/personal/payment/create`: with
    /// [`IntervalLimiter::per_key`](crate::IntervalLimiter::per_key) a payment never
    /// waits behind [`client_info`](Self::client_info), the webhook or a statement. The
    /// spec states no rate for the payment calls; the interval is the limiter's.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`] for an invalid token header, amount below 1 UAH,
    /// other currency, an empty or blank `externalId` or `account`, a purpose of only whitespace, invalid field lengths or malformed callback URL, or a receiver
    /// in another format than the spec states (nothing is sent; the message never
    /// quotes the value): an iban of `UA` and 27 digits, a code of 1 to 20 digits, a
    /// card of 13 to 19 digits with a valid Luhn check digit, a phone `0XXXXXXXXX` or
    /// `380XXXXXXXXX`. Only ASCII digits count, and the value is checked as given: no
    /// spaces, dashes or `+`. The callback
    /// follows [`Self::set_webhook`] URL rules ([`Error::InsecureUrl`] for remote HTTP).
    /// [`Error::Api`] covers invalid fields, a duplicate external id within 24 hours,
    /// exceeded limits, another payment awaiting confirmation or push delivery
    /// failure (400), disabled payments or unknown client (403), unsupported method
    /// (405), throttling (429) or an internal or confirmation service error (500).
    /// After a 3xx, a 408, a 5xx, a 200 with an `errCode`, [`Error::Transport`], [`Error::Decode`] or
    /// [`Error::ResponseTooLarge`], the payment may exist: see above. If the bank sent its
    /// `paymentId` beside the `errCode`, [`ApiError::id`](crate::ApiError::id) has it for
    /// [`Self::payment_status`]. [`Error::Decode`] here means only that the answer
    /// has no usable `paymentId` (its text says that the action may have been done); any
    /// other field that cannot be read is `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_personal::payment::{ExternalId, Payee, PaymentRequest};
    /// use monobank_personal::{Currency, Money, calls};
    ///
    /// # fn main() -> monobank_personal::Result<()> {
    /// let request = PaymentRequest::new(
    ///     ExternalId::new("order-2026-000123"),
    ///     Payee::phone("380501234567"),
    ///     Money::new(15_000, Currency::UAH),
    ///     "Оплата за послуги",
    /// ).callback_url("https://example.com/payment-callback");
    /// // The async client sends it: `client.create_payment(&request).await?`.
    /// let call = calls::create_payment(&request)?;
    /// assert_eq!(call.request().path_and_query()?, "/personal/payment/create");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/payment/create")]
    pub fn create_payment(&self, payment: &PaymentRequest) -> CreatedPayment {
        let request = create_payment_request(payment)?.limiter_key("/personal/payment/create");
        Call::json(request).with_answer_id("paymentId")
    }

    /// Reads a payment of the token owner, including debits from individual cards.
    ///
    /// `POST /personal/payment/status`.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Platezhi-kliyenta/paths/~1personal~1payment~1status/post).
    /// Retried after a temporary failure: it only reads, although it is a `POST`. The
    /// spec states no rate for the payment calls. The limiter key is the route,
    /// `/personal/payment/status`, so with
    /// [`IntervalLimiter::per_key`](crate::IntervalLimiter::per_key) polling a payment
    /// waits neither behind [`client_info`](Self::client_info) nor behind the create.
    /// It does wait behind the previous poll: `per_key(60 s)` spaces status polls a
    /// minute apart, which is the limiter's choice, not the bank's. To poll more often
    /// inside the 3-minute confirmation window, poll from a client with a shorter
    /// interval or no limiter, or give it a [`RateLimiter`](crate::RateLimiter) of your
    /// own that spaces this route less (its context has the route and the key).
    ///
    /// # Errors
    ///
    /// [`Error::Api`] for an invalid request or an unknown or another client's id
    /// (400), disabled payments or unknown client (403), unsupported method (405),
    /// throttling (429) or an internal error (500).
    /// [`Error::InvalidRequest`] for an empty or blank `id` (nothing is sent) or an invalid token
    /// header.
    /// [`Error::Transport`], [`Error::Decode`] or [`Error::ResponseTooLarge`] if the
    /// reply is unavailable, malformed (also one with another `paymentId` than `id`) or
    /// over the limit.
    ///
    /// ```
    /// use monobank_personal::calls;
    /// use monobank_personal::payment::PaymentId;
    ///
    /// # fn main() -> monobank_personal::Result<()> {
    /// // The async client sends it: `client.payment_status(&id).await?`.
    /// let call = calls::payment_status(&PaymentId::new("2026121500012345"))?;
    /// assert_eq!(call.request().path_and_query()?, "/personal/payment/status");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/payment/status")]
    pub fn payment_status(&self, id: &PaymentId) -> PaymentStatus {
        // A read: asking twice changes nothing.
        payment_status_call("/personal/payment/status", id, RetryClass::Safe)?
    }

    /// Cancels a payment awaiting confirmation. The push remains in the app but
    /// confirmation after cancellation has no effect.
    ///
    /// `POST /personal/payment/cancel`.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Platezhi-kliyenta/paths/~1personal~1payment~1cancel/post).
    /// No automatic replay once sent. The spec states no rate for the payment calls.
    /// The limiter key is the route, `/personal/payment/cancel`, so with
    /// [`IntervalLimiter::per_key`](crate::IntervalLimiter::per_key) a cancel waits
    /// neither behind [`client_info`](Self::client_info) nor behind the create.
    ///
    /// # Errors
    ///
    /// [`Error::Api`] if the payment is unknown or no longer awaiting confirmation
    /// (400), payments are disabled or the client is unknown (403), the method is
    /// unsupported (405), or the bank reports throttling (429) or an internal error (500).
    /// [`Error::InvalidRequest`] for an empty or blank `id` (nothing is sent) or an invalid token
    /// header. After [`Error::Transport`],
    /// [`Error::Decode`] (also for an answer with another `paymentId` than `id`) or
    /// [`Error::ResponseTooLarge`], check [`Self::payment_status`].
    ///
    /// ```
    /// use monobank_personal::calls;
    /// use monobank_personal::payment::PaymentId;
    ///
    /// # fn main() -> monobank_personal::Result<()> {
    /// // The async client sends it: `client.cancel_payment(&id).await?`.
    /// let call = calls::cancel_payment(&PaymentId::new("2026121500012345"))?;
    /// assert_eq!(call.request().path_and_query()?, "/personal/payment/cancel");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/payment/cancel")]
    pub fn cancel_payment(&self, id: &PaymentId) -> PaymentStatus {
        payment_status_call("/personal/payment/cancel", id, RetryClass::Never)?
    }

    /// Sets the URL where the bank sends an event for every new transaction of the
    /// client's accounts and jars.
    ///
    /// `POST /personal/webhook` with `{"webHookUrl": url}`.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1webhook/post).
    ///
    /// `Ok` means the bank answered 200, which, monobank's support said on 2026-12-23,
    /// means the address is accepted and saved, and later events go to it. Developers
    /// have reported a 200 with no address saved, so compare
    /// [`ClientInfo::web_hook_url`] from [`client_info`](Self::client_info) with `url`
    /// afterwards, respecting its one-call-per-minute limit. The spec describes a `GET` to
    /// `url` before the bank accepts it; support said the bank sends none. Answering a
    /// `GET` with 200 does no harm.
    ///
    /// Then each event is a `POST` that must be answered with 200 within 5 s; the bank
    /// tries again after 60 and 600 s, and after the third failure turns the webhook
    /// off: call this again to turn it back on. Events of a managed client's accounts
    /// are not sent. Not retried.
    ///
    /// `url` must be `https`: every transaction of the client travels to it. It is
    /// checked like a base URL: absolute, with a host, no user name or password, no
    /// fragment, and plain `http` only to this machine (for local tests). A query is
    /// allowed. The SDK sends it as you wrote it, so a URL with something a parser would
    /// correct or drop is refused: a space, a line break, a backslash, a `%` without two
    /// hex digits after it, or a host or path the parser would change (`127.1`, `..`,
    /// look-alike characters; write a host name with `ß` in its `xn--` form). Serve the
    /// webhook at a path with a secret segment, such as `/webhooks/monobank/personal/<secret>` (see
    /// [`webhook`](crate::webhook#the-url)); to change the secret, call this again with
    /// the new URL. To turn the webhook off, use [`delete_webhook`](Self::delete_webhook):
    /// an empty `url` is refused here.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: the bank refused: 401 or 403 for denied access, 429 when called
    ///   too often.
    /// - [`Error::InvalidRequest`]: `url` is not an absolute `https` URL as above
    ///   (nothing is sent); the token is empty or not a valid header. Without the
    ///   `std` feature the URL is checked as text, more strictly: the host must be
    ///   lower-case ASCII (no punycode `xn--` label) or an IP address in its usual form.
    /// - [`Error::InsecureUrl`]: `url` is plain `http` to another machine (nothing is
    ///   sent).
    /// - [`Error::Transport`]: no answer. The webhook may or may not be set: read
    ///   [`ClientInfo::web_hook_url`] to know.
    /// - [`Error::ResponseTooLarge`]: the answer is past the size limit the SDK reads (a
    ///   proxy or a wrong base URL, not the bank). The request was sent: the webhook
    ///   may be set.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_personal::calls;
    ///
    /// # fn main() -> monobank_personal::Result<()> {
    /// // The secret segment from config: `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET`.
    /// # let secret = "kV2x9Qm4Tz7Lp0Rs8Wn3Yb6Hc1Jd5Fg-";
    /// let url = format!("https://example.com/webhooks/monobank/personal/{secret}");
    /// // The async client sends it: `client.set_webhook(&url).await?`.
    /// let call = calls::set_webhook(&url)?;
    /// assert_eq!(call.request().path_and_query()?, "/personal/webhook");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/webhook")]
    #[doc(alias = "webHookUrl")]
    pub fn set_webhook(&self, url: &str) -> () {
        webhook_call::<()>(url, None)?
    }

    /// Turns the webhook off: the bank stops sending events.
    ///
    /// `POST /personal/webhook` with `{"webHookUrl":""}`.
    /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1webhook/post)
    /// (`SetWebHook`: "порожній рядок вимикає вебхук").
    ///
    /// A token has one webhook, so this turns delivery off for every program that uses
    /// the token, including a relay registered with the bank, whose targets (set up
    /// with [`webhook::Receiver::register`](crate::webhook::Receiver::register)) then
    /// get nothing either.
    ///
    /// The spec says an empty `webHookUrl` turns the webhook off; what
    /// [`ClientInfo::web_hook_url`] shows afterwards has not been checked against the
    /// bank (see the caveat on [`set_webhook`](Self::set_webhook) about a 200 that saved
    /// nothing).
    ///
    /// [`set_webhook`](Self::set_webhook) refuses an empty URL, because it checks that
    /// the URL is `https`; this call sends the empty one on purpose and checks nothing,
    /// as there is no URL. The spec describes the bank's `GET` check only for setting a
    /// URL. Not retried. The same call as `monobank-corporate`'s `delete_webhook`.
    ///
    /// # Errors
    ///
    /// - [`Error::Api`]: 401 or 403 for denied access, 429 when called too often.
    /// - [`Error::InvalidRequest`]: the token is empty or not a valid header (nothing
    ///   is sent).
    /// - [`Error::Transport`], [`Error::ResponseTooLarge`]: the webhook may or may not
    ///   be off: read [`ClientInfo::web_hook_url`] to check.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_personal::calls;
    ///
    /// # fn main() -> monobank_personal::Result<()> {
    /// // The async client sends it: `client.delete_webhook().await?`.
    /// let call = calls::delete_webhook()?;
    /// assert_eq!(call.request().path_and_query()?, "/personal/webhook");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/personal/webhook")]
    #[doc(alias = "webHookUrl")]
    #[doc(alias = "remove_webhook")]
    pub fn delete_webhook(&self) -> () {
        post_webhook_call::<()>("", None)?
    }
}

/// `payment/status` and `payment/cancel`: one request and one answer on two routes. The
/// answer must be of the payment asked for.
fn payment_status_call(
    route: &'static str,
    id: &PaymentId,
    retry: RetryClass,
) -> Result<Call<PaymentStatus>> {
    let request = payment_by_id(route, id, retry)?;
    let id = id.clone();
    let read = move |answer: &Answer<'_>| {
        let status: PaymentStatus = decode_json(Method::POST, route, answer)?;
        if status.payment_id.as_str() == id.as_str().trim() {
            return Ok(status);
        }
        let why = serde::de::Error::custom("the answer is of another payment");
        Err(DecodeError::new(Method::POST, route, answer.status(), why, answer.body()).into())
    };
    Ok(Call::new(request, read).with_model_on::<PaymentStatus>(StatusCode::OK))
}

/// The request of `payment/status` and `payment/cancel`: the same body on two routes.
fn payment_by_id(route: &'static str, id: &PaymentId, retry: RetryClass) -> Result<ApiRequest> {
    if is_blank(id.as_str()) {
        return Err(invalid("paymentId is empty or blank"));
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Body<'a> {
        payment_id: &'a PaymentId,
    }

    // Its own key, the route (see `create_payment`).
    Ok(ApiRequest::post(route)
        .json(&Body { payment_id: id })?
        .retry(retry)
        .limiter_key(route))
}

/// `POST /personal/webhook`, with the relay protocol's optional `filter`. The answer's
/// body is not read: the bank sends `{"status":"ok"}` or nothing.
///
/// `filter` is the relay's `Filter` (`webhook::Receiver::register_filtered`), `()` for
/// none.
pub(crate) fn webhook_call<F: Serialize>(url: &str, filter: Option<&F>) -> Result<Call<()>> {
    check_webhook_url(url)?;
    post_webhook_call(url, filter)
}

/// `POST /personal/webhook` with `url` as it is: checked by the caller (empty for
/// [`calls::delete_webhook`](crate::calls::delete_webhook)).
fn post_webhook_call<F: Serialize>(url: &str, filter: Option<&F>) -> Result<Call<()>> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Body<'a, F> {
        web_hook_url: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        filter: Option<&'a F>,
    }

    let request = ApiRequest::post("/personal/webhook").json(&Body {
        web_hook_url: url,
        filter,
    })?;
    Ok(Call::empty(request))
}

fn create_payment_request(payment: &PaymentRequest) -> Result<ApiRequest> {
    // The spec (`v261218`, `ClientPaymentCreateRequest.ccy`): "поки підтримується лише
    // гривня (980)" (only the hryvnia for now), and `amount` has `minimum: 100`.
    if payment.amount.currency() != crate::Currency::UAH || payment.amount.minor() < 100 {
        return Err(invalid("payment amount must be at least 1 UAH"));
    }
    if payment
        .account
        .as_ref()
        .is_some_and(|id| is_blank(id.as_str()))
    {
        return Err(invalid("account must not be blank"));
    }
    if is_blank(payment.external_id.as_str()) {
        return Err(invalid("externalId is empty or blank"));
    }
    if payment.external_id.as_str().chars().count() > 50 {
        return Err(invalid("externalId must have at most 50 characters"));
    }
    if !(3..=420).contains(&payment.purpose.chars().count()) {
        return Err(invalid("purpose must have 3 to 420 characters"));
    }
    if is_blank(&payment.purpose) {
        return Err(invalid("purpose is only whitespace"));
    }
    crate::payee_check::check_payee(&payment.payee).map_err(invalid)?;
    let callback_url = payment.callback_url.as_ref().map(Secret::expose_secret);
    if let Some(url) = callback_url {
        if url.chars().count() > 2000 {
            return Err(invalid("callbackUrl must have at most 2000 characters"));
        }
        check_webhook_url(url)?;
    }

    use crate::payment::Payee;

    #[derive(Serialize)]
    #[serde(tag = "type", rename_all = "lowercase")]
    enum Destination<'a> {
        Iban {
            iban: &'a crate::Iban,
            #[serde(skip_serializing_if = "Option::is_none")]
            name: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            code: Option<&'a str>,
        },
        Card {
            card: &'a str,
        },
        Phone {
            phone: &'a str,
        },
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Body<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        account: Option<&'a str>,
        external_id: &'a crate::payment::ExternalId,
        receiver: Destination<'a>,
        amount: i64,
        ccy: crate::Currency,
        purpose: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        callback_url: Option<&'a str>,
    }
    ApiRequest::post("/personal/payment/create").json(&Body {
        account: payment.account.as_ref().map(AsRef::as_ref),
        external_id: &payment.external_id,
        receiver: match &payment.payee {
            Payee::Iban(details) => Destination::Iban {
                iban: &details.iban,
                name: details.name.as_deref(),
                code: details.code.as_deref(),
            },
            Payee::Card { card } => Destination::Card {
                card: card.expose_secret(),
            },
            Payee::Phone { phone } => Destination::Phone {
                phone: phone.expose_secret(),
            },
        },
        amount: payment.amount.minor(),
        ccy: payment.amount.currency(),
        purpose: &payment.purpose,
        callback_url,
    })
}

fn invalid(message: &'static str) -> Error {
    Error::InvalidRequest(InvalidRequest::new(message))
}

/// The async client (`tokio` feature).
#[cfg(feature = "tokio")]
mod with_tokio {
    use core::time::Duration;

    use futures_util::Stream;
    use jiff::Timestamp;
    use monobank_core::{Call, Result, Rows, Secret, TokenAuth, Transport, TransportBuilder};

    use super::{DEFAULT_STATEMENT_PACING, webhook_call};
    use crate::calls;
    use crate::client_info::AccountId;
    use crate::pages;
    use crate::public::API_BASE_URL;
    use crate::statement::StatementItem;
    // Names the docs link to; the code needs them only through paths.
    use crate::webhook::relay::Filter;
    #[cfg(doc)]
    use crate::{ClientInfo, Error};

    /// A client of the personal API, for the person whose token it holds: their accounts,
    /// jars, statements, payments and webhook.
    ///
    /// Get a token at <https://api.monobank.ua/>. `new` never fails and does no I/O;
    /// `builder` changes the defaults (see [`ClientBuilder`]). Cheap to clone: clones share
    /// the connection pool and the rate limiter. `Debug` does not show the token.
    ///
    /// The bank allows each of [`client_info`](Self::client_info) and
    /// [`statement`](Self::statement) once per 60 s and answers more with HTTP 429. Keep
    /// the [`ClientInfo`] instead of asking again, and give the client a
    /// [rate limiter](ClientBuilder::rate_limiter) so it waits instead of failing.
    ///
    /// ```no_run
    /// use monobank_personal::{AccountId, Client, Currency};
    ///
    /// # async fn run() -> monobank_personal::Result<()> {
    /// let client = Client::new(std::env::var("MONO_TOKEN").unwrap_or_default());
    /// let info = client.client_info().await?;
    /// for account in info.accounts_by_currency(Currency::UAH) {
    ///     if let Some(balance) = account.balance() {
    ///         println!("{:?}: {balance}", account.account_type);
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[derive(Debug, Clone)]
    pub struct Client {
        transport: Transport,
        auth: TokenAuth,
        statement_pacing: Duration,
    }

    impl Client {
        /// A client with the defaults: `https://api.monobank.ua`, the SDK's own HTTP client
        /// (built on the first call), [`RetryPolicy::default`](crate::RetryPolicy::default),
        /// no rate limiter, [`DEFAULT_STATEMENT_PACING`].
        ///
        /// A token that is blank, has whitespace at an end or that an HTTP header cannot
        /// carry is reported by the first call as [`Error::InvalidRequest`].
        #[must_use]
        pub fn new(token: impl Into<Secret>) -> Self {
            Self {
                transport: Transport::new(API_BASE_URL),
                auth: TokenAuth::new(token.into()),
                statement_pacing: DEFAULT_STATEMENT_PACING,
            }
        }

        /// A builder to change the defaults: timeouts, a proxy, a test server, retries,
        /// a rate limiter, the pacing of statement streams.
        ///
        /// ```
        /// use std::time::Duration;
        ///
        /// use monobank_personal::{Client, IntervalLimiter};
        ///
        /// # fn run() -> monobank_personal::Result<()> {
        /// let client = Client::builder("token")
        ///     // Your application, before `monobank-rs/<version>` in the User-Agent.
        ///     .user_agent("myshop/2.1")
        ///     // With `per_key`, one statement call per minute, whatever the account; the
        ///     // calls without a key (client info, webhook) share one more minute. Each
        ///     // payment route (create, status, cancel) is a key too, so it also gets one
        ///     // call a minute, although the spec states no rate for payments: to poll a
        ///     // payment's status more often, poll from a client with a shorter interval
        ///     // or no limiter, or use a `RateLimiter` of your own that spaces that route
        ///     // less.
        ///     // `IntervalLimiter::new` keeps one minute for every call of the client.
        ///     .rate_limiter(IntervalLimiter::per_key(Duration::from_secs(60)))
        ///     .build()?;
        /// # let _ = client;
        /// # Ok(())
        /// # }
        /// ```
        pub fn builder(token: impl Into<Secret>) -> ClientBuilder {
            ClientBuilder {
                transport: Transport::builder(API_BASE_URL),
                token: token.into(),
                statement_pacing: DEFAULT_STATEMENT_PACING,
            }
        }

        /// The transport, for the webhook relay's check of other tokens: its base URL and HTTP
        /// client, never this client's token.
        pub(crate) fn transport(&self) -> &Transport {
            &self.transport
        }

        /// `set_webhook` with the relay protocol's optional `filter` field, for registering
        /// with a relay (`webhook::Receiver::register_filtered`).
        pub(crate) async fn set_webhook_filtered(
            &self,
            url: &str,
            filter: Option<&Filter>,
        ) -> Result<()> {
            self.send(webhook_call(url, filter)?).await
        }

        /// Runs a call of this client: the front-end of [`calls`](crate::calls).
        pub(crate) async fn send<T>(&self, call: Call<T>) -> Result<T> {
            self.transport.execute_call(call, &self.auth).await
        }

        /// The transactions of an account or jar from `from` to `to`, at most 31 days and
        /// 1 hour (2 682 000 s; exact, whatever daylight saving time does, monobank's
        /// support said on 2026-12-23), as one call returns them. For longer periods, or more than
        /// 500 rows, use [`statement_stream`](Self::statement_stream).
        ///
        /// `GET /personal/statement/{account}/{from}/{to}`.
        /// [Official docs](https://api.monobank.ua/docs/index.html#tag/Kliyentski-personalni-dani/paths/~1personal~1statement~1{account}~1{from}~1{to}/get).
        ///
        /// - `account`: an [`AccountId`] or a jar's id (`AccountId::from(jar_id)`), or
        ///   [`AccountId::default_account`] (`"0"`).
        /// - `from`, `to`: both included, in whole seconds (a fraction is dropped).
        ///   `to = None` leaves `{to}` out, which the bank reads as now. The SDK checks
        ///   the period against the local clock. If the clocks differ, the SDK or the
        ///   bank may reject a period close to the limit that the other would accept.
        ///
        /// The spec limits an answer to 500 rows. In practice the bank returns the
        /// newest first and leaves older ones out. The spec allows one call per 60 s, and
        /// monobank's support said on 2026-12-23 that the limit counts per token. A live
        /// check on 2026-12-24 found it not enforced, neither per token nor per account: a
        /// token with 4 accounts made eight calls for one account within 1.1 s, and calls
        /// for the others, with no 429 and no rate-limit header (one observation, not a
        /// guarantee). The limiter key is `/personal/statement` for every account, so
        /// [`IntervalLimiter::per_key`](crate::IntervalLimiter::per_key) of 60 s spaces
        /// all the client's statements 60 s apart, and [`client_info`](Self::client_info)
        /// does not wait for them. Clients with different tokens need a limiter each:
        /// sharing one, their statements would wait for each other. Retried after a
        /// temporary failure (it only reads).
        ///
        /// # Errors
        ///
        /// - [`Error::InvalidRequest`]: `to` is not after `from`, or more than 2 682 000 s
        ///   after it (nothing is sent); the token is empty or not a valid header.
        /// - [`Error::Api`]: 400 for an unknown account, a period the bank refuses or
        ///   [`VPN_BLOCKED`](crate::ApiError::is_vpn_blocked), 401 or 403 for denied access,
        ///   429 when called more than once in 60 s.
        /// - [`Error::Transport`]: no answer.
        /// - [`Error::Decode`]: the answer has another shape, or one of its rows cannot be
        ///   read ([`DecodeError::row`](crate::DecodeError::row) says which); the stream gives
        ///   the other rows.
        /// - [`Error::ResponseTooLarge`]: the answer is past the size limit the SDK reads (a
        ///   proxy or a wrong base URL, not the bank).
        ///
        /// # Examples
        ///
        /// ```no_run
        /// use jiff::{SignedDuration, Timestamp};
        /// use monobank_personal::{AccountId, Client};
        ///
        /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
        /// let client = Client::new("token");
        /// let week_ago = Timestamp::now() - SignedDuration::from_hours(7 * 24);
        /// let rows = client
        ///     .statement(&AccountId::default_account(), week_ago, None)
        ///     .await?;
        /// for row in &rows {
        ///     println!("{} {}", row.time, row.amount);
        /// }
        /// # Ok(())
        /// # }
        /// ```
        #[doc(alias = "/personal/statement/{account}/{from}/{to}")]
        pub async fn statement(
            &self,
            account: &AccountId,
            from: Timestamp,
            to: Option<Timestamp>,
        ) -> Result<Vec<StatementItem>> {
            self.send(calls::statement(account, from, to, Timestamp::now())?)
                .await
        }

        /// One call for `[from, to]` in Unix seconds, `from < to`, within the bank's limit.
        async fn statement_window(
            &self,
            account: &AccountId,
            from: i64,
            to: i64,
        ) -> Result<Rows<Vec<StatementItem>>> {
            self.send(calls::statement_window(account, from, to)).await
        }

        /// Every transaction of an account or jar from `from` to `to`, over any period, one
        /// at a time, newest first.
        ///
        /// Calls `GET /personal/statement/{account}/{from}/{to}` (see
        /// [`statement`](Self::statement)) as often as needed:
        ///
        /// - The period is cut into windows of at most 31 days, the newest first.
        /// - When more rows match than an answer holds (500), the bank keeps the newest
        ///   and leaves older ones out (observed). Following the spec, the stream asks
        ///   the window again up to the oldest row's second and drops the
        ///   rows already yielded at that second: one for each yielded, with the same id
        ///   and amount or (a hold that closed) another amount of the same sign, or 0. If the
        ///   answer has more such rows than were yielded, one of them is new and nothing says
        ///   which: they all come, a row twice rather than a row lost. So a
        ///   reversal under the payment's id comes too, though
        ///   transaction ids are unique, monobank's support said on 2026-12-23. The order
        ///   of the rows inside an answer is not relied on.
        /// - Between its own calls it waits the client's
        ///   [`statement_pacing`](ClientBuilder::statement_pacing) (60 s by default), so a
        ///   year takes 12 calls or more and at least 11 minutes of waiting between them.
        ///   The calls also go through the client's rate limiter, and so do their repeats;
        ///   an [`IntervalLimiter`](crate::IntervalLimiter) of the same interval adds
        ///   nothing to this wait.
        ///
        /// `from` and `to` are included, in whole seconds. `to = None` means the moment the
        /// stream is first polled. A `to` more than an hour after that moment is cut to
        /// that hour: the walk starts at `to`, and the bank refuses a window that starts
        /// in the future (400 `Value 'from' must be before current time`). The hour leaves
        /// room for a clock that is behind; if this machine's clock is behind by more,
        /// newer rows are left out without an error. Nothing is fetched until the stream
        /// is polled, at most one answer (500 rows) is held in memory, and dropping the
        /// stream stops it: no task keeps running.
        ///
        /// To go on later, start the next stream at `to`, or at the time just before the
        /// first poll if that is earlier or `to` is `None`; not at the second after it,
        /// as a row may still come in that second. Skip the rows you already have.
        /// If your clock may be ahead of the bank's, start a little earlier: you skip the
        /// rows you already have anyway.
        ///
        /// # Errors
        ///
        /// The rows given are correct. An error is the stream's last item, and a new stream
        /// can go on from the time of the last row; but for [`Error::Row`]: one row cannot be
        /// read, and the stream goes on. The other rows are then not the whole statement: do
        /// not reconcile them, and do not move your mark of how far you have read past that
        /// row. (`try_next().await?` and `try_collect` stop there.)
        ///
        /// - [`Error::InvalidRequest`]: `from` is at or before 1970-01-01T00:00:00Z, `to`
        ///   is before `from`, or `from` is after the end of the walk (`to`, now with
        ///   `to = None`, at most an hour after now); nothing is sent. Or the token is not
        ///   valid.
        /// - [`Error::Api`] with 400 `Value field 'to' out of bounds` after the rows: the walk
        ///   reached the time before the account was opened, so all its rows were given. To
        ///   avoid it, start `from` no earlier than the opening.
        /// - [`Error::PageOverflow`]: 500 or more rows share one second, so some rows of
        ///   that second may be missing. Older rows can be fetched with a stream that ends
        ///   a second before [`at`](crate::PageOverflow::at).
        /// - [`Error::Decode`]: an answer that is no list; or, after its rows, a full one
        ///   that does not say where the next would start, as rows in it have no time that
        ///   can be read.
        /// - [`Error::ResponseTooLarge`]: an answer is past the size limit the SDK reads (a
        ///   proxy or a wrong base URL, not the bank).
        /// - The errors of [`statement`](Self::statement), from any of its calls.
        ///
        /// A runnable program that writes a statement to CSV with this stream:
        /// [`examples/statement_csv.rs`](https://github.com/OlexiyOdarchuk/monobank-rs/blob/main/crates/monobank/examples/statement_csv.rs).
        ///
        /// # Examples
        ///
        /// ```no_run
        /// use futures_util::TryStreamExt;
        /// use jiff::{SignedDuration, Timestamp};
        /// use monobank_personal::{AccountId, Client};
        ///
        /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
        /// let client = Client::new("token");
        /// let from = Timestamp::now() - SignedDuration::from_hours(90 * 24);
        /// let rows = client.statement_stream(&AccountId::default_account(), from, None);
        /// let mut rows = std::pin::pin!(rows);
        /// while let Some(row) = rows.try_next().await? {
        ///     println!("{} {}", row.time, row.amount);
        /// }
        /// # Ok(())
        /// # }
        /// ```
        #[doc(alias = "/personal/statement/{account}/{from}/{to}")]
        pub fn statement_stream(
            &self,
            account: &AccountId,
            from: Timestamp,
            to: Option<Timestamp>,
        ) -> impl Stream<Item = Result<StatementItem>> + Send + 'static {
            let client = self.clone();
            let account = account.clone();
            pages::statement_rows(
                from.as_second(),
                to.map(Timestamp::as_second),
                self.statement_pacing,
                move |from, to| {
                    let client = client.clone();
                    let account = account.clone();
                    async move { client.statement_window(&account, from, to).await }
                },
            )
        }
    }

    /// Changes the defaults of a [`Client`]; made by [`Client::builder`].
    ///
    /// Only [`build`](Self::build) can fail, for a base URL that is invalid or plain
    /// `http` to another machine. `Debug` does not show the token.
    #[derive(Debug, Clone)]
    #[must_use]
    pub struct ClientBuilder {
        transport: TransportBuilder,
        token: Secret,
        statement_pacing: Duration,
    }

    impl ClientBuilder {
        monobank_core::transport_builder_methods!(transport);

        /// How long [`Client::statement_stream`] waits between its own calls (default
        /// [`DEFAULT_STATEMENT_PACING`], 60 s: the bank's limit). `Duration::ZERO` turns
        /// the wait off, for a test server or when the rate limiter already spaces the
        /// calls.
        pub fn statement_pacing(mut self, pacing: Duration) -> Self {
            self.statement_pacing = pacing;
            self
        }

        /// Makes the client. Its HTTP client is built on the first call, or here with
        /// `configure_reqwest_0_13` (`reqwest-0_13` feature).
        ///
        /// # Errors
        ///
        /// - [`Error::InvalidRequest`] if the base URL is not an absolute `http` or
        ///   `https` URL, or has a user name, password, query or fragment.
        /// - [`Error::InsecureUrl`] if the base URL is plain `http` to a host other than
        ///   this machine, without
        ///   [`allow_insecure_base_url`](Self::allow_insecure_base_url).
        /// - [`Error::InvalidRequest`] if the application name given to
        ///   [`user_agent`](Self::user_agent) is empty or has anything but visible ASCII and
        ///   spaces.
        /// - [`Error::InvalidRequest`] if the token is empty or blank,
        ///   has whitespace at its start or end, or has characters a header cannot carry.
        pub fn build(self) -> Result<Client> {
            Ok(Client {
                transport: self.transport.build()?,
                auth: TokenAuth::checked(self.token)?,
                statement_pacing: self.statement_pacing,
            })
        }
    }
}
