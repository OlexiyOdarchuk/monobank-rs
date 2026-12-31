//! The company's payment webhook: where the bank sends payment events, and how it
//! gets a token to send them.
//!
//! For incoming events see [`webhook::Receiver`].
//!
#![cfg_attr(
    feature = "tokio",
    doc = "[`webhook::Receiver`]: crate::webhook::Receiver"
)]
#![cfg_attr(
    not(feature = "tokio"),
    doc = concat!(
        "[`webhook::Receiver`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/webhook/struct.Receiver.html"
    )
)]

use core::fmt;

use monobank_core::{
    ApiRequest, Error, InvalidRequest, Result, Secret, endpoints, ensure_url_as_written,
};
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use url::Url;

#[cfg(feature = "blocking")]
use crate::blocking;
#[cfg(feature = "tokio")]
use crate::client::Client;
use crate::common::empty;
use crate::common::{invalid, require_text};
use crate::prelude::*;
use crate::redact::UrlOrigin;

const WEBHOOKS: &str = "/ext/v1/webhooks";

/// The company's webhook settings for [`Client::save_webhook`] (`WebhookRequest`).
///
/// Before it saves them the bank calls `token_url` with `login` and `token_secret`
/// as `client_id` and `client_secret`, and wants a non-empty `access_token` back; it
/// sends that token as `Authorization: Bearer ...` with every event to `hook_url`,
/// signed with `signing_secret`. Every setter must be called: settings with a secret or a
/// URL that was not set are refused before sending, and the error names it.
///
/// `Debug` hides both secrets, the login and the paths of the URLs.
///
/// ```
/// use monobank_business::Secret;
/// use monobank_business::webhooks::WebhookSettings;
///
/// let settings = WebhookSettings::new("monobusiness-client-id").token_secret(Secret::new(std::env::var("WEBHOOK_TOKEN_SECRET").unwrap_or_default())).signing_secret(Secret::new(std::env::var("WEBHOOK_SIGNING_SECRET").unwrap_or_default())).token_url("https://api.company.example/webhooks/token").hook_url("https://api.company.example/webhooks/payments");
/// # let _ = settings;
/// ```
#[cfg_attr(
    any(feature = "tokio", feature = "blocking"),
    doc = "[`Client::save_webhook`]: crate::LinkClient::save_webhook"
)]
#[cfg_attr(
    not(any(feature = "tokio", feature = "blocking")),
    doc = concat!(
        "[`Client::save_webhook`]: https://docs.rs/monobank-business/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_business/struct.Client.html#method.save_webhook"
    )
)]
#[derive(Clone)]
#[must_use]
#[doc(alias = "WebhookRequest")]
pub struct WebhookSettings {
    login: String,
    token_secret: Secret,
    signing_secret: Secret,
    token_url: String,
    hook_url: String,
}

impl WebhookSettings {
    /// The settings with the `login` (`login`), the `client_id` your token endpoint takes.
    /// The two secrets and the two URLs are set by name, as nothing else would tell one from
    /// the other: call every setter.
    pub fn new(login: impl Into<String>) -> Self {
        Self {
            login: login.into(),
            token_secret: Secret::new(""),
            signing_secret: Secret::new(""),
            token_url: String::new(),
            hook_url: String::new(),
        }
    }

    /// The `client_secret` your token endpoint takes (`tokenSecret`).
    pub fn token_secret(mut self, secret: Secret) -> Self {
        self.token_secret = secret;
        self
    }

    /// The key of the events' HMAC-SHA256 signature (`signingSecret`). It must differ from
    /// the token secret, and the spec recommends at least 32 cryptographically random bytes.
    pub fn signing_secret(mut self, secret: Secret) -> Self {
        self.signing_secret = secret;
        self
    }

    /// The full HTTPS URL of your token endpoint (`tokenUrl`).
    pub fn token_url(mut self, url: impl Into<String>) -> Self {
        self.token_url = url.into();
        self
    }

    /// The full HTTPS URL that takes the events (`hookUrl`).
    pub fn hook_url(mut self, url: impl Into<String>) -> Self {
        self.hook_url = url.into();
        self
    }

    fn check(&self) -> Result<()> {
        require_text(&self.login, "the webhook login")?;
        if self.token_secret.expose_secret().trim().is_empty() {
            return Err(invalid("the webhook token secret is empty"));
        }
        if self.signing_secret.expose_secret().trim().is_empty() {
            return Err(invalid("the webhook signing secret is empty"));
        }
        if self.signing_secret.expose_secret() == self.token_secret.expose_secret() {
            return Err(invalid(
                "the webhook signing secret must differ from the token secret",
            ));
        }
        require_text(&self.token_url, "the webhook token URL")?;
        require_text(&self.hook_url, "the webhook URL of the events")?;
        check_url(&self.token_url, "the webhook token URL")?;
        check_url(&self.hook_url, "the webhook URL")
    }
}

