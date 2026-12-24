//! What the business webhook route needs from the app.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use monobank::Secret;

type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// The `access_token`s your token endpoint has issued and that have not expired, which
/// the business webhook route accepts as `Authorization: Bearer ...`.
///
/// corp-api gets a token from the app's own endpoint (`tokenUrl` of `save_webhook`) and
/// sends it with every event, so only the app knows the tokens. Register the lookup, and
/// the provider builds the route's receiver from it and
/// `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET`:
///
/// ```no_run
/// use std::future::ready;
///
/// use laravel::Application;
/// use laravel::container::Container;
/// use monobank::Secret;
/// use monobank_laravel::{BusinessWebhookTokens, MonobankServiceProvider};
///
/// # fn main() {
/// Application::configure()
///     .with_providers(|providers| {
///         providers.add(MonobankServiceProvider);
///     })
///     .with_services(|app| {
///         app.singleton(|_: Container| {
///             ready(Ok(BusinessWebhookTokens::new(|| {
///                 // Every token that is still valid.
///                 std::env::var("WEBHOOK_ACCESS_TOKEN").ok().map(Secret::from)
///             })))
///         });
///     })
///     .create();
/// # }
/// ```
///
/// An app that sets `MONOBANK_BUSINESS_WEBHOOK_LOGIN` and
/// `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` needs none of this: the provider serves the
/// token endpoint itself and builds these tokens from it (see
/// [`webhook`](crate::webhook#the-token-endpoint)). Register your own for a token endpoint
/// of the app's own; it replaces the provider's (the endpoint's tokens, or an empty
/// placeholder without the variables): put it in `with_services`, a `#[singleton]`
/// function, or a provider added after `MonobankServiceProvider`.
///
/// The lookup runs on every delivery and is not async: keep it local and quick. With
/// several instances, every one has to know a token that any of them issued. No token,
/// or a lookup of [`try_new`](Self::try_new) that fails, answers 503, so the bank
/// delivers the event again; a token that is not among them answers 401, which it
/// does not.
#[derive(Clone)]
pub struct BusinessWebhookTokens {
    lookup: Arc<dyn Fn() -> Result<Vec<Secret>, BoxError> + Send + Sync>,
    /// The provider's placeholder, which stands until the app registers its own.
    unset: bool,
}

impl BusinessWebhookTokens {
    /// `active` returns every token that is still valid (an `Option<Secret>`, a
    /// `Vec<Secret>`); none answers 503. For a lookup that can fail, use
    /// [`try_new`](Self::try_new).
    pub fn new<T: IntoIterator<Item = Secret>>(
        active: impl Fn() -> T + Send + Sync + 'static,
    ) -> Self {
        Self::try_new(move || Ok::<_, std::convert::Infallible>(active()))
    }

    /// As [`new`](Self::new), for a lookup that can fail (a database, a cache): its
    /// error answers 503, so the bank delivers the event again. Laravel logs the 503
    /// without the error itself (it may name the store's host or credentials); the
    /// error reaches only the `on_rejected` hook of a `Receiver` the app registers
    /// itself.
    pub fn try_new<T, E>(active: impl Fn() -> Result<T, E> + Send + Sync + 'static) -> Self
    where
        T: IntoIterator<Item = Secret>,
        E: Into<BoxError>,
    {
        Self {
            lookup: Arc::new(move || {
                active()
                    .map(|tokens| tokens.into_iter().collect())
                    .map_err(Into::into)
            }),
            unset: false,
        }
    }

    pub(crate) fn unset() -> Self {
        Self {
            unset: true,
            ..Self::new(|| None)
        }
    }

    pub(crate) const fn is_unset(&self) -> bool {
        self.unset
    }

    pub(crate) fn active(&self) -> Result<Vec<Secret>, BoxError> {
        (self.lookup)()
    }
}

/// No token reaches the log.
impl fmt::Debug for BusinessWebhookTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BusinessWebhookTokens")
            .finish_non_exhaustive()
    }
}

/// Whether the corp-api route of [`webhooks`](crate::webhooks) is off, decided when the
/// app boots: it is, in an app with neither a signing secret nor tokens.
#[derive(Debug, Default)]
pub(crate) struct BusinessRouteOff(AtomicBool);

impl BusinessRouteOff {
    pub(crate) fn set(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub(crate) fn get(&self) -> bool {
        // Relaxed: the flag publishes no other data.
        self.0.load(Ordering::Relaxed)
    }
}

/// Whether the provider's `TokenEndpoint` found no credentials in the config, set when
/// it is first asked for. An app's own `TokenEndpoint` never sets it, so its failure is
/// reported, not taken for "not set up".
#[derive(Debug, Default)]
pub(crate) struct TokenEndpointUnset(AtomicBool);

impl TokenEndpointUnset {
    pub(crate) fn set(&self) {
        // Relaxed: the flag publishes no other data; the boot check reads it after the
        // factory that set it has returned.
        self.0.store(true, Ordering::Relaxed);
    }

    pub(crate) fn get(&self) -> bool {
        // Relaxed: the flag publishes no other data.
        self.0.load(Ordering::Relaxed)
    }
}
