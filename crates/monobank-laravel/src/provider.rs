//! The service provider.

use laravel::config::app::Environment;
use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment",
    feature = "corporate",
    feature = "openbanking"
))]
use crate::config::usable;
use crate::config::{MonobankConfig, Unreadable, check_unreadable, unreadable_variables};
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment",
    feature = "corporate",
    feature = "openbanking"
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
/// What it registers, by feature (each API is a feature of this crate, none on by
/// default):
///
/// | Feature | Singleton | When |
/// |---|---|---|
/// | `personal` | `monobank::personal::Client` | `MONOBANK_PERSONAL_TOKEN` is set |
/// | `personal` | `monobank::personal::PublicClient` | always: it needs no token |
/// | `acquiring` | `monobank::acquiring::Client` | `MONOBANK_ACQUIRING_TOKEN` is set |
/// | `acquiring` | `monobank::acquiring::Client` built with `Mode::Test` | `MONOBANK_ACQUIRING_TEST_TOKEN` is set |
/// | `business` | `monobank::business::Client` | `MONOBANK_BUSINESS_TOKEN` is set |
/// | `business` | `monobank::business::webhook::TokenEndpoint` | `MONOBANK_BUSINESS_WEBHOOK_LOGIN` and `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` are set (the `..._PREVIOUS_...` pair is optional) |
/// | `business` | `monobank::business::webhook::Receiver` | `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` is set (the `..._PREVIOUS_SIGNING_SECRET` is optional), and the tokens come from that `TokenEndpoint` or from the app's `BusinessWebhookTokens` |
/// | `installment` | `monobank::installment::Client` (production) | `MONOBANK_INSTALLMENT_STORE_ID` and `MONOBANK_INSTALLMENT_SECRET` are set |
/// | `corporate` | `monobank::corporate::Client` | `MONOBANK_CORPORATE_KEY_FILE` is set |
/// | `openbanking` | `monobank::openbanking::Client` | `MONOBANK_OPENBANKING_CERT_FILE` and `MONOBANK_OPENBANKING_KEY_FILE` are set (`MONOBANK_OPENBANKING_ENVIRONMENT`, `production` or `stage`, and `MONOBANK_OPENBANKING_ROOT_CERT_FILE` are optional) |
///
/// The corporate key and the Open Banking certificate and key are files: the variables
/// hold paths. The boot reads them (no call to the bank), so a file that is missing,
/// unreadable or not a usable key or certificate stops the start, with a message that
/// names the variable and the path and never the file's content.
///
/// The two acquiring variables give the same type, `monobank::acquiring::Client`; the
/// test one declares `monobank::acquiring::Mode::Test`, so the client
/// refuses the calls that go wrong on a test token (split payments, receipts). The webhook
/// receiver works with either: the bank's webhook key is the same for both.
///
/// `monobank::personal::PublicClient` serves exchange rates (and the bank's key), so a
/// handler can take it as `Inject<monobank::personal::PublicClient>`, and the personal
/// webhook receiver fetches the bank's key with it. Jars are `monobank::personal::jar::JarClient`,
/// which the provider does not register. An app that registers its own `PublicClient` in
/// `with_services` (or in a provider added after this one) changes both: the key that
/// checks the events then comes through that client, so point it only at the bank or a
/// proxy you trust. A rate limiter on this client also delays the webhook key: give rates
/// their own client if you limit them.
///
/// A handler takes a client as `Inject<monobank::personal::Client>`. A client that is
/// not registered fails the request that injects it with Laravel's 500, not the app's
/// start: the app may use some APIs only in some environments. The app replaces any of
/// them with its own `app.singleton` in `with_services` (another environment, a test
/// server).
///
/// The webhook receivers remember processed events in the app's default cache store with a
/// `CacheDeduper` when that store is shared (any but `memory` and `discard`), and in the
/// process's memory otherwise; see [`webhook`](crate::webhook#redeliveries).
///
/// `MONOBANK_USER_AGENT` (optional, for example `shop/2.0`) names the app before the SDK in
/// the `User-Agent` of every client above, the `PublicClient` that fetches the webhook key
/// included. It goes to the bank, so no secrets or personal data. A client the app
/// registers itself is not changed: give it its own `user_agent`.
///
/// The app does not start (its `boot` fails, with no call to the bank) when a `MONOBANK_*`
/// variable of the process is not valid UTF-8 (not looked at under `APP_ENV=testing`; only
/// a warning when the app's `Env` does not look like the process's, as with `replace_env`
/// or a process variable overridden with no value), when
/// `MONOBANK_USER_AGENT` holds anything but printable ASCII and spaces or only spaces, a
/// variable of a compiled-in API is set but blank, only one of the installment pair is set,
/// `MONOBANK_ACQUIRING_TOKEN` equals `MONOBANK_PERSONAL_TOKEN`, both
/// `MONOBANK_ACQUIRING_TOKEN` and `MONOBANK_ACQUIRING_TEST_TOKEN` are set, the Open Banking
/// certificate or its key is set without the other, `MONOBANK_OPENBANKING_ENVIRONMENT` is
/// neither `production` nor `stage`, a pair of the business token endpoint's credentials
/// is half set (or the previous pair is set without the current one), the previous signing
/// secret of the business webhook is set without the current one or equals it, a token
/// secret is shorter than 32 bytes, or a webhook path secret is set but not at least 32
/// characters of `A-Z a-z 0-9 - _` (or is missing while its route is mounted; see
/// [`webhook`](crate::webhook#the-path-secret)). The message names the variable and never
/// its value. A variable set while its API's feature is off is not an error (unless it is
/// not valid UTF-8): the boot logs
/// a warning that names the variable and the feature. So does
/// `MONOBANK_ACQUIRING_TEST_TOKEN` set while `APP_ENV` is `production` (the default): the
/// app starts, because the variable may be there on purpose (a staging copy that kept the
/// name), but invoices made with a test token take no money.
#[derive(Debug, Clone, Copy, Default)]
pub struct MonobankServiceProvider;

