//! The token endpoint of the payment webhooks: the address given to
//! [`save_webhook`](crate::Client::save_webhook) as `token_url`.
//!
//! The bank presents the `login` and `token_secret` of the webhook settings there as
//! `client_id` and `client_secret`, and gets an `access_token`. It calls the endpoint
//! while `save_webhook` runs, and saves the settings only when it gets a token; it then
//! sends the token with each delivery, and the [`Receiver`](super::Receiver) checks it.
//! [`TokenEndpoint`] is that endpoint, ready made: the same wire as go-monobank-sdk's
//! `NewTokenHandler`, so both SDKs issue and accept the same tokens.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit as _, Mac as _};
use http::{HeaderMap, StatusCode};
use jiff::Timestamp;
use serde::Serialize;
use serde::de::{Deserializer as _, IgnoredAny, MapAccess, Visitor};
use sha2::{Digest as _, Sha256};
use subtle::{Choice, ConditionallySelectable as _, ConstantTimeEq as _};

use crate::Secret;
use monobank_core::InvalidRequest;

/// The `expires_in` of every token, in seconds. The spec recommends 5 to 15 minutes.
pub const TOKEN_EXPIRES_IN: u32 = 600;

/// The largest token request body read, in bytes; a larger one is answered 413.
pub const MAX_TOKEN_REQUEST_BYTES: usize = 64 * 1024;

/// How many minutes before the current one still have their token in force. A token
/// issued in the last second of a minute has to last `expires_in`, 10 minutes; one
/// more covers a delivery sent at the very end and a clock up to a minute ahead.
const PAST_MINUTES: i64 = 11;

/// Separates these tokens from any other use of the same secret. Its number changes
/// with the way a token is computed; go-monobank-sdk uses the same.
const LABEL: &str = "monobank/business/token/1";

/// The shortest `token_secret` taken, in bytes: it is the key of the tokens.
const MIN_SECRET_BYTES: usize = 32;

/// What [`TokenEndpointBuilder::on_rejected`] keeps.
type RejectionHook = Arc<dyn Fn(&TokenError) + Send + Sync + 'static>;

/// What the bank presents to the token endpoint: the `login` and `token_secret` given
/// to [`save_webhook`](crate::Client::save_webhook), exactly the same text.
///
/// `Debug` hides both. There is no `Serialize`: write the secret into your
/// configuration yourself, never a dump of this type.
#[derive(Clone)]
pub struct TokenCredentials {
    login: Secret,
    token_secret: Secret,
}

impl TokenCredentials {
    /// The bank sends `login` as `client_id` and `token_secret` as `client_secret`.
    /// `token_secret` is also the key the tokens are computed with, so it must be at
    /// least 32 bytes: use a random one, such as 32 random bytes in base64.
    pub fn new(login: impl Into<String>, token_secret: Secret) -> Self {
        Self {
            login: Secret::new(login.into()),
            token_secret,
        }
    }

    /// What is wrong with the pair, `None` when the token endpoint takes it: the check
    /// [`TokenEndpointBuilder::build`] makes. Ask it before `build` to name your own
    /// setting (an environment variable, a config key) in the message, without reading
    /// the error's text. The login is checked first.
    ///
    /// ```
    /// use monobank_business::Secret;
    /// use monobank_business::webhook::{CredentialsProblem, TokenCredentials};
    ///
    /// let pair = TokenCredentials::new("shop-webhooks", Secret::new("too-short"));
    /// assert_eq!(pair.problem(), Some(CredentialsProblem::ShortSecret));
    /// ```
    #[must_use]
    pub fn problem(&self) -> Option<CredentialsProblem> {
        let secret = self.token_secret.expose_secret();
        if monobank_core::is_blank(self.login.expose_secret()) {
            Some(CredentialsProblem::EmptyLogin)
        } else if monobank_core::is_blank(secret) {
            Some(CredentialsProblem::EmptySecret)
        } else if secret.len() < MIN_SECRET_BYTES {
            Some(CredentialsProblem::ShortSecret)
        } else {
            None
        }
    }
}

impl fmt::Debug for TokenCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenCredentials")
            .field("login", &self.login)
            .field("token_secret", &self.token_secret)
            .finish()
    }
}

/// A pair of credentials with the digests a request is compared with.
struct Pair {
    login: Secret,
    secret: Secret,
    login_sum: [u8; 32],
    secret_sum: [u8; 32],
}

