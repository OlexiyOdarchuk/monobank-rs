//! The service provider.

use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

use crate::config::MonobankConfig;
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment"
))]
use crate::config::usable;
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment"
))]
use std::future::ready;

/// The HTTP status of every [`monobank::Error`] that reaches a handler's `?`: the bank, or
/// the way to it, failed, so the app answers as a gateway would. Every variant gets it,
/// including the SDK's own refusals before sending (`Error::InvalidRequest`), which are
/// the app's mistakes rather than the bank's; match the error in the handler to answer
/// those differently. The app sets another status in `with_errors`, which runs after
/// every provider.
pub const BANK_ERROR_STATUS: u16 = 502;

/// Adds monobank to a Laravel for Rust app: the [`MonobankConfig`] section read from
/// `MONOBANK_*` variables, a client singleton for each API whose variables are all set,
/// a status for [`monobank::Error`], and startup checks.
///
/// ```no_run
/// use laravel::Application;
///
/// fn main() -> std::process::ExitCode {
///     Application::configure()
///         .with_providers(|providers| {
///             providers.add(monobank_laravel::MonobankServiceProvider);
///         })
///         .run()
/// }
/// ```
///
/// What it registers, by feature (each API is a feature of this crate, `personal` is on
/// by default):
///
/// | Feature | Singleton | When |
/// |---|---|---|
/// | `personal` | `monobank::personal::Client` | `MONOBANK_PERSONAL_TOKEN` is set |
/// | `acquiring` | `monobank::acquiring::Client` | `MONOBANK_ACQUIRING_TOKEN` is set |
/// | `business` | `monobank::business::Client` | `MONOBANK_BUSINESS_TOKEN` is set |
/// | `installment` | `monobank::installment::Client` (production) | `MONOBANK_INSTALLMENT_STORE_ID` and `MONOBANK_INSTALLMENT_SECRET` are set |
///
/// A handler takes a client as `Inject<monobank::personal::Client>`. A client that is
/// not registered fails the request that injects it with Laravel's 500, not the app's
/// start: the app may use some APIs only in some environments. The app replaces any of
/// them with its own `app.singleton` in `with_services` (another environment, a test
/// server).
///
/// The app does not start (its `boot` fails, with no call to the bank) when a variable of
/// a compiled-in API is set but blank, only one of the installment pair is set, or
/// `MONOBANK_ACQUIRING_TOKEN` equals `MONOBANK_PERSONAL_TOKEN`. The message names the
/// variable and never its value. A variable set while its API's feature is off is not an
/// error: the boot logs a warning that names the variable and the feature.
#[derive(Debug, Clone, Copy, Default)]
pub struct MonobankServiceProvider;

impl ServiceProvider for MonobankServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.errors().status::<monobank::Error>(BANK_ERROR_STATUS);

        #[cfg(any(
            feature = "personal",
            feature = "acquiring",
            feature = "business",
            feature = "installment"
        ))]
        if let Some(config) = app.config().get::<MonobankConfig>().cloned() {
            register_clients(app, &config);
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        let Some(config) = app.config().get::<MonobankConfig>() else {
            return Ok(());
        };
        // Not an error: one `.env` may serve builds with different features.
        for (variable, feature) in config.unused() {
            tracing::warn!(
                variable,
                feature,
                "{variable} is set, but monobank-laravel is built without its `{feature}` \
                 feature, so no client uses it"
            );
        }
        config.check().map_err(laravel::Error::msg)
    }
}

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment"
))]
fn register_clients(app: &mut Registrar, config: &MonobankConfig) {
    // The config is final before `register`, so the values are copied into the
    // factories now and a factory has no lookup that could fail.
    #[cfg(feature = "personal")]
    if let Some(token) = usable_secret(config.personal_token.as_ref()) {
        app.singleton(move |_: Container| {
            ready(Ok(monobank::personal::Client::new(token.clone())))
        });
    }

    #[cfg(feature = "acquiring")]
    if let Some(token) = usable_secret(config.acquiring_token.as_ref()) {
        app.singleton(move |_: Container| {
            ready(Ok(monobank::acquiring::Client::new(token.clone())))
        });
    }

    #[cfg(feature = "business")]
    if let Some(token) = usable_secret(config.business_token.as_ref()) {
        app.singleton(move |_: Container| {
            ready(Ok(monobank::business::Client::new(token.clone())))
        });
    }

    #[cfg(feature = "installment")]
    if let (Some(store_id), Some(secret)) = (
        config
            .installment_store_id
            .clone()
            .filter(|id| usable(Some(id))),
        usable_secret(config.installment_secret.as_ref()),
    ) {
        app.singleton(move |_: Container| {
            ready(Ok(monobank::installment::Client::new(
                store_id.clone(),
                secret.clone(),
            )))
        });
    }
}

/// The secret, when it is more than spaces.
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment"
))]
fn usable_secret(secret: Option<&monobank::Secret>) -> Option<monobank::Secret> {
    secret
        .filter(|secret| usable(Some(secret.expose_secret())))
        .cloned()
}