impl ServiceProvider for MonobankServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
        // Looked at here, the only place that has the `Env`; refused in `boot`.
        let process: Vec<_> = std::env::vars_os().collect();
        config.set(unreadable_variables(env, &process));
    }

    fn register(&self, app: &mut Registrar) {
        app.errors().status::<monobank::Error>(BANK_ERROR_STATUS);

        #[cfg(any(
            feature = "personal",
            feature = "acquiring",
            feature = "business",
            feature = "installment",
            feature = "corporate",
            feature = "openbanking"
        ))]
        if let Some(config) = app.config().get::<MonobankConfig>().cloned() {
            register_clients(app, &config);
        }
        #[cfg(any(feature = "personal", feature = "acquiring", feature = "installment"))]
        register_receivers(app);
        #[cfg(feature = "business")]
        register_business_token_endpoint(app);
        #[cfg(feature = "business")]
        register_business_receiver(app);
        #[cfg(any(feature = "personal", feature = "acquiring"))]
        register_path_secrets(app);
        // Added by name, not found by `app.discover`: discovery rests on linker sections,
        // and a linker may drop the object file of a command nothing refers to.
        #[cfg(feature = "personal")]
        app.commands().add::<crate::command::WebhookCommand>();
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        // First: such a variable would otherwise be reported as unset. Not under test
        // (`for_testing` reads the process too), where the machine's variables must not
        // fail the app.
        if app.config().app.env != Environment::Testing
            && let Some(found) = app.config().get::<Unreadable>()
        {
            if found.reads_process {
                check_unreadable(&found.names).map_err(laravel::Error::msg)?;
            } else if !found.names.is_empty() {
                let variables = found.names.join(", ");
                tracing::warn!(
                    variables,
                    "not valid UTF-8, so not read: {variables}. The start goes on because \
                     the app's environment does not look like the process's (`replace_env`, \
                     or a process variable overridden with no value)"
                );
            }
        }
        if let Some(config) = app.config().get::<MonobankConfig>() {
            // Not an error: one `.env` may serve builds with different features.
            for (variable, feature) in config.unused() {
                tracing::warn!(
                    variable,
                    feature,
                    "{variable} is set, but monobank-laravel is built without its \
                     `{feature}` feature, so nothing uses it"
                );
            }
            config.check().map_err(laravel::Error::msg)?;
            if config.test_token_in_production(app.config().app.env.is_production()) {
                tracing::warn!(
                    variable = crate::config::ACQUIRING_TEST_TOKEN,
                    "MONOBANK_ACQUIRING_TEST_TOKEN is set while APP_ENV is production: \
                     invoices made with a test token take no money. Use \
                     MONOBANK_ACQUIRING_TOKEN with the merchant token of the business \
                     cabinet, or set APP_ENV to another environment"
                );
            }
            check_files(app, config).await?;
        }
        check_webhooks(app).await
    }
}