/// The token endpoint of the payment webhooks: give its address to
/// [`save_webhook`](crate::Client::save_webhook) as `token_url`, and its
/// [`active_tokens`](Self::active_tokens) to the [`Receiver`](super::Receiver).
/// [Official docs](https://corp-api.monobank.ua/docs/#tag/webhooks).
///
/// ```
/// use monobank_business::Secret;
/// use monobank_business::webhook::{Receiver, TokenCredentials, TokenEndpoint};
///
/// # fn run() -> monobank_business::Result<()> {
/// // The same login and token secret as in `WebhookSettings::new`.
/// let tokens = TokenEndpoint::new(TokenCredentials::new(
///     "shop-webhooks",
///     Secret::new("a-random-secret-of-32-bytes-or-more"),
/// ))?;
/// let receiver = Receiver::new(Secret::new("signing-secret"), {
///     let tokens = tokens.clone();
///     move || tokens.active_tokens()
/// })?;
/// // With the `axum` feature:
/// // Router::new()
/// //     .nest("/webhooks/token", tokens.into_router())
/// //     .nest("/webhooks/payments", receiver.into_router(handler))
/// # let _ = receiver;
/// # Ok(())
/// # }
/// ```
///
/// # Setting up
///
/// The bank calls the token endpoint while `save_webhook` runs and saves the settings
/// only when it gets a token. So serve the token endpoint and the receiver first, then
/// call `save_webhook`. The address may not redirect.
///
/// # Tokens
///
/// Tokens are computed, not stored. A token is
///
/// ```text
/// base64url(HMAC-SHA256(token_secret, "monobank/business/token/1\n" + minute + "\n" + login))
/// ```
///
/// without padding, where `minute` is the Unix time in seconds divided by 60, rounded
/// down, in decimal. Endpoints with the same credentials therefore issue and accept the
/// same tokens: several instances need no shared store, a token issued before a
/// restart is accepted after it, and go-monobank-sdk's `TokenHandler` with the same
/// credentials accepts them too. Requests within one minute get the same token.
///
/// `expires_in` is [`TOKEN_EXPIRES_IN`], 600 s. A token is accepted that long and 1 to
/// 2 minutes more, also by an instance whose clock is up to a minute behind. Keep the
/// clocks synchronised: a delivery whose token is not in force is answered 401, and
/// the bank does not repeat it. A single token cannot be revoked; replacing the secret
/// ends all of them.
///
/// # Replacing the secret
///
/// `save_webhook` replaces the token secret and the signing secret together.
///
/// 1. Add the new pair beside the old one
///    ([`add_credentials`](TokenEndpointBuilder::add_credentials)) in every instance, and
///    the new signing secret, if it changes too
///    ([`add_signing_secret`](super::ReceiverBuilder::add_signing_secret)).
/// 2. Wait 30 minutes after that rollout in which no instance was down and no delivery
///    ended in a way the bank repeats (no answer within 15 s, 3xx, 408, 429, 5xx). Then
///    call `save_webhook` with the new values.
/// 3. If it returned an error, keep the old values and call it again: the old settings
///    may still be in force. Once it succeeds, wait at least 30 minutes, then remove the
///    old pair and the old signing secret.
/// 4. Compare the statement with the payments received since before the change.
///
/// The old pair does not save a late repeat: a token is refused at most 12 minutes after
/// it was issued, also while its pair is still here, and the bank does not repeat a
/// delivery answered 401. The pair stays because the bank may still ask for a token with
/// it. The bank does not document which token a repeated delivery carries.
///
/// If a secret has leaked, do not wait: call `save_webhook` as soon as every instance has
/// the new values, and remove the old pair and the old signing secret right after it
/// succeeds. If it returned an error, call it again at once; the old values go only after
/// it succeeds. Find the payments lost in between in the statement.
///
/// All pairs are of one company; for several companies build an endpoint for each.
///
/// # Answers
///
/// | Request | Answer |
/// |---|---|
/// | not `POST` ([`into_router`] and [`into_actix_resource`] only) | 405, `Allow: POST` |
/// | body over [`MAX_TOKEN_REQUEST_BYTES`] ([`issue`](Self::issue), [`into_router`], [`into_actix_resource`], or [`refuse_too_large`](Self::refuse_too_large) from your handler) | 413 |
/// | body that did not arrive whole ([`into_router`], [`into_actix_resource`], or [`refuse_incomplete_body`](Self::refuse_incomplete_body) from your handler) | 408 |
/// | not a JSON object; `client_id` or `client_secret` missing, empty, repeated or not a string | 400 |
/// | not one of the pairs (the answer does not tell which field is wrong) | 401 |
/// | otherwise | 200 `{"access_token":"…","expires_in":600}`, `Cache-Control: no-store` |
///
/// Unknown fields are ignored. The body of a refusal is `{"error":"…"}` with a fixed
/// text ([`TokenError::public_text`]); details go only to
/// [`on_rejected`](TokenEndpointBuilder::on_rejected) and the logs (variant and status,
/// never a value from the request). `save_webhook` reports a 401 as
/// `WEBHOOK_TOKEN_UNAUTHORIZED` and the other refusals as `WEBHOOK_TOKEN_UNREACHABLE`.
/// A `Content-Type` other than `application/json` refuses nothing; it is logged at
/// debug level.
///
/// Credentials are compared by their SHA-256 digests, every pair and both fields each
/// time, so the time taken does not tell which field or pair differed.
///
/// Cheap to clone (an `Arc` inside). `Debug` shows how many pairs there are, not the
/// pairs.
///
// Without `axum` the method is not in this build: the link goes to the docs built with
// every feature, so the table reads the same.
#[cfg_attr(feature = "axum", doc = "[`into_router`]: Self::into_router")]
#[cfg_attr(
    feature = "actix-web",
    doc = "[`into_actix_resource`]: Self::into_actix_resource"
)]
#[cfg_attr(
    not(feature = "axum"),
    doc = concat!(
        "[`into_router`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/webhook/struct.TokenEndpoint.html#method.into_router"
    )
)]
#[cfg_attr(
    not(feature = "actix-web"),
    doc = concat!(
        "[`into_actix_resource`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/webhook/struct.TokenEndpoint.html#method.into_actix_resource"
    )
)]
#[derive(Clone)]
pub struct TokenEndpoint {
    inner: Arc<Inner>,
}