/// The bank calls these URLs and takes HTTPS only; a loopback address would be the
/// bank's own machine, so it gets no exception.
fn check_url(text: &str, what: &'static str) -> Result<()> {
    // Before parsing, which would correct or drop parts of the text the bank is sent.
    ensure_url_as_written(text, what)?;
    let not_a_url = || Error::from(InvalidRequest::new(format!("{what} is not a URL")));
    let url = Url::parse(text).map_err(|_| not_a_url())?;
    if !url.has_host() {
        return Err(not_a_url());
    }
    match url.scheme() {
        "https" => Ok(()),
        "http" => Err(Error::InsecureUrl(url.origin().ascii_serialization())),
        _ => Err(invalid("a webhook URL must use https")),
    }
}

impl fmt::Debug for WebhookSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookSettings")
            .field("login", &crate::redact::Redacted)
            .field("token_secret", &self.token_secret)
            .field("signing_secret", &self.signing_secret)
            .field("token_url", &UrlOrigin(&self.token_url))
            .field("hook_url", &UrlOrigin(&self.hook_url))
            .finish()
    }
}

impl Serialize for WebhookSettings {
    fn serialize<S: Serializer>(&self, serializer: S) -> core::result::Result<S::Ok, S::Error> {
        // `Secret` has no `Serialize` on purpose; this is the one place the secrets
        // leave the process, in the body to the bank.
        let mut s = serializer.serialize_struct("WebhookRequest", 5)?;
        s.serialize_field("login", &self.login)?;
        s.serialize_field("tokenSecret", self.token_secret.expose_secret())?;
        s.serialize_field("signingSecret", self.signing_secret.expose_secret())?;
        s.serialize_field("tokenUrl", &self.token_url)?;
        s.serialize_field("hookUrl", &self.hook_url)?;
        s.end()
    }
}