// The API builders have the same setters but no common trait. Capture the
// optional application name once, alongside each factory's own credentials.
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment"
))]
macro_rules! client_factory {
    ($agent:expr, $builder:expr) => {{
        let agent = $agent;
        move |_: Container| {
            let mut builder = $builder;
            if let Some(name) = &agent {
                builder = builder.user_agent(name);
            }
            ready(builder.build().map_err(laravel::Error::from))
        }
    }};
}

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment",
    feature = "corporate",
    feature = "openbanking"
))]
fn register_clients(app: &mut Registrar, config: &MonobankConfig) {
    // The config is final before `register`, so the values are copied into the
    // factories now and a factory has no lookup that could fail.
    #[cfg(feature = "personal")]
    if let Some(token) = usable_secret(config.personal_token.as_ref()) {
        app.singleton(client_factory!(
            config.user_agent.clone(),
            monobank::personal::Client::builder(token.clone())
        ));
    }

    // At most one of the two is registered. If both are set the boot fails, and the
    // production one wins until then, so a client in test mode is never the one that
    // happens to be there.
    #[cfg(feature = "acquiring")]
    if let Some(token) = usable_secret(config.acquiring_token.as_ref()) {
        app.singleton(client_factory!(
            config.user_agent.clone(),
            monobank::acquiring::Client::builder(token.clone())
        ));
    } else if let Some(token) = usable_secret(config.acquiring_test_token.as_ref()) {
        app.singleton(client_factory!(
            config.user_agent.clone(),
            monobank::acquiring::Client::builder(token.clone())
                .mode(monobank::acquiring::Mode::Test)
        ));
    }

    #[cfg(feature = "business")]
    if let Some(token) = usable_secret(config.business_token.as_ref()) {
        app.singleton(client_factory!(
            config.user_agent.clone(),
            monobank::business::Client::builder(token.clone())
        ));
    }

    // The files are read when the client is first asked for, which the boot does for
    // each one that is set, so a wrong file stops the start (`check_files`). A relative
    // path is relative to the app's base path, as laravel-rust reads its own files, and
    // not to the directory the process happens to run in; an absolute one stays as it is.
    #[cfg(any(feature = "corporate", feature = "openbanking"))]
    let base = app.config().app.base_path.clone();
    #[cfg(feature = "corporate")]
    if let Some(path) = config
        .corporate_key_file
        .as_deref()
        .filter(|path| usable(Some(path)))
        .map(|path| base.join(path))
    {
        let agent = config.user_agent.clone();
        app.singleton(move |_: Container| {
            ready(
                crate::files::corporate_client(&path, agent.as_deref())
                    .map_err(laravel::Error::msg),
            )
        });
    }

    #[cfg(feature = "openbanking")]
    if let (Some(cert), Some(key)) = (
        config
            .openbanking_cert_file
            .as_deref()
            .filter(|path| usable(Some(path)))
            .map(|path| base.join(path)),
        config
            .openbanking_key_file
            .as_deref()
            .filter(|path| usable(Some(path)))
            .map(|path| base.join(path)),
    ) {
        let files = crate::files::OpenBankingFiles {
            cert,
            key,
            environment: config.openbanking_environment.clone(),
            root: config
                .openbanking_root_cert_file
                .as_deref()
                .filter(|path| usable(Some(path)))
                .map(|path| base.join(path)),
        };
        let agent = config.user_agent.clone();
        app.singleton(move |_: Container| {
            ready(
                crate::files::openbanking_client(&files, agent.as_deref())
                    .map_err(laravel::Error::msg),
            )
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
        app.singleton(client_factory!(
            config.user_agent.clone(),
            monobank::installment::Client::builder(store_id.clone(), secret.clone())
        ));
    }
}

/// Resolves each client that is made from files. Resolving runs its factory, which reads
/// the files, and the container keeps the client, so the files are read once. A file that
/// is missing or not a usable key or certificate then stops the start.
///
/// A client of the same type that the app registers in `with_services` replaces ours:
/// the app's factory is the one that runs, our files are not read, and a wrong path in
/// `.env` goes unnoticed. That is the app's choice, as the variable is unused then.
#[cfg_attr(
    not(any(feature = "corporate", feature = "openbanking")),
    expect(clippy::unused_async, reason = "awaits only with these APIs")
)]
async fn check_files(app: &Container, config: &MonobankConfig) -> laravel::Result<()> {
    #[cfg(feature = "corporate")]
    if usable(config.corporate_key_file.as_deref()) {
        app.resolve::<monobank::corporate::Client>().await?;
    }
    #[cfg(feature = "openbanking")]
    if usable(config.openbanking_cert_file.as_deref())
        && usable(config.openbanking_key_file.as_deref())
    {
        app.resolve::<monobank::openbanking::Client>().await?;
    }
    let _ = (app, config);
    Ok(())
}