struct Inner {
    pairs: Vec<Pair>,
    body_timeout: Duration,
    on_rejected: Option<RejectionHook>,
}

impl fmt::Debug for TokenEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenEndpoint")
            .field("credentials", &self.inner.pairs.len())
            .field("on_rejected", &self.inner.on_rejected.is_some())
            .field("body_timeout", &self.inner.body_timeout)
            .finish()
    }
}

/// Settings for [`TokenEndpoint::builder`].
#[must_use]
pub struct TokenEndpointBuilder {
    credentials: Vec<TokenCredentials>,
    body_timeout: Duration,
    on_rejected: Option<RejectionHook>,
}

impl fmt::Debug for TokenEndpointBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenEndpointBuilder")
            .field("credentials", &self.credentials.len())
            .field("on_rejected", &self.on_rejected.is_some())
            .field("body_timeout", &self.body_timeout)
            .finish()
    }
}

impl TokenEndpointBuilder {
    /// Takes one more pair, while you replace the secret (see [`TokenEndpoint`]).
    pub fn add_credentials(mut self, credentials: TokenCredentials) -> Self {
        self.credentials.push(credentials);
        self
    }

    /// Time to read the whole body in the ready axum and actix-web routes.
    /// The default is 10 seconds from the first read. [`Duration::ZERO`] disables
    /// this limit. Expiry is logged and reported to [`on_rejected`](Self::on_rejected)
    /// as an incomplete body (408). The limit excludes processing and does not
    /// apply when your server reads the body itself.
    pub fn body_timeout(mut self, timeout: Duration) -> Self {
        self.body_timeout = timeout;
        self
    }

    /// Called with every refusal before it is answered, except a 405 for another
    /// method. Its texts carry no `client_id`, secret, token or other value from the
    /// request. A hook that panics does not change the answer.
    pub fn on_rejected(mut self, hook: impl Fn(&TokenError) + Send + Sync + 'static) -> Self {
        self.on_rejected = Some(Arc::new(hook));
        self
    }

    /// The endpoint. Does no I/O.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidRequest`](crate::Error::InvalidRequest): a login or a token
    /// secret is empty or blank, or a token secret is shorter than 32 bytes. The error names the
    /// pair by its place (0 is the one given to [`TokenEndpoint::builder`], then the
    /// [`add_credentials`](Self::add_credentials) in order), as go-monobank-sdk's does,
    /// and never quotes a value. [`TokenCredentials::problem`] says the same of one pair
    /// as data.
    pub fn build(self) -> crate::Result<TokenEndpoint> {
        for (index, credentials) in self.credentials.iter().enumerate() {
            if let Some(problem) = credentials.problem() {
                return Err(crate::Error::InvalidRequest(InvalidRequest::new(format!(
                    "token endpoint credentials {index}: the {problem}"
                ))));
            }
        }
        Ok(TokenEndpoint {
            inner: Arc::new(Inner {
                pairs: pairs(&self.credentials),
                body_timeout: self.body_timeout,
                on_rejected: self.on_rejected,
            }),
        })
    }
}

