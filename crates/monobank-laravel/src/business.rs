//! What the business webhook route needs from the app.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use monobank::Secret;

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
/// The provider registers an empty placeholder, which the app's registration replaces: put
/// it in `with_services`, a `#[singleton]` function, or a provider added after
/// `MonobankServiceProvider`.
///
/// The lookup runs on every delivery and is not async: keep it local and quick. With
/// several instances, every one has to know a token that any of them issued.
#[derive(Clone)]
pub struct BusinessWebhookTokens {
    lookup: Arc<dyn Fn() -> Vec<Secret> + Send + Sync>,
    /// The provider's placeholder, which stands until the app registers its own.
    unset: bool,
}

impl BusinessWebhookTokens {
    /// `active` returns every token that is still valid (an `Option<Secret>`, a
    /// `Vec<Secret>`); none refuses the delivery.
    pub fn new<T: IntoIterator<Item = Secret>>(
        active: impl Fn() -> T + Send + Sync + 'static,
    ) -> Self {
        Self {
            lookup: Arc::new(move || active().into_iter().collect()),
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

    pub(crate) fn active(&self) -> Vec<Secret> {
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