/// The receivers, whenever their feature is on. Acquiring and installment build theirs
/// from the client the container holds when it is first asked for, so a client the app
/// registers itself in `with_services`, with or without the variables, serves the
/// routes too. Each takes the deduper on the app's cache when instances share that.
#[cfg(any(feature = "personal", feature = "acquiring", feature = "installment"))]
fn register_receivers(app: &mut Registrar) {
    // Needs no token: the bank's key comes from its public `/bank/sync`. The client that
    // fetches it is the container's (#186), so an app that registers its own
    // `PublicClient` in `with_services` (a proxy, another base URL, a fake bank in a
    // test) changes the key client of this receiver too: the later registration wins.
    #[cfg(feature = "personal")]
    {
        let agent = app
            .config()
            .get::<MonobankConfig>()
            .and_then(|config| config.user_agent.clone());
        app.singleton(client_factory!(
            agent,
            monobank::personal::PublicClient::builder()
        ));
    }
    #[cfg(feature = "personal")]
    app.singleton(|app: Container| async move {
        let key_client = app.resolve::<monobank::personal::PublicClient>().await?;
        let mut receiver = monobank::personal::webhook::Receiver::builder()
            .key_client(monobank::personal::PublicClient::clone(&key_client));
        if let Some(deduper) = shared_deduper(&app).await? {
            receiver = receiver.deduper(deduper);
        }
        Ok(receiver.build()?)
    });

    #[cfg(feature = "acquiring")]
    app.singleton(|app: Container| async move {
        let client = app.resolve::<monobank::acquiring::Client>().await?;
        let mut receiver = monobank::acquiring::webhook::Receiver::builder(
            monobank::acquiring::Client::clone(&client),
        );
        if let Some(deduper) = shared_deduper(&app).await? {
            receiver = receiver.deduper(deduper);
        }
        Ok(receiver.build()?)
    });

    #[cfg(feature = "installment")]
    app.singleton(|app: Container| async move {
        let client = app.resolve::<monobank::installment::Client>().await?;
        let mut receiver =
            crate::InstallmentReceiver::builder(monobank::installment::Client::clone(&client));
        if let Some(deduper) = shared_deduper(&app).await? {
            receiver = receiver.deduper(deduper);
        }
        Ok(receiver.build()?)
    });
}

/// The token endpoint of the business webhook, from the credentials in the config. An
/// app's own `TokenEndpoint` (another hook, more pairs) replaces it and serves the token
/// route and the receiver's tokens alike.
#[cfg(feature = "business")]
fn register_business_token_endpoint(app: &mut Registrar) {
    use monobank::business::webhook::{TokenEndpoint, TokenEndpointBuilder};

    let pairs = app
        .config()
        .get::<MonobankConfig>()
        .map_or_else(Vec::new, MonobankConfig::token_pairs);
    app.instance(crate::business::TokenEndpointUnset::default());
    app.singleton(move |app: Container| {
        let mut pairs = pairs.clone().into_iter();
        async move {
            let Some(current) = pairs.next() else {
                app.resolve::<crate::business::TokenEndpointUnset>()
                    .await?
                    .set();
                return Err(laravel::Error::msg(format!(
                    "{} and {} are not set: set them to the `login` and `token_secret` of \
                     the webhook",
                    crate::config::BUSINESS_WEBHOOK_LOGIN,
                    crate::config::BUSINESS_WEBHOOK_TOKEN_SECRET
                )));
            };
            let builder = pairs.fold(
                TokenEndpoint::builder(current),
                TokenEndpointBuilder::add_credentials,
            );
            Ok(builder.build()?)
        }
    });
}