/// Why the token endpoint refuses a pair of credentials: from
/// [`TokenCredentials::problem`]. `Display` is the words of the
/// [`build`](TokenEndpointBuilder::build) error (`login is empty`), never a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CredentialsProblem {
    /// The login (`client_id`) is empty or blank.
    EmptyLogin,
    /// The token secret is empty or blank.
    EmptySecret,
    /// The token secret is shorter than 32 bytes.
    ShortSecret,
}

impl fmt::Display for CredentialsProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyLogin => "login is empty",
            Self::EmptySecret => "token secret is empty",
            Self::ShortSecret => "token secret is shorter than 32 bytes",
        })
    }
}

impl TokenEndpoint {
    /// An endpoint for one pair of credentials.
    ///
    /// # Errors
    ///
    /// As [`TokenEndpointBuilder::build`].
    pub fn new(credentials: TokenCredentials) -> crate::Result<Self> {
        Self::builder(credentials).build()
    }

    /// More pairs (while you replace the secret) or a hook for refusals.
    pub fn builder(credentials: TokenCredentials) -> TokenEndpointBuilder {
        TokenEndpointBuilder {
            credentials: vec![credentials],
            body_timeout: monobank_core::webhook::DEFAULT_BODY_TIMEOUT,
            on_rejected: None,
        }
    }

    /// Reads a token request and returns the token of the pair it presents: the
    /// framework-free core of the endpoint. `body` is the whole request body; limit
    /// it to [`MAX_TOKEN_REQUEST_BYTES`] while you read it (a longer `body` is refused
    /// here too). If your server stops reading at the limit, report it with
    /// [`refuse_too_large`](Self::refuse_too_large), and a body that did not arrive
    /// whole with [`refuse_incomplete_body`](Self::refuse_incomplete_body); answer with
    /// what they return.
    ///
    /// Answer `Ok` with [`IssuedToken::response`]; answer `Err` with
    /// [`TokenError::status`] and [`TokenError::body`], as `application/json`. Refusals
    /// have been logged and given to
    /// [`on_rejected`](TokenEndpointBuilder::on_rejected) already.
    ///
    /// # Errors
    ///
    /// [`TokenError::TooLarge`], [`TokenError::Malformed`],
    /// [`TokenError::Unauthorized`]; see the table of [`TokenEndpoint`].
    pub fn issue(&self, headers: &HeaderMap, body: &[u8]) -> Result<IssuedToken, TokenError> {
        self.issue_at(headers, body, Timestamp::now())
    }

    /// [`issue`](Self::issue) at `now`, for tests.
    ///
    /// # Errors
    ///
    /// As [`issue`](Self::issue).
    #[doc(hidden)]
    pub fn issue_at(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        now: Timestamp,
    ) -> Result<IssuedToken, TokenError> {
        if !is_json_media(headers) {
            tracing::debug!(
                "monobank: a business token request came without one Content-Type: \
                 application/json; it is not refused for it"
            );
        }
        let issued = self.read(body).map(|pair| IssuedToken {
            access_token: Secret::new(access_token(
                pair.login.expose_secret(),
                pair.secret.expose_secret(),
                unix_minute(now),
            )),
            expires_in: TOKEN_EXPIRES_IN,
        });
        issued.inspect_err(|error| self.rejected(error))
    }

