//! Putting the relay in front of the program that has the account's webhook now:
//! [`Relay::adopt_existing`] and [`Relay::bank_webhook_points_here`].

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use monobank_core::{Error, StatusCode};

use super::super::address::same_url;
use super::super::{Registration, Relay, TargetOwner};
use super::Api;
use super::keys::KeyError;
use super::targets::TargetError;
use crate::client::Client;

/// The bank's answer to a call about its webhook, or that there was none: the status and
/// the error code only. Nothing that may quote the webhook's URL, such as the bank's
/// text, is kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct BankAnswer {
    /// The HTTP status; `None` when no answer came (a network error, a timeout).
    pub status: Option<StatusCode>,
    /// The bank's `errCode` (or `errorCode`), when it has the form of a code.
    pub code: Option<String>,
    /// No answer came within the client's timeout.
    pub timed_out: bool,
}

impl BankAnswer {
    fn of(error: &Error) -> Self {
        match error {
            Error::Api(error) => Self {
                status: Some(error.status()),
                code: error
                    .code()
                    .filter(|code| is_error_code(code))
                    .map(str::to_owned),
                timed_out: false,
            },
            Error::Transport(error) => Self {
                status: None,
                code: None,
                timed_out: error.is_timeout(),
            },
            _ => Self {
                status: None,
                code: None,
                timed_out: false,
            },
        }
    }

    /// Whether the bank said for sure that it did not change its webhook: a `4xx` other
    /// than `408` and `429`. After anything else (those two, a `5xx`, no answer) it may
    /// have.
    fn refused(&self) -> bool {
        self.status.is_some_and(|status| {
            status.is_client_error()
                && status != StatusCode::REQUEST_TIMEOUT
                && status != StatusCode::TOO_MANY_REQUESTS
        })
    }
}

impl fmt::Display for BankAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.status, &self.code) {
            (Some(status), Some(code)) => {
                write!(f, "the bank answered HTTP {} {code}", status.as_u16())
            }
            (Some(status), None) => write!(f, "the bank answered HTTP {}", status.as_u16()),
            (None, _) if self.timed_out => f.write_str("the bank did not answer in time"),
            (None, _) => f.write_str("the call failed"),
        }
    }
}

/// Whether `text` has the form of an error code rather than of a text or a URL.
fn is_error_code(text: &str) -> bool {
    text.len() <= 64
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// Why [`Relay::adopt_existing`] or [`Relay::bank_webhook_points_here`] failed. No
/// error holds the webhook's URL.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AdoptError {
    /// The receiver was built without
    /// [`relay_api`](crate::webhook::ReceiverBuilder::relay_api).
    #[error("the relay's HTTP API is not configured (ReceiverBuilder::relay_api)")]
    NoApi,
    /// [`Relay::shutdown`] has been called: nothing is added or removed.
    #[error("the relay is shutting down")]
    ShuttingDown,
    /// The bank's client-info could not be read.
    #[error("the bank's webhook could not be read: {0}")]
    Read(BankAnswer),
    /// The bank's webhook could not be added as a target: `code` is the protocol's
    /// `errCode`, as the HTTP API would answer it (`TARGET_ADDRESS_FORBIDDEN`,
    /// `TARGET_CHECK_FAILED`, `RATE_LIMITED`, `TOO_MANY_TARGETS`, `INTERNAL_ERROR`).
    #[error("the bank's webhook could not be added as a target ({code}): {text}")]
    Target {
        /// The protocol's `errCode`.
        code: &'static str,
        /// What is wrong, never the URL.
        text: Cow<'static, str>,
    },
    /// The bank refused the relay's ingress as its webhook (a `4xx` other than `408`
    /// and `429`). The target added for the old webhook was removed again, or put back
    /// as it was; `undo` is set when that could not be saved.
    #[error("the bank refused the relay's webhook: {answer}")]
    Refused {
        /// The bank's answer.
        answer: BankAnswer,
        /// Why the target could not be removed again, if it could not.
        #[source]
        undo: Option<KeyError>,
    },
    /// The call to set the bank's webhook was not sent (an `http` ingress the client does
    /// not send to, for example), so the bank has its old webhook: the target added for
    /// it was removed again, or put back as it was; `undo` is set when that could not be
    /// saved.
    #[error("the bank's webhook was not set: {why}")]
    NotSent {
        /// What stopped the call, never the URL.
        why: &'static str,
        /// Why the target could not be removed again, if it could not.
        #[source]
        undo: Option<KeyError>,
    },
    /// Setting the bank's webhook failed in a way that leaves it unknown whether the
    /// bank has the new one: a timeout, `408`, `429`, a `5xx`. The target stays, so the
    /// old URL is not lost: call [`Relay::adopt_existing`] again.
    #[error("setting the bank's webhook: the result is unknown, call adopt_existing again: {0}")]
    Unknown(BankAnswer),
}