endpoints! {
    /// The pure forms of the webhooks endpoints, gathered in [`calls`](crate::calls).
    pub(crate) mod webhooks_calls;
    #[cfg(feature = "tokio")]
    impl Client via send;
    impl blocking::Client via send;

    /// Creates or replaces the company's payment webhook.
    ///
    /// `POST /ext/v1/webhooks`.
    /// [Official docs](https://corp-api.monobank.ua/docs/#tag/webhooks/operation/save-webhook).
    ///
    /// The bank first calls your token endpoint (see [`WebhookSettings`]) and saves the
    /// settings only if it returns a token; otherwise the old settings stay. That
    /// check can take about 20 seconds.
    ///
    /// Sent once, never repeated by the SDK: it changes settings and the spec gives it
    /// no idempotency key. After a timeout or a 5xx the settings may have been saved;
    /// the spec says a repeat is safe, as it overwrites them, so you may call again.
    ///
    /// # Errors
    ///
    /// - [`Error::InvalidRequest`](crate::Error::InvalidRequest): the login, a secret
    ///   or a URL is empty or was not set, the two secrets are equal, or a URL is not an `https://` URL or has a
    ///   part the URL parser would correct or drop (a user name or password, a fragment,
    ///   a backslash, a space, a line break or another control character, a `%` without two
    ///   hex digits after it), or a host or path the parser would change (`127.1`, `..`,
    ///   look-alike characters; write a host name with `ß` in its `xn--` form); nothing was
    ///   sent.
    /// - [`Error::InsecureUrl`](crate::Error::InsecureUrl): a URL is plain `http://`
    ///   (to any host: the bank calls it, not this machine); nothing was sent.
    /// - [`Error::Api`](crate::Error::Api): 400 with one of these
    ///   [`code`](crate::ApiError::code)s ([`error_code`](crate::error_code)):
    ///   [`VALIDATION_ERROR`](crate::error_code::VALIDATION_ERROR),
    ///   [`BAD_REQUEST`](crate::error_code::BAD_REQUEST),
    ///   [`WEBHOOK_TOKEN_UNAUTHORIZED`](crate::error_code::WEBHOOK_TOKEN_UNAUTHORIZED)
    ///   (your endpoint answered 401 or 403),
    ///   [`WEBHOOK_TOKEN_INVALID_RESPONSE`](crate::error_code::WEBHOOK_TOKEN_INVALID_RESPONSE)
    ///   (2xx without `access_token`),
    ///   [`WEBHOOK_TOKEN_UNREACHABLE`](crate::error_code::WEBHOOK_TOKEN_UNREACHABLE)
    ///   (no answer in time, or another status); 403, 406, 500.
    /// - [`Error::Transport`](crate::Error::Transport),
    ///   [`Error::ResponseTooLarge`](crate::Error::ResponseTooLarge).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_business::webhooks::WebhookSettings;
    /// use monobank_business::{Secret, calls};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// // Read the secrets from your configuration, never from code.
    /// # let (token_secret, signing_secret) = ("token-secret", "signing-secret");
    /// let settings = WebhookSettings::new("monobusiness-client-id").token_secret(Secret::new(token_secret)).signing_secret(Secret::new(signing_secret)).token_url("https://api.company.example/webhooks/token").hook_url("https://api.company.example/webhooks/payments");
    /// // The async client: `client.save_webhook(&settings).await?;`.
    /// let call = calls::save_webhook(&settings)?;
    /// assert_eq!(call.request().path_and_query()?, "/ext/v1/webhooks");
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/ext/v1/webhooks")]
    #[doc(alias = "save-webhook")]
    pub fn save_webhook(&self, settings: &WebhookSettings) -> () {
        settings.check()?;
        let request = ApiRequest::post(WEBHOOKS).json(settings)?;
        empty(request)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(token: &str, signing: &str, url: &str) -> WebhookSettings {
        WebhookSettings::new("client-id")
            .token_secret(Secret::new(token))
            .signing_secret(Secret::new(signing))
            .token_url(url)
            .hook_url("https://api.company.example/webhooks/payments")
    }

    #[test]
    fn a_setting_that_was_not_set_is_named() {
        type Set = fn(WebhookSettings) -> WebhookSettings;
        let setters: [(&str, Set); 4] = [
            ("token secret", |s| s.token_secret(Secret::new("a"))),
            ("signing secret", |s| s.signing_secret(Secret::new("b"))),
            ("token URL", |s| {
                s.token_url("https://api.company.example/token")
            }),
            ("URL of the events", |s| {
                s.hook_url("https://api.company.example/hook")
            }),
        ];
        let all = |left_out: usize| {
            setters
                .iter()
                .enumerate()
                .filter(|(at, _)| *at != left_out)
                .fold(WebhookSettings::new("login"), |s, (_, (_, set))| set(s))
        };
        assert!(all(usize::MAX).check().is_ok());
        for (left_out, (words, _)) in setters.iter().enumerate() {
            let error = all(left_out).check().unwrap_err();
            assert!(matches!(error, Error::InvalidRequest(_)), "{error:?}");
            assert!(error.to_string().contains(words), "{words}: {error}");
        }
    }

    #[test]
    fn settings_are_checked() {
        let ok = "https://api.company.example/webhooks/token";
        assert!(settings("a", "b", ok).check().is_ok());
        assert!(settings("same", "same", ok).check().is_err());
        assert!(settings("", "b", ok).check().is_err());
        assert!(settings("a", " ", ok).check().is_err());
        assert!(settings("a", "b", "not a url").check().is_err());
        assert!(settings("a", "b", "ftp://example.com/x").check().is_err());
        assert!(matches!(
            settings("a", "b", "http://example.com/x").check(),
            Err(Error::InsecureUrl(_))
        ));
        assert!(matches!(
            settings("a", "b", "http://127.0.0.1:8080/token").check(),
            Err(Error::InsecureUrl(_))
        ));
    }

    #[test]
    fn a_url_without_two_slashes_is_refused_unquoted() {
        for url in [
            "http:/s3cret/x",
            "http:///s3cret/x",
            "http:s3cret/x",
            "https:/s3cret/v1",
            "https:///s3cret/v1",
            "https:s3cret/x",
            "https:\\s3cret\\x",
        ] {
            let error = settings("a", "b", url).check().unwrap_err();
            assert!(
                matches!(error, Error::InvalidRequest(_)),
                "{url}: {error:?}"
            );
            assert!(!format!("{error} {error:?}").contains("s3cret"), "{url}");
        }
        for url in [
            "HTTPS://Api.company.example/t",
            "https://api.company.example:8443/t",
            "https://[2001:db8::1]/t",
        ] {
            assert!(settings("a", "b", url).check().is_ok(), "{url}");
        }
    }

    #[test]
    fn a_url_the_parser_would_correct_is_refused_unquoted() {
        for url in [
            "https://ivan:pw@api.company.example/s3cret",
            "https://api.company.example/s3cret#part",
            "https://api.company.example\\s3cret",
            " https://api.company.example/s3cret",
            "https://api.company.example/s3cret ",
            "https://api.company.example/s3 cret",
            "https://api.company.example/s3\ncret",
        ] {
            for settings in [
                settings("a", "b", url),
                WebhookSettings::new("client-id")
                    .token_secret(Secret::new("a"))
                    .signing_secret(Secret::new("b"))
                    .token_url("https://api.company.example/token")
                    .hook_url(url),
            ] {
                let error = settings.check().unwrap_err();
                assert!(
                    matches!(error, Error::InvalidRequest(_)),
                    "{url:?}: {error:?}"
                );
                assert!(!format!("{error} {error:?}").contains("s3"), "{url:?}");
            }
        }
    }

    #[test]
    fn debug_hides_secrets_and_paths() {
        let debug = format!(
            "{:?}",
            settings(
                "token-s3cret",
                "sign-s3cret",
                "https://h.example/t0ken-path"
            )
        );
        for secret in ["token-s3cret", "sign-s3cret", "t0ken-path", "client-id"] {
            assert!(!debug.contains(secret), "{debug}");
        }
        assert!(debug.contains("https://h.example"), "{debug}");
    }

    #[test]
    fn body_has_the_spec_names() {
        let body = serde_json::to_value(settings("t", "s", "https://h.example/t")).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "login": "client-id",
                "tokenSecret": "t",
                "signingSecret": "s",
                "tokenUrl": "https://h.example/t",
                "hookUrl": "https://api.company.example/webhooks/payments",
            })
        );
    }
}