    /// Reports a body over [`MAX_TOKEN_REQUEST_BYTES`] that your server refused while
    /// it read it, before [`issue`](Self::issue) could see it, and returns the
    /// [`TokenError::TooLarge`] to answer with. The refusal is logged and given to
    /// [`on_rejected`](TokenEndpointBuilder::on_rejected) as `issue` does with its own,
    /// so the hook sees every refusal whatever reads the body. A panic in the hook is
    /// caught and logged, and the answer stays as it was.
    ///
    /// Answer with [`TokenError::status`] (413) and [`TokenError::body`], as
    /// `application/json`. `into_router` (feature `axum`) and `into_actix_resource`
    /// (feature `actix-web`) call this themselves; call
    /// it when your own handler reads the body.
    ///
    /// # Example
    ///
    /// ```
    /// use monobank_business::Secret;
    /// use monobank_business::webhook::{MAX_TOKEN_REQUEST_BYTES, TokenCredentials, TokenEndpoint};
    ///
    /// # fn run() -> monobank_business::Result<()> {
    /// let tokens = TokenEndpoint::new(TokenCredentials::new(
    ///     "shop-webhooks",
    ///     Secret::new("a-random-secret-of-32-bytes-or-more"),
    /// ))?;
    /// // Your server reads at most one byte over the limit, and this body has it.
    /// let read = vec![b' '; MAX_TOKEN_REQUEST_BYTES + 1];
    /// if read.len() > MAX_TOKEN_REQUEST_BYTES {
    ///     let refusal = tokens.refuse_too_large();
    ///     assert_eq!(refusal.status(), 413);
    ///     // Answer with `refusal.status()` and `refusal.body()`, as application/json.
    /// }
    /// # Ok(())
    /// # }
    /// # run().unwrap();
    /// ```
    #[must_use = "the error is the answer to send"]
    pub fn refuse_too_large(&self) -> TokenError {
        let error = TokenError::TooLarge {
            limit: MAX_TOKEN_REQUEST_BYTES,
        };
        self.rejected(&error);
        error
    }

    /// Reports a body that did not arrive whole (the connection broke, or the server's
    /// read timed out) before [`issue`](Self::issue) could see it, and returns the
    /// [`TokenError::IncompleteBody`] to answer with: 408, which the bank retries. Logged
    /// and given to [`on_rejected`](TokenEndpointBuilder::on_rejected) as
    /// [`refuse_too_large`](Self::refuse_too_large) is.
    ///
    /// Answer with [`TokenError::status`] (408) and [`TokenError::body`], as
    /// `application/json`.
    ///
    /// # Example
    ///
    /// ```
    /// use monobank_business::Secret;
    /// use monobank_business::webhook::{TokenCredentials, TokenEndpoint};
    ///
    /// # fn run() -> monobank_business::Result<()> {
    /// let tokens = TokenEndpoint::new(TokenCredentials::new(
    ///     "shop-webhooks",
    ///     Secret::new("a-random-secret-of-32-bytes-or-more"),
    /// ))?;
    /// // Reading the body failed halfway.
    /// let refusal = tokens.refuse_incomplete_body();
    /// assert_eq!(refusal.status(), 408);
    /// # Ok(())
    /// # }
    /// # run().unwrap();
    /// ```
    #[must_use = "the error is the answer to send"]
    pub fn refuse_incomplete_body(&self) -> TokenError {
        let error = TokenError::IncompleteBody;
        self.rejected(&error);
        error
    }

    /// The pair a request presents.
    fn read(&self, body: &[u8]) -> Result<&Pair, TokenError> {
        if body.len() > MAX_TOKEN_REQUEST_BYTES {
            return Err(TokenError::TooLarge {
                limit: MAX_TOKEN_REQUEST_BYTES,
            });
        }
        let (client_id, client_secret) = read_request(body).map_err(TokenError::Malformed)?;
        find_pair(&self.inner.pairs, &client_id, &client_secret)
            .and_then(|index| self.inner.pairs.get(index))
            .ok_or(TokenError::Unauthorized)
    }

    /// Logs a refusal (variant and status only) and gives it to the hook.
    fn rejected(&self, error: &TokenError) {
        let (variant, status) = (error.log_name(), error.status().as_u16());
        tracing::debug!(
            variant,
            status,
            "monobank: a business token request was refused"
        );
        if let Some(hook) = &self.inner.on_rejected {
            // A panicking hook must not change the answer. AssertUnwindSafe: the hook
            // only borrows the error, and nothing of ours is used after a panic in it.
            let call = std::panic::AssertUnwindSafe(|| hook(error));
            if std::panic::catch_unwind(call).is_err() {
                tracing::warn!(
                    variant,
                    status,
                    "monobank: the on_rejected hook panicked; the answer is unchanged"
                );
            }
        }
    }

    /// Every access token in force now, for the [`Receiver`](super::Receiver): 13 for
    /// each pair (the next minute's, which an instance whose clock is ahead may
    /// already issue, the current one's and the 11 before it). Does no I/O.
    #[must_use]
    pub fn active_tokens(&self) -> Vec<Secret> {
        self.active_tokens_at(Timestamp::now())
    }