/// The business webhook's receiver: the signing secret is a variable, and the tokens come
/// from the token endpoint above or from the app. A missing part fails when the receiver
/// is first asked for, which the boot does when the route is mounted.
#[cfg(feature = "business")]
fn register_business_receiver(app: &mut Registrar) {
    use monobank::business::webhook::TokenEndpoint;

    let config = app.config().get::<MonobankConfig>();
    let secret =
        config.and_then(|config| usable_secret(config.business_webhook_signing_secret.as_ref()));
    let previous = config
        .and_then(|config| usable_secret(config.business_webhook_previous_signing_secret.as_ref()));
    // The tokens of the package's token endpoint, or a placeholder when it has no
    // credentials. The app's own `BusinessWebhookTokens` replaces either.
    app.singleton(|app: Container| async move {
        match app.resolve::<TokenEndpoint>().await {
            Ok(endpoint) => {
                let endpoint = TokenEndpoint::clone(&endpoint);
                Ok(crate::BusinessWebhookTokens::new(move || {
                    endpoint.active_tokens()
                }))
            }
            Err(_)
                if app
                    .resolve::<crate::business::TokenEndpointUnset>()
                    .await?
                    .get() =>
            {
                Ok(crate::BusinessWebhookTokens::unset())
            }
            Err(error) => Err(error),
        }
    });
    app.instance(crate::business::BusinessRouteOff::default());
    app.singleton(move |app: Container| {
        let secret = secret.clone();
        let previous = previous.clone();
        async move {
            let tokens = app.resolve::<crate::BusinessWebhookTokens>().await;
            let Some(secret) = secret else {
                // Nothing set up at all: the route of `webhooks` is then off. The boot
                // reads this; an app's own receiver never gets here.
                if tokens.is_ok_and(|tokens| tokens.is_unset()) {
                    app.resolve::<crate::business::BusinessRouteOff>()
                        .await?
                        .set();
                }
                return Err(laravel::Error::msg(format!(
                    "{} is not set: set it to the webhook's `signingSecret`",
                    crate::config::BUSINESS_WEBHOOK_SIGNING_SECRET
                )));
            };
            let tokens = tokens.map_err(|error| {
                laravel::Error::msg(format!(
                    "BusinessWebhookTokens is registered but could not be built: {error}"
                ))
            })?;
            if tokens.is_unset() {
                return Err(laravel::Error::msg(format!(
                    "set {} and {} for the package's token endpoint, or register \
                     BusinessWebhookTokens, the access tokens of the app's own",
                    crate::config::BUSINESS_WEBHOOK_LOGIN,
                    crate::config::BUSINESS_WEBHOOK_TOKEN_SECRET
                )));
            }
            let mut receiver =
                monobank::business::webhook::Receiver::builder(secret, move || tokens.active());
            if let Some(previous) = previous {
                receiver = receiver.add_signing_secret(previous);
            }
            if let Some(deduper) = shared_deduper(&app).await? {
                receiver = receiver.deduper(deduper);
            }
            Ok(receiver.build()?)
        }
    });
}

/// The deduper of the default cache store, or `None` for a store of one process, where
/// the receiver's own memory does the same.
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
async fn shared_deduper(app: &Container) -> laravel::Result<Option<crate::CacheDeduper>> {
    let config = app.config();
    let Some(name) = crate::dedup::shared_store(&config.cache) else {
        return Ok(None);
    };
    let cache = app.resolve::<laravel::cache::CacheManager>().await?;
    Ok(Some(crate::CacheDeduper::new(cache.store(name)?)))
}