impl AdoptError {
    /// Whether it is unknown if the bank has the relay's webhook now
    /// ([`Unknown`](Self::Unknown)): call [`Relay::adopt_existing`] again, which finds
    /// out and does what is left.
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown(_))
    }

    fn of_target(error: TargetError) -> Self {
        match error {
            TargetError::Key(KeyError::ShuttingDown) => Self::ShuttingDown,
            TargetError::Key(error) => Self::Target {
                code: error.code(),
                text: Cow::Owned(error.to_string()),
            },
            TargetError::Refused(refusal) => Self::Target {
                code: refusal.code,
                text: refusal.text,
            },
            TargetError::ValidateFirst => Self::Target {
                code: "TARGET_CHECK_FAILED",
                text: Cow::Borrowed("the target did not answer a GET with 200 within 5 seconds"),
            },
        }
    }
}

impl Api {
    /// The webhook the bank has, and whether it is the relay's ingress.
    async fn bank_webhook(&self, client: &Client) -> Result<(String, bool), AdoptError> {
        let info = client
            .client_info()
            .await
            .map_err(|error| AdoptError::Read(BankAnswer::of(&error)))?;
        let hook = info.web_hook_url.unwrap_or_default();
        let here = !hook.is_empty() && same_url(&self.keys.rules.ingress, &hook);
        Ok((hook, here))
    }
}

impl Relay {
    /// Whether the bank sends events to the relay's ingress
    /// ([`RelayApi::new`](super::RelayApi::new)), for an occasional check: a program
    /// that sets its own webhook at the bank again takes it from the relay, which then
    /// gets no events. Calls `GET /personal/client-info` with `client`, the account's;
    /// the bank allows one read a minute.
    ///
    /// # Errors
    ///
    /// [`AdoptError::NoApi`] without `relay_api`; [`AdoptError::Read`] when client-info
    /// could not be read.
    pub async fn bank_webhook_points_here(&self, client: &Client) -> Result<bool, AdoptError> {
        let api = self.api.as_ref().ok_or(AdoptError::NoApi)?;
        api.bank_webhook(client).await.map(|(_, here)| here)
    }

    /// Puts the relay in front of the program that has the account's webhook now. It
    /// reads the webhook from the bank (`GET /personal/client-info` with `client`, the
    /// account's own, talking to the bank itself), sends it a `GET`, which must be
    /// answered with `200`, adds it as a target with the owner
    /// [`Adopted`](TargetOwner::Adopted) and an empty filter, and sets the bank's
    /// webhook to the relay's ingress (`POST /personal/webhook`), which must be served
    /// already: the bank sends it a `GET` too. It does nothing when the bank's webhook
    /// is the relay's already.
    ///
    /// The old webhook must pass the address rules of targets registered over HTTP;
    /// [`allow_private_targets`](super::RelayApi::allow_private_targets) does not apply
    /// to it. As any target, it gets only the events of accounts the relay passes on.
    ///
    /// When the bank refuses the new webhook (a `4xx` but `408` and `429`), or the call
    /// is not sent at all ([`AdoptError::NotSent`]), the target is removed again, or put
    /// back as it was if the relay had it, also when the caller stops waiting. After any
    /// other failure, such as a timeout or a `5xx`, the bank may have the new webhook
    /// already: the target stays, so the old URL is not lost, and the error
    /// [`is_unknown`](AdoptError::is_unknown). Then, and when the process stopped
    /// halfway, call it again: it finds out what the bank has, and does what is left. To
    /// give the adoption up instead, delete the target whose owner is `"adopted"` by its
    /// id.
    ///
    /// Set [`state_file`](super::RelayApi::state_file): without it a restart after the
    /// bank switched loses the old webhook's URL. Calls run one after another.
    ///
    /// ```no_run
    /// use monobank_personal::Client;
    /// use monobank_personal::webhook::Receiver;
    /// use monobank_personal::webhook::relay::{RelayApi, Source};
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let owner = Client::new(std::env::var("MONO_TOKEN")?);
    /// let receiver = Receiver::builder()
    ///     .source(Source::Bank(owner.clone()))
    ///     .relay_api(
    ///         RelayApi::new("https://relay.example/mono/hook")
    ///             .state_file("/var/lib/relay/state.json"),
    ///     )
    ///     .build()?;
    /// // Once the ingress is served:
    /// loop {
    ///     match receiver.relay().adopt_existing(&owner).await {
    ///         Err(error) if error.is_unknown() => continue,
    ///         done => break done?,
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`AdoptError::NoApi`] without `relay_api`; [`AdoptError::ShuttingDown`] after
    /// [`shutdown`](Self::shutdown); [`AdoptError::Read`] when the bank's webhook could
    /// not be read; [`AdoptError::Target`] when it could not be added as a target;
    /// [`AdoptError::Refused`], [`AdoptError::NotSent`] and [`AdoptError::Unknown`] as
    /// above.
    pub async fn adopt_existing(&self, client: &Client) -> Result<(), AdoptError> {
        let api = self.api.as_ref().ok_or(AdoptError::NoApi)?;
        if self.is_shutting_down() {
            return Err(AdoptError::ShuttingDown);
        }
        // The bank has one webhook: another call reads it once this one has set it, or
        // undone its target.
        let _one_at_a_time = api.adopting.lock().await;
        let (old, here) = api.bank_webhook(client).await?;
        if here {
            return Ok(());
        }
        let added = if old.is_empty() {
            None
        } else {
            Some(
                api.add_target(TargetOwner::Adopted, &old, false, None)
                    .await
                    .map_err(AdoptError::of_target)?,
            )
        };
        let Err(error) = client.set_webhook(&api.keys.rules.ingress).await else {
            return Ok(());
        };
        // Nothing was sent: the bank has its old webhook for sure. This holds because
        // `authorize` runs on every attempt and a static `TokenAuth` fails on the first
        // or never, `Error::RateLimiter` comes only from the first attempt (a limiter that
        // fails before a repeat gives the failure before it instead), and
        // `set_webhook` (a POST) is never retried after it was sent. A custom
        // `Authorizer` that fails only on a retry would break it.
        if let Some(why) = not_sent(&error) {
            let undo = undo(api, added).await;
            return Err(AdoptError::NotSent { why, undo });
        }
        let answer = BankAnswer::of(&error);
        if !answer.refused() {
            return Err(AdoptError::Unknown(answer));
        }
        let undo = undo(api, added).await;
        Err(AdoptError::Refused { answer, undo })
    }
}