    /// Mount at the address given as `token_url`: see the table of [`TokenEndpoint`].
    ///
    /// `POST` runs [`issue`](Self::issue); a body over [`MAX_TOKEN_REQUEST_BYTES`] is
    /// refused with 413 while it is read, and one that does not arrive whole is
    /// answered 408 (axum's own answer would be 400); both go to
    /// [`on_rejected`](TokenEndpointBuilder::on_rejected) like any refusal. Other
    /// methods get 405 with `Allow: POST`. The whole body must arrive within
    /// [`body_timeout`](TokenEndpointBuilder::body_timeout) (10 seconds by default)
    /// or the endpoint reports an incomplete body (408).
    #[cfg(feature = "axum")]
    pub fn into_router(self) -> axum::Router {
        use axum::body::Body;
        use axum::extract::DefaultBodyLimit;
        use axum::routing::post;
        use monobank_core::webhook::__body::{BodyError, read_axum};

        let endpoint = move |headers: HeaderMap, request: axum::extract::Request| {
            let tokens = self.clone();
            async move {
                let issued =
                    match read_axum(request, MAX_TOKEN_REQUEST_BYTES, tokens.inner.body_timeout)
                        .await
                    {
                        Ok(body) => tokens.issue(&headers, &body),
                        // Refused before `issue` sees it, so reported here.
                        Err(BodyError::TooLarge) => Err(tokens.refuse_too_large()),
                        Err(BodyError::Incomplete) => Err(tokens.refuse_incomplete_body()),
                    };
                answer(issued).map(Body::from)
            }
        };
        let not_allowed = || async { method_not_allowed().map(Body::from) };
        axum::Router::new()
            .route("/", post(endpoint).fallback(not_allowed))
            .layer(DefaultBodyLimit::max(MAX_TOKEN_REQUEST_BYTES))
    }

    /// [`active_tokens`](Self::active_tokens) at `now`, for tests.
    #[doc(hidden)]
    #[must_use]
    pub fn active_tokens_at(&self, now: Timestamp) -> Vec<Secret> {
        let current = unix_minute(now);
        self.inner
            .pairs
            .iter()
            .flat_map(|pair| {
                (current - PAST_MINUTES..=current + 1).rev().map(|minute| {
                    Secret::new(access_token(
                        pair.login.expose_secret(),
                        pair.secret.expose_secret(),
                        minute,
                    ))
                })
            })
            .collect()
    }
}

/// The answer of the ready endpoints to what [`TokenEndpoint::issue`] returned, the same
/// on every framework: 200 with the token and `Cache-Control: no-store`, or the refusal's
/// status and body; JSON either way.
#[cfg(any(feature = "axum", feature = "actix-web"))]
fn answer(issued: Result<IssuedToken, TokenError>) -> http::Response<Vec<u8>> {
    match issued {
        Ok(issued) => issued.response(),
        Err(error) => json_answer(error.status(), error.body()),
    }
}

/// The answer of the ready webhook routes: 200 with no body, or the refusal in JSON.
#[cfg(any(feature = "axum", feature = "actix-web"))]
pub(super) fn answered(
    done: Result<(), monobank_core::webhook::WebhookError>,
) -> http::Response<Vec<u8>> {
    match done {
        Ok(()) => http::Response::new(Vec::new()),
        Err(error) => super::refusal(&error),
    }
}

/// `{"error":"<text>"}` with `status`.
pub(super) fn json_refusal(status: StatusCode, text: &str) -> http::Response<Vec<u8>> {
    json_answer(status, error_body(text))
}

fn json_answer(status: StatusCode, body: Vec<u8>) -> http::Response<Vec<u8>> {
    use http::header::{CONTENT_TYPE, HeaderValue};

    let mut answer = http::Response::new(body);
    *answer.status_mut() = status;
    answer
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    answer
}

/// The answer of the ready endpoints to a method other than POST: 405 with
/// `Allow: POST` and a JSON refusal, not reported (it is no delivery and no token
/// request).
#[cfg(any(feature = "axum", feature = "actix-web"))]
pub(super) fn method_not_allowed() -> http::Response<Vec<u8>> {
    use http::header::{ALLOW, HeaderValue};

    let mut answer = json_refusal(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    answer
        .headers_mut()
        .insert(ALLOW, HeaderValue::from_static("POST"));
    answer
}

/// A token issued by [`TokenEndpoint::issue`].
///
/// `Debug` hides the token.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct IssuedToken {
    /// The token (`access_token`).
    pub access_token: Secret,
    /// Its lifetime in seconds (`expires_in`), [`TOKEN_EXPIRES_IN`].
    pub expires_in: u32,
}