/// The path secrets the personal and acquiring routes compare with, the valid ones only.
#[cfg(any(feature = "personal", feature = "acquiring"))]
fn register_path_secrets(app: &mut Registrar) {
    use crate::config::valid_path_secret;
    use crate::webhook::PathSecrets;

    let valid = |secret: Option<&monobank::Secret>| {
        secret
            .filter(|secret| valid_path_secret(secret.expose_secret()))
            .cloned()
    };
    let mut secrets = PathSecrets::default();
    if let Some(config) = app.config().get::<MonobankConfig>() {
        #[cfg(feature = "personal")]
        {
            secrets.personal = valid(config.personal_webhook_path_secret.as_ref());
        }
        #[cfg(feature = "acquiring")]
        {
            secrets.acquiring = valid(config.acquiring_webhook_path_secret.as_ref());
        }
    }
    app.singleton(move |_: Container| ready(Ok(secrets.clone())));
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

/// For each mounted webhook route: its path secret, for the routes the package mounts;
/// its receiver can be built, and its event has a listener. A route counts as mounted
/// when its handler has a route, at any path.
#[cfg_attr(
    not(any(
        feature = "personal",
        feature = "acquiring",
        feature = "installment",
        feature = "business"
    )),
    expect(clippy::unused_async, reason = "awaits only with an API's routes")
)]
async fn check_webhooks(app: &Container) -> laravel::Result<()> {
    #[cfg(feature = "personal")]
    {
        let with_secret = mounted(crate::webhook::personal_at_secret_path);
        if with_secret {
            path_secret(
                app,
                "personal",
                crate::config::PERSONAL_WEBHOOK_PATH_SECRET,
                |config| config.personal_webhook_path_secret.as_ref(),
            )?;
        }
        if with_secret || mounted(crate::webhook::personal) {
            receiver::<monobank::personal::webhook::Receiver, ()>(app, "personal", "").await?;
            listener::<crate::PersonalWebhook>()?;
        }
    }
    #[cfg(feature = "acquiring")]
    {
        let with_secret = mounted(crate::webhook::acquiring_at_secret_path);
        if with_secret {
            path_secret(
                app,
                "acquiring",
                crate::config::ACQUIRING_WEBHOOK_PATH_SECRET,
                |config| config.acquiring_webhook_path_secret.as_ref(),
            )?;
        }
        if with_secret || mounted(crate::webhook::acquiring) {
            receiver::<monobank::acquiring::webhook::Receiver, monobank::acquiring::Client>(
                app,
                "acquiring",
                "neither MONOBANK_ACQUIRING_TOKEN nor MONOBANK_ACQUIRING_TEST_TOKEN is set",
            )
            .await?;
            listener::<crate::AcquiringWebhook>()?;
        }
    }
    #[cfg(feature = "installment")]
    if mounted(crate::webhook::installment) {
        receiver::<crate::InstallmentReceiver, monobank::installment::Client>(
            app,
            "installment",
            "MONOBANK_INSTALLMENT_STORE_ID and MONOBANK_INSTALLMENT_SECRET are not set",
        )
        .await?;
        listener::<crate::InstallmentCallback>()?;
    }
    #[cfg(feature = "business")]
    if mounted(crate::webhook::business) {
        receiver::<monobank::business::webhook::Receiver, ()>(app, "business", "").await?;
        listener::<crate::BusinessWebhook>()?;
    } else if mounted(crate::webhook::business_if_configured) && business_configured(app).await? {
        listener::<crate::BusinessWebhook>()?;
    }
    #[cfg(feature = "business")]
    if mounted(crate::webhook::business_token) {
        token_endpoint(app, true).await?;
    } else if mounted(crate::webhook::business_token_if_configured) {
        token_endpoint(app, false).await?;
    }
    let _ = app;
    Ok(())
}

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
pub(crate) fn mounted<H, T>(handler: H) -> bool
where
    H: laravel::routing::RouteHandler<T>,
{
    // `url::route` also fails for a handler that is mounted but has no one URL: at two
    // paths, or at a path with a parameter. Only "no route at all" means not mounted;
    // laravel-rust gives the route table no public way in from a provider.
    match laravel::url::route(handler, ()) {
        Ok(_) => true,
        Err(error) => !error.to_string().contains("doesn't handle any route"),
    }
}