/// Why a call was not sent at all, for the errors that say so.
fn not_sent(error: &Error) -> Option<&'static str> {
    match error {
        Error::InvalidRequest(_) => Some("the request was refused before it was sent"),
        Error::InsecureUrl(_) => {
            Some("the ingress URL is plain http, which the bank does not take")
        }
        Error::RateLimiter(_) => Some("the client's rate limiter failed"),
        _ => None,
    }
}

/// Removes the target `adopt_existing` added, or puts the one adopted before back as it
/// was, unless somebody changed it since. On a task of its own (`change_targets`), so a
/// caller that stops waiting does not stop it.
async fn undo(api: &Api, added: Option<(Registration, Option<Registration>)>) -> Option<KeyError> {
    let (added, before) = added?;
    api.keys
        .change_targets(move |_, _, mut targets| {
            if let Some(i) = targets.iter().position(|registration| {
                Arc::ptr_eq(&registration.target, &added.target)
                    && registration.revision == added.revision
            }) {
                match before {
                    Some(before) => {
                        if let Some(slot) = targets.get_mut(i) {
                            *slot = before;
                        }
                    }
                    None => {
                        targets.remove(i);
                    }
                }
            }
            Ok((targets, ()))
        })
        .await
        .err()
        .map(|error| match error {
            TargetError::Key(error) => error,
            // The edit above refuses nothing.
            TargetError::Refused(_) | TargetError::ValidateFirst => {
                KeyError::State(std::io::Error::other("the target could not be removed"))
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(status: Option<u16>) -> BankAnswer {
        BankAnswer {
            status: status.map(|code| StatusCode::from_u16(code).unwrap_or(StatusCode::OK)),
            code: None,
            timed_out: false,
        }
    }

    #[test]
    fn only_a_4xx_but_408_and_429_says_the_bank_kept_its_webhook() {
        for status in [400, 401, 403, 404, 409, 422, 499] {
            assert!(answer(Some(status)).refused(), "{status}");
        }
        for status in [
            Some(408),
            Some(429),
            Some(500),
            Some(502),
            Some(503),
            Some(302),
            None,
        ] {
            assert!(!answer(status).refused(), "{status:?}");
        }
    }

    #[test]
    fn errors_of_calls_never_sent_are_named() {
        assert!(not_sent(&Error::InsecureUrl("http://relay.example".into())).is_some());
        assert!(
            not_sent(&Error::InsecureUrl("http://secret.example".into()))
                .is_some_and(|why| !why.contains("secret")),
            "no URL in the text"
        );
    }
}