impl IssuedToken {
    /// The answer's body, as go-monobank-sdk writes it:
    /// `{"access_token":"…","expires_in":600}` and a line feed.
    #[must_use]
    pub fn body(&self) -> Vec<u8> {
        #[derive(Serialize)]
        struct Body<'a> {
            access_token: &'a str,
            expires_in: u32,
        }
        json_line(&Body {
            access_token: self.access_token.expose_secret(),
            expires_in: self.expires_in,
        })
    }

    /// The whole answer, as the ready endpoints send it: 200, `Content-Type:
    /// application/json`, `Cache-Control: no-store` and [`body`](Self::body). For a
    /// server the SDK has no ready endpoint for; the token must not be cached.
    ///
    /// `{:?}` of the answer shows its body, the token included: do not log it.
    #[must_use]
    pub fn response(&self) -> http::Response<Vec<u8>> {
        use http::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};

        let mut answer = http::Response::new(self.body());
        let headers = answer.headers_mut();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        answer
    }
}

/// `value` as JSON and a line feed, the way Go's `json.Encoder` writes it.
fn json_line(value: &impl Serialize) -> Vec<u8> {
    // Serialising a struct of strings and numbers into memory cannot fail.
    let mut line = serde_json::to_vec(value).unwrap_or_default();
    line.push(b'\n');
    line
}

/// `{"error":"<text>"}` and a line feed.
fn error_body(text: &str) -> Vec<u8> {
    #[derive(Serialize)]
    struct Body<'a> {
        error: &'a str,
    }
    json_line(&Body { error: text })
}

/// Why a token request was refused.
///
/// `Display` and `Debug` never show a value from the request. Answer with
/// [`status`](Self::status) and [`body`](Self::body) (with the `axum` feature it is
/// also an `IntoResponse`).
#[derive(Debug)]
#[non_exhaustive]
pub enum TokenError {
    /// The body is over the limit: 413.
    #[non_exhaustive]
    TooLarge {
        /// The limit, in bytes.
        limit: usize,
    },
    /// The body did not arrive whole: 408.
    IncompleteBody,
    /// The body is not a token request: 400.
    Malformed(MalformedTokenRequest),
    /// `client_id` and `client_secret` are not one of the pairs: 401.
    Unauthorized,
}

impl TokenError {
    /// The HTTP status to answer with.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::IncompleteBody => StatusCode::REQUEST_TIMEOUT,
            Self::Malformed(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
        }
    }

    /// The fixed text of the answer's body, the same as go-monobank-sdk's.
    #[must_use]
    pub fn public_text(&self) -> &'static str {
        match self {
            Self::TooLarge { .. } => "request body too large",
            Self::IncompleteBody => "the body did not arrive whole",
            Self::Malformed(_) => "malformed token request",
            Self::Unauthorized => "unknown client credentials",
        }
    }

    /// The answer's body: `{"error":"…"}` with [`public_text`](Self::public_text)
    /// and a line feed, as go-monobank-sdk writes it. Serve it as
    /// `application/json`.
    #[must_use]
    pub fn body(&self) -> Vec<u8> {
        error_body(self.public_text())
    }

    /// The variant's name, for the logs.
    fn log_name(&self) -> &'static str {
        match self {
            Self::TooLarge { .. } => "TooLarge",
            Self::IncompleteBody => "IncompleteBody",
            Self::Malformed(_) => "Malformed",
            Self::Unauthorized => "Unauthorized",
        }
    }
}

impl fmt::Display for TokenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { limit } => {
                write!(f, "token request refused: the body is over {limit} bytes")
            }
            Self::IncompleteBody => {
                f.write_str("token request refused: the body did not arrive whole")
            }
            Self::Malformed(problem) => write!(f, "token request refused: {problem}"),
            Self::Unauthorized => f.write_str("token request credentials refused"),
        }
    }
}

impl std::error::Error for TokenError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Malformed(problem) => Some(problem),
            _ => None,
        }
    }
}

#[cfg(feature = "axum")]
impl axum::response::IntoResponse for TokenError {
    fn into_response(self) -> axum::response::Response {
        (
            self.status(),
            [(http::header::CONTENT_TYPE, "application/json")],
            self.body(),
        )
            .into_response()
    }
}

/// What is wrong with a token request body: the body is not a JSON object, or
/// `client_id` or `client_secret` is missing, empty, repeated or not a string.
///
/// `Display` names the field and the problem, never a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MalformedTokenRequest {
    field: Option<&'static str>,
    problem: &'static str,
}

impl fmt::Display for MalformedTokenRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.field {
            Some(field) => write!(f, "{field}: {}", self.problem),
            None => f.write_str(self.problem),
        }
    }
}