/// The path secret of a route that [`crate::webhook::personal_routes`] or
/// [`crate::webhook::acquiring_routes`] mounted: set, and of the form the route takes.
/// The message names the variable, never the value.
#[cfg(any(feature = "personal", feature = "acquiring"))]
fn path_secret(
    app: &Container,
    api: &str,
    variable: &str,
    secret: impl FnOnce(&MonobankConfig) -> Option<&monobank::Secret>,
) -> laravel::Result<()> {
    use crate::config::{PATH_SECRET_HINT, valid_path_secret};

    let config = app.config().get::<MonobankConfig>();
    match config.and_then(secret) {
        Some(secret) if valid_path_secret(secret.expose_secret()) => Ok(()),
        Some(_) => Err(laravel::Error::msg(format!(
            "{variable} must be {PATH_SECRET_HINT}"
        ))),
        None => Err(laravel::Error::msg(format!(
            "{variable} is not set, which the mounted {api} webhook route needs: set it to \
             {PATH_SECRET_HINT}"
        ))),
    }
}

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
async fn receiver<R: Send + Sync + 'static, C: Send + Sync + 'static>(
    app: &Container,
    api: &str,
    missing: &str,
) -> laravel::Result<()> {
    let Err(error) = app.resolve::<R>().await else {
        return Ok(());
    };
    // The variables are the cause only when the receiver's client is not there either.
    // `C = ()` where no variable gives the client: the personal key client is always
    // registered, and the business receiver's tokens come from the app.
    let no_client = !missing.is_empty() && app.resolve::<C>().await.is_err();
    Err(if no_client {
        laravel::Error::msg(format!(
            "{missing}, which the mounted {api} webhook route needs ({error})"
        ))
    } else {
        unbuildable(api, &error)
    })
}

#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
fn unbuildable(api: &str, error: &laravel::Error) -> laravel::Error {
    laravel::Error::msg(format!(
        "the {api} webhook route is mounted, but its receiver cannot be built: {error}"
    ))
}

/// Whether the corp-api route of [`webhooks`](crate::webhooks) is on. It is off only
/// when there is neither a signing secret nor [`BusinessWebhookTokens`](crate::BusinessWebhookTokens):
/// one without the other is a half-done setup and stops the start. An app's own receiver
/// turns it on without either.
///
/// Decided here and not where the route is mounted: a route file sees neither the
/// config nor the container.
#[cfg(feature = "business")]
async fn business_configured(app: &Container) -> laravel::Result<bool> {
    let Err(error) = app.resolve::<monobank::business::webhook::Receiver>().await else {
        return Ok(true);
    };
    if app
        .resolve::<crate::business::BusinessRouteOff>()
        .await?
        .get()
    {
        tracing::info!(
            "the business webhook route is off: to receive corp-api webhooks, set {} and \
             register BusinessWebhookTokens",
            crate::config::BUSINESS_WEBHOOK_SIGNING_SECRET
        );
        return Ok(false);
    }
    Err(unbuildable("business", &error))
}

/// The token endpoint of a mounted token route. Without credentials, the route that
/// [`crate::webhooks`] mounts is off (404) and `required` stops the start; an endpoint
/// that fails to build stops it either way.
#[cfg(feature = "business")]
async fn token_endpoint(app: &Container, required: bool) -> laravel::Result<()> {
    let Err(error) = app
        .resolve::<monobank::business::webhook::TokenEndpoint>()
        .await
    else {
        return Ok(());
    };
    let unset = app
        .resolve::<crate::business::TokenEndpointUnset>()
        .await?
        .get();
    let (login, secret) = (
        crate::config::BUSINESS_WEBHOOK_LOGIN,
        crate::config::BUSINESS_WEBHOOK_TOKEN_SECRET,
    );
    match (unset, required) {
        (true, false) => {
            tracing::info!(
                "the business token route is off: to serve the corp-api token endpoint, set \
                 {login} and {secret}"
            );
            Ok(())
        }
        (true, true) => Err(laravel::Error::msg(format!(
            "{login} and {secret} are not set, which the mounted business token route needs"
        ))),
        (false, _) => Err(laravel::Error::msg(format!(
            "the business token route is mounted, but its TokenEndpoint cannot be built: \
             {error}"
        ))),
    }
}

/// Without a listener the deliveries would be answered 200 and recorded as done, and
/// the events lost.
#[cfg(any(
    feature = "personal",
    feature = "acquiring",
    feature = "installment",
    feature = "business"
))]
fn listener<E: Send + Sync + 'static>() -> laravel::Result<()> {
    if laravel::event::has_listeners::<E>() {
        return Ok(());
    }
    Err(laravel::Error::msg(format!(
        "{} has no listener, so its webhook deliveries would be confirmed and lost: add a \
         #[listener] for it, or do not mount its route",
        std::any::type_name::<E>()
    )))
}