impl std::error::Error for MalformedTokenRequest {}

/// The minutes since the Unix epoch, rounded down.
fn unix_minute(now: Timestamp) -> i64 {
    now.as_second().div_euclid(60)
}

/// The token issued during `minute`; the rule is in the docs of [`TokenEndpoint`].
fn access_token(login: &str, secret: &str, minute: i64) -> String {
    // HMAC takes a key of any length.
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return String::new();
    };
    mac.update(format!("{LABEL}\n{minute}\n{login}").as_bytes());
    URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
}

/// Reads `client_id` and `client_secret`.
///
/// Field by field, so a repeated name is seen (serde's maps keep the last), names are
/// compared exactly (no case folding) after JSON unescaping, and other fields are
/// skipped whatever they hold.
fn read_request(body: &[u8]) -> Result<(String, String), MalformedTokenRequest> {
    let not_object = MalformedTokenRequest {
        field: None,
        problem: "the body is not a JSON object",
    };
    let mut deserializer = serde_json::Deserializer::from_slice(body);
    let fields = deserializer
        .deserialize_map(RequestVisitor)
        .map_err(|_| not_object.clone())?;
    deserializer.end().map_err(|_| not_object)?;
    let client_id = fields.client_id.into_text("client_id")?;
    let client_secret = fields.client_secret.into_text("client_secret")?;
    Ok((client_id, client_secret))
}

/// What a request body held of one field.
#[derive(Default)]
enum Field {
    #[default]
    Missing,
    Once(serde_json::Value),
    Repeated,
}

impl Field {
    fn add(&mut self, value: serde_json::Value) {
        *self = match self {
            Self::Missing => Self::Once(value),
            Self::Once(_) | Self::Repeated => Self::Repeated,
        };
    }

    fn into_text(self, field: &'static str) -> Result<String, MalformedTokenRequest> {
        let problem = match self {
            Self::Missing => "missing",
            Self::Repeated => "repeated",
            Self::Once(serde_json::Value::String(text)) if !text.is_empty() => return Ok(text),
            Self::Once(serde_json::Value::String(_)) => "empty",
            Self::Once(_) => "not a string",
        };
        Err(MalformedTokenRequest {
            field: Some(field),
            problem,
        })
    }
}

#[derive(Default)]
struct RequestFields {
    client_id: Field,
    client_secret: Field,
}

struct RequestVisitor;

impl<'de> Visitor<'de> for RequestVisitor {
    type Value = RequestFields;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<RequestFields, A::Error> {
        let mut fields = RequestFields::default();
        while let Some(name) = map.next_key::<String>()? {
            match &*name {
                "client_id" => fields.client_id.add(map.next_value()?),
                "client_secret" => fields.client_secret.add(map.next_value()?),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(fields)
    }
}

/// The pair `client_id` and `client_secret` present, if any.
///
/// Digests are compared, so the time does not depend on a length, and both fields of
/// every pair always are, so it does not tell which field differs or which pair
/// matched.
fn find_pair(pairs: &[Pair], client_id: &str, client_secret: &str) -> Option<usize> {
    let login_sum: [u8; 32] = Sha256::digest(client_id.as_bytes()).into();
    let secret_sum: [u8; 32] = Sha256::digest(client_secret.as_bytes()).into();
    let mut matched = Choice::from(0);
    let mut index = 0_u64;
    for (i, pair) in (0_u64..).zip(pairs) {
        let both = login_sum.ct_eq(&pair.login_sum) & secret_sum.ct_eq(&pair.secret_sum);
        matched |= both;
        index = u64::conditional_select(&index, &i, both);
    }
    bool::from(matched)
        .then(|| usize::try_from(index).ok())
        .flatten()
}

/// The pairs with their digests.
fn pairs(credentials: &[TokenCredentials]) -> Vec<Pair> {
    credentials
        .iter()
        .map(|c| Pair {
            login: c.login.clone(),
            secret: c.token_secret.clone(),
            login_sum: Sha256::digest(c.login.expose_secret().as_bytes()).into(),
            secret_sum: Sha256::digest(c.token_secret.expose_secret().as_bytes()).into(),
        })
        .collect()
}

/// Whether the request has one `Content-Type` of `application/json`, with any
/// parameters (the receiver's rule).
fn is_json_media(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(http::header::CONTENT_TYPE).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return false;
    };
    value.to_str().is_ok_and(|value| {
        value
            .split(';')
            .next()
            .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
    })
}

#[cfg(feature = "actix-web")]
mod with_actix;

#[cfg(test)]
mod tests;
