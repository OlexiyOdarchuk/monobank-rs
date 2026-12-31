//! The credentials, read from `MONOBANK_*` environment variables.

use std::ffi::OsString;

use laravel::config::{Env, Section};
use monobank::Secret;

/// The monobank credentials of the app, one environment variable each.
///
/// Every field is optional: an app sets only the APIs it uses, and the provider
/// registers a client only when all of its variables are set. No variable falls back to
/// another. In particular the acquiring test token (the personal token from
/// <https://api.monobank.ua/>) has its own variable, `MONOBANK_ACQUIRING_TEST_TOKEN`; it is
/// never taken from `MONOBANK_PERSONAL_TOKEN`, and the app refuses to start when
/// `MONOBANK_ACQUIRING_TOKEN` equals it (a test token in the production slot: its
/// invoices take no money) or when both acquiring variables are set.
///
/// | Field | Variable | Client |
/// |---|---|---|
/// | [`user_agent`](Self::user_agent) | `MONOBANK_USER_AGENT` | All clients |
/// | [`personal_token`](Self::personal_token) | `MONOBANK_PERSONAL_TOKEN` | `monobank::personal::Client` |
/// | [`acquiring_token`](Self::acquiring_token) | `MONOBANK_ACQUIRING_TOKEN` | `monobank::acquiring::Client` |
/// | [`acquiring_test_token`](Self::acquiring_test_token) | `MONOBANK_ACQUIRING_TEST_TOKEN` | `monobank::acquiring::Client` in `Mode::Test` |
/// | [`business_token`](Self::business_token) | `MONOBANK_BUSINESS_TOKEN` | `monobank::business::Client` |
/// | [`installment_store_id`](Self::installment_store_id), [`installment_secret`](Self::installment_secret) | `MONOBANK_INSTALLMENT_STORE_ID`, `MONOBANK_INSTALLMENT_SECRET` | `monobank::installment::Client` |
/// | [`corporate_key_file`](Self::corporate_key_file) | `MONOBANK_CORPORATE_KEY_FILE` | `monobank::corporate::Client` |
/// | [`openbanking_cert_file`](Self::openbanking_cert_file), [`openbanking_key_file`](Self::openbanking_key_file), [`openbanking_environment`](Self::openbanking_environment), [`openbanking_root_cert_file`](Self::openbanking_root_cert_file) | `MONOBANK_OPENBANKING_CERT_FILE`, `MONOBANK_OPENBANKING_KEY_FILE`, `MONOBANK_OPENBANKING_ENVIRONMENT`, `MONOBANK_OPENBANKING_ROOT_CERT_FILE` | `monobank::openbanking::Client` |
///
/// The corporate key and the Open Banking certificate are files: the variable holds a
/// path (relative to the app's base path, `APP_BASE_PATH`, or absolute), and the file is
/// read when the app starts, with no call to the bank. The key itself never goes into the
/// config, so `Debug` of it shows paths and no key material.
///
/// and the last path segment of two webhook routes:
///
/// | Field | Variable | Route |
/// |---|---|---|
/// | [`personal_webhook_path_secret`](Self::personal_webhook_path_secret) | `MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET` | `/webhooks/monobank/personal/<secret>` |
/// | [`acquiring_webhook_path_secret`](Self::acquiring_webhook_path_secret) | `MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET` | `/webhooks/monobank/acquiring/<secret>` |
///
/// and the key that the business webhook's events are signed with:
///
/// | Field | Variable | Route |
/// |---|---|---|
/// | [`business_webhook_signing_secret`](Self::business_webhook_signing_secret) | `MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET` | `/webhooks/monobank/business` |
/// | [`business_webhook_previous_signing_secret`](Self::business_webhook_previous_signing_secret) | `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET` | the same, while the secret is replaced |
///
/// and the credentials the bank presents to the business webhook's token endpoint, the
/// `login` and `token_secret` given to `save_webhook` (see
/// [`webhook`](crate::webhook#the-token-endpoint)):
///
/// | Field | Variable | Route |
/// |---|---|---|
/// | [`business_webhook_login`](Self::business_webhook_login), [`business_webhook_token_secret`](Self::business_webhook_token_secret) | `MONOBANK_BUSINESS_WEBHOOK_LOGIN`, `MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET` | `/webhooks/monobank/business/token` |
/// | [`business_webhook_previous_login`](Self::business_webhook_previous_login), [`business_webhook_previous_token_secret`](Self::business_webhook_previous_token_secret) | `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_LOGIN`, `MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET` | the same, while the secret is replaced |
///
/// Secrets are [`Secret`]s, so `Debug` prints `***` for them. Laravel reads the section
/// when the app starts; the app may change it in `with_config`:
///
/// ```
/// use laravel::Application;
/// use monobank::Secret;
/// use monobank_laravel::{MonobankConfig, MonobankServiceProvider};
///
/// let app = Application::configure()
///     .with_providers(|providers| {
///         providers.add(MonobankServiceProvider);
///     })
///     .with_config(|config, _| {
///         config.section_mut::<MonobankConfig>().personal_token = Some(Secret::from("token"));
///     })
///     .create();
/// # let _ = app;
/// ```
#[derive(Clone, Debug, Section)]
#[non_exhaustive]
pub struct MonobankConfig {
    /// The application's part of the `User-Agent` of every client the provider makes, for
    /// example `shop/2.0`: the header is then `shop/2.0 monobank-rs/<version>`. Only
    /// printable ASCII and spaces; anything else, or only spaces, stops the start. It goes
    /// to the bank with every request, so no secrets or personal data. Never taken from
    /// `APP_NAME`: unset (or empty) sends the SDK's name only.
    #[env("MONOBANK_USER_AGENT")]
    pub user_agent: Option<String>,

    /// The personal API token (`X-Token`), from <https://api.monobank.ua/>.
    #[env("MONOBANK_PERSONAL_TOKEN")]
    pub personal_token: Option<Secret>,

    /// The acquiring merchant token (`X-Token`), from the business cabinet. It gives a
    /// production client. The test token from <https://api.monobank.ua/> goes into
    /// [`acquiring_test_token`](Self::acquiring_test_token), not here.
    #[env("MONOBANK_ACQUIRING_TOKEN")]
    pub acquiring_token: Option<Secret>,

    /// The acquiring test token (`X-Token`), the personal token from
    /// <https://api.monobank.ua/>. It gives a client built with
    /// `monobank::acquiring::Mode::Test`, which refuses the calls that go
    /// wrong on a test token (split payments, receipts). The mode travels with the
    /// credential, so there is no flag to leave on in production; the app does not start
    /// when this and [`acquiring_token`](Self::acquiring_token) are both set, and logs a
    /// warning when this one is set while `APP_ENV` is `production`.
    #[env("MONOBANK_ACQUIRING_TEST_TOKEN")]
    pub acquiring_test_token: Option<Secret>,

    /// The corp-api token (`X-Token`) of a legal entity or sole proprietor.
    #[env("MONOBANK_BUSINESS_TOKEN")]
    pub business_token: Option<Secret>,

    /// The `signingSecret` of the company's corp-api payment webhook, as registered with
    /// `save_webhook`. Needed when
    /// `webhook::business_routes` is mounted, unless the
    /// app registers its own receiver.
    #[env("MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET")]
    pub business_webhook_signing_secret: Option<Secret>,

    /// The previous `signingSecret`, while it is replaced: the business receiver accepts
    /// a delivery signed with either. It needs
    /// [`business_webhook_signing_secret`](Self::business_webhook_signing_secret) and
    /// must differ from it. Remove it 30 minutes or more after `save_webhook` succeeded
    /// with the new one; if the secret leaked, remove it right after that.
    #[env("MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET")]
    pub business_webhook_previous_signing_secret: Option<Secret>,

    /// The `login` of the corp-api payment webhook, as given to `save_webhook`: the bank
    /// presents it to the token endpoint as `client_id`. With
    /// [`business_webhook_token_secret`](Self::business_webhook_token_secret), the
    /// provider serves the token endpoint and the business receiver accepts its tokens.
    #[env("MONOBANK_BUSINESS_WEBHOOK_LOGIN")]
    pub business_webhook_login: Option<Secret>,

    /// The `token_secret` of the corp-api payment webhook, as given to `save_webhook`:
    /// the bank presents it as `client_secret`, and the tokens are computed with it, so
    /// it is at least 32 bytes (`openssl rand -base64 32`).
    #[env("MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET")]
    pub business_webhook_token_secret: Option<Secret>,

    /// The previous `login`, while the credentials are replaced: the token endpoint takes
    /// both pairs, and the receiver accepts the tokens of both. Remove the pair 30
    /// minutes or more after `save_webhook` succeeded with the new one; if the secret
    /// leaked, remove it right after that.
    #[env("MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_LOGIN")]
    pub business_webhook_previous_login: Option<Secret>,

    /// The previous `token_secret`, with
    /// [`business_webhook_previous_login`](Self::business_webhook_previous_login).
    #[env("MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET")]
    pub business_webhook_previous_token_secret: Option<Secret>,

    /// The store id of Покупка частинами (`store-id`), given by the bank with the secret.
    #[env("MONOBANK_INSTALLMENT_STORE_ID")]
    pub installment_store_id: Option<String>,

    /// The secret of Покупка частинами that signs requests and the bank's callbacks.
    #[env("MONOBANK_INSTALLMENT_SECRET")]
    pub installment_secret: Option<Secret>,

    /// The path of the company's private key for the corporate (providers) API: a PEM file
    /// with a secp256k1 key, SEC1 (`EC PRIVATE KEY`) or PKCS#8, not encrypted. The key id
    /// (`X-Key-Id`) is computed from the key, so it has no variable.
    #[env("MONOBANK_CORPORATE_KEY_FILE")]
    pub corporate_key_file: Option<String>,

    /// The path of the Open Banking client certificate (QWAC): a PEM file with the chain,
    /// the leaf first. Needs [`openbanking_key_file`](Self::openbanking_key_file) too.
    #[env("MONOBANK_OPENBANKING_CERT_FILE")]
    pub openbanking_cert_file: Option<String>,

    /// The path of the Open Banking leaf certificate's private key: a PEM file, not
    /// encrypted. Needs [`openbanking_cert_file`](Self::openbanking_cert_file) too.
    #[env("MONOBANK_OPENBANKING_KEY_FILE")]
    pub openbanking_key_file: Option<String>,

    /// The Open Banking environment, `production` (when unset) or `stage`.
    #[env("MONOBANK_OPENBANKING_ENVIRONMENT")]
    pub openbanking_environment: Option<String>,

    /// The path of a PEM file with a private CA to trust besides the system's, for a test
    /// host. Production needs none.
    #[env("MONOBANK_OPENBANKING_ROOT_CERT_FILE")]
    pub openbanking_root_cert_file: Option<String>,

    /// The last segment of the personal webhook route's path, so its address is one
    /// outsiders cannot guess: at least 32 characters of `A-Z a-z 0-9 - _`. Needed when
    /// `webhook::personal_routes` is mounted.
    #[env("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")]
    pub personal_webhook_path_secret: Option<Secret>,

    /// The last segment of the acquiring webhook route's path, as
    /// [`personal_webhook_path_secret`](Self::personal_webhook_path_secret). Needed when
    /// `webhook::acquiring_routes` is mounted.
    #[env("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET")]
    pub acquiring_webhook_path_secret: Option<Secret>,
}

/// What the name of every variable of the package starts with.
const PREFIX: &str = "MONOBANK_";

// The names again, for the messages of the startup checks: `#[env(..)]` takes only
// literals. A test reads each one through `from_env`, so they cannot drift apart.
pub(crate) const PERSONAL_TOKEN: &str = "MONOBANK_PERSONAL_TOKEN";
pub(crate) const ACQUIRING_TOKEN: &str = "MONOBANK_ACQUIRING_TOKEN";
pub(crate) const ACQUIRING_TEST_TOKEN: &str = "MONOBANK_ACQUIRING_TEST_TOKEN";
pub(crate) const BUSINESS_TOKEN: &str = "MONOBANK_BUSINESS_TOKEN";
pub(crate) const BUSINESS_WEBHOOK_SIGNING_SECRET: &str = "MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET";
pub(crate) const BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET: &str =
    "MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET";
pub(crate) const BUSINESS_WEBHOOK_LOGIN: &str = "MONOBANK_BUSINESS_WEBHOOK_LOGIN";
pub(crate) const BUSINESS_WEBHOOK_TOKEN_SECRET: &str = "MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET";
pub(crate) const BUSINESS_WEBHOOK_PREVIOUS_LOGIN: &str = "MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_LOGIN";
pub(crate) const BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET: &str =
    "MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET";

pub(crate) const CORPORATE_KEY_FILE: &str = "MONOBANK_CORPORATE_KEY_FILE";
pub(crate) const OPENBANKING_CERT_FILE: &str = "MONOBANK_OPENBANKING_CERT_FILE";
pub(crate) const OPENBANKING_KEY_FILE: &str = "MONOBANK_OPENBANKING_KEY_FILE";
pub(crate) const OPENBANKING_ENVIRONMENT: &str = "MONOBANK_OPENBANKING_ENVIRONMENT";
pub(crate) const OPENBANKING_ROOT_CERT_FILE: &str = "MONOBANK_OPENBANKING_ROOT_CERT_FILE";
pub(crate) const INSTALLMENT_STORE_ID: &str = "MONOBANK_INSTALLMENT_STORE_ID";
pub(crate) const INSTALLMENT_SECRET: &str = "MONOBANK_INSTALLMENT_SECRET";
pub(crate) const PERSONAL_WEBHOOK_PATH_SECRET: &str = "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET";
pub(crate) const ACQUIRING_WEBHOOK_PATH_SECRET: &str = "MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET";

/// The shortest path secret: `openssl rand -base64 32` gives 43 characters without its
/// padding, `openssl rand -hex 16` gives 32.
pub(crate) const MIN_PATH_SECRET_CHARS: usize = 32;

/// How to make a path secret, for the messages of the startup checks.
pub(crate) const PATH_SECRET_HINT: &str = "at least 32 characters of A-Z a-z 0-9 - _, for \
     example from `openssl rand -base64 32 | tr '+/' '-_' | tr -d '='`";

/// Whether a path secret has the form the routes accept. Only these characters, so the
/// segment needs no percent-encoding and holds no `/`.
pub(crate) fn valid_path_secret(secret: &str) -> bool {
    secret.len() >= MIN_PATH_SECRET_CHARS
        && secret
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Whether a credential is there and not only spaces. Laravel already reads an empty
/// variable as unset; spaces pass its check and would fail every call to the bank.
pub(crate) fn usable(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.trim().is_empty())
}

pub(crate) fn exposed(secret: Option<&Secret>) -> Option<&str> {
    secret.map(Secret::expose_secret)
}

/// What [`unreadable_variables`] found, kept from the time the config is read until the
/// boot.
pub(crate) struct Unreadable {
    /// Sorted.
    pub(crate) names: Vec<String>,
    /// Whether the `Env` looks like the process's: the start is refused then, and only a
    /// warning is logged otherwise.
    pub(crate) reads_process: bool,
}

/// The `MONOBANK_*` variables of the process whose value is not valid UTF-8, and whether
/// `env` is read from the process.
///
/// laravel-rust leaves such a variable out of its `Env` without a word, so it would read
/// as unset, or be taken from `.env` instead.
///
/// `Env` does not say where it was read from, so it counts as the process's when it has
/// every variable of the process that it can have. One made by hand (`replace_env` in a
/// test) does not, and the machine's variables must not fail such an app. An app that
/// reads the process and overrides one of its other variables with no value looks the
/// same, so the names are kept either way, for a warning.
pub(crate) fn unreadable_variables(env: &Env, process: &[(OsString, OsString)]) -> Unreadable {
    let reads_process = process
        .iter()
        .filter_map(|(name, value)| Some((name.to_str()?, value.to_str()?)))
        // The app may override these with `with_envs`, also with no value.
        .filter(|(name, _)| !name.starts_with(PREFIX))
        // Laravel reads some values, such as an empty one, as none: ask it.
        .filter(|&(name, value)| {
            Env::from_iter([(name, value)])
                .get::<String>(name)
                .is_some()
        })
        .all(|(name, _)| env.get::<String>(name).is_some());
    let mut names: Vec<String> = process
        .iter()
        .filter(|(_, value)| value.to_str().is_none())
        .filter_map(|(name, _)| name.to_str())
        .filter(|name| name.starts_with(PREFIX))
        .map(str::to_owned)
        .collect();
    names.sort_unstable();
    Unreadable {
        names,
        reads_process,
    }
}

/// Refuses the variables [`unreadable_variables`] found, by name.
pub(crate) fn check_unreadable(names: &[String]) -> Result<(), String> {
    let (verb, them) = match names {
        [] => return Ok(()),
        [_] => ("is", "it"),
        _ => ("are", "they"),
    };
    Err(format!(
        "{} {verb} not valid UTF-8, so {them} cannot be read: set text, or remove the \
         variable",
        names.join(", ")
    ))
}

impl MonobankConfig {
    /// Checks the variables of the APIs that are compiled in, and names the first wrong
    /// one: an application name the builders would refuse, a blank credential, one half of the installment pair or of the Open Banking certificate
    /// without the other, an unknown Open Banking environment, both acquiring tokens, or
    /// the personal token in the production acquiring slot. It never quotes a value. The
    /// files are not read here.
    pub(crate) fn check(&self) -> Result<(), String> {
        // Checked here too: most clients are built when a handler first asks for one, and
        // a wrong name should stop the start, not that request. The rule is the builder's
        // (`the_user_agent_rule_is_the_builders`).
        if let Some(app) = &self.user_agent {
            let app = app.trim_matches([' ', '\t']);
            if app.is_empty() || !app.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
                return Err(
                    "MONOBANK_USER_AGENT may hold only printable ASCII and spaces, and must not \
                     be blank"
                        .into(),
                );
            }
        }
        let installment = cfg!(feature = "installment");
        let openbanking = cfg!(feature = "openbanking");
        let credentials = [
            (
                cfg!(feature = "personal"),
                PERSONAL_TOKEN,
                exposed(self.personal_token.as_ref()),
            ),
            (
                cfg!(feature = "acquiring"),
                ACQUIRING_TOKEN,
                exposed(self.acquiring_token.as_ref()),
            ),
            (
                cfg!(feature = "acquiring"),
                ACQUIRING_TEST_TOKEN,
                exposed(self.acquiring_test_token.as_ref()),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_TOKEN,
                exposed(self.business_token.as_ref()),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_SIGNING_SECRET,
                exposed(self.business_webhook_signing_secret.as_ref()),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET,
                exposed(self.business_webhook_previous_signing_secret.as_ref()),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_LOGIN,
                exposed(self.business_webhook_login.as_ref()),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_TOKEN_SECRET,
                exposed(self.business_webhook_token_secret.as_ref()),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
                exposed(self.business_webhook_previous_login.as_ref()),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
                exposed(self.business_webhook_previous_token_secret.as_ref()),
            ),
            (
                installment,
                INSTALLMENT_STORE_ID,
                self.installment_store_id.as_deref(),
            ),
            (
                installment,
                INSTALLMENT_SECRET,
                exposed(self.installment_secret.as_ref()),
            ),
            (
                cfg!(feature = "corporate"),
                CORPORATE_KEY_FILE,
                self.corporate_key_file.as_deref(),
            ),
            (
                openbanking,
                OPENBANKING_CERT_FILE,
                self.openbanking_cert_file.as_deref(),
            ),
            (
                openbanking,
                OPENBANKING_KEY_FILE,
                self.openbanking_key_file.as_deref(),
            ),
            (
                openbanking,
                OPENBANKING_ENVIRONMENT,
                self.openbanking_environment.as_deref(),
            ),
            (
                openbanking,
                OPENBANKING_ROOT_CERT_FILE,
                self.openbanking_root_cert_file.as_deref(),
            ),
        ];
        for (compiled_in, name, value) in credentials {
            if compiled_in && value.is_some() && !usable(value) {
                return Err(format!(
                    "{name} is set but blank: set a value, or remove the variable"
                ));
            }
        }

        // Checked when set even if the route is not mounted, as a blank token is: the value
        // is wrong either way (maintainer, 2026-12-17; go-monobank-sdk does the same). A
        // missing one is checked only for a mounted route (boot).
        let path_secrets = [
            (
                cfg!(feature = "personal"),
                PERSONAL_WEBHOOK_PATH_SECRET,
                exposed(self.personal_webhook_path_secret.as_ref()),
            ),
            (
                cfg!(feature = "acquiring"),
                ACQUIRING_WEBHOOK_PATH_SECRET,
                exposed(self.acquiring_webhook_path_secret.as_ref()),
            ),
        ];
        for (compiled_in, name, value) in path_secrets {
            if compiled_in && value.is_some_and(|value| !valid_path_secret(value)) {
                return Err(format!("{name} must be {PATH_SECRET_HINT}"));
            }
        }

        // The maintainer's decisions of 2026-12-17 (plans/acquiring-test-mode.md, items 2
        // and 3). The mode travels with the credential, so two credentials would leave the
        // client's mode to chance.
        if cfg!(feature = "acquiring")
            && self.acquiring_token.is_some()
            && self.acquiring_test_token.is_some()
        {
            return Err(format!(
                "{ACQUIRING_TOKEN} and {ACQUIRING_TEST_TOKEN} are both set: set one of \
                 them, {ACQUIRING_TOKEN} for the merchant token of the business cabinet, \
                 {ACQUIRING_TEST_TOKEN} for a test token"
            ));
        }
        // The shop would hand out goods for payments that took no money. A test token
        // equal to the personal token is what a test token is, so that is not checked.
        if cfg!(feature = "acquiring")
            && self.acquiring_token.is_some()
            && exposed(self.acquiring_token.as_ref()) == exposed(self.personal_token.as_ref())
        {
            return Err(format!(
                "{ACQUIRING_TOKEN} equals {PERSONAL_TOKEN}: that is a test token in the \
                 production slot, and its invoices would take no money. Put the merchant \
                 token from the business cabinet into {ACQUIRING_TOKEN}, or the test token \
                 into {ACQUIRING_TEST_TOKEN}"
            ));
        }

        if openbanking {
            self.check_openbanking()?;
        }

        if cfg!(feature = "business") {
            self.check_previous_signing_secret()?;
            self.check_token_credentials()?;
        }

        if installment {
            let missing = match (&self.installment_store_id, &self.installment_secret) {
                (Some(_), None) => Some((INSTALLMENT_SECRET, INSTALLMENT_STORE_ID)),
                (None, Some(_)) => Some((INSTALLMENT_STORE_ID, INSTALLMENT_SECRET)),
                _ => None,
            };
            if let Some((missing, set)) = missing {
                return Err(format!(
                    "{missing} is not set: {set} is, and the installment client needs both"
                ));
            }
        }
        Ok(())
    }

    /// Whether the test token is set while the app runs in production: its invoices take
    /// no money, which the app may not expect. Only a warning; `production` is
    /// `APP_ENV`'s value (the default when it is unset).
    pub(crate) fn test_token_in_production(&self, production: bool) -> bool {
        production && cfg!(feature = "acquiring") && self.acquiring_test_token.is_some()
    }

    /// The previous signing secret serves only beside the current one, and differs from
    /// it: an equal one means the new value went into neither or both variables, and the
    /// deliveries signed with the other secret would be refused.
    fn check_previous_signing_secret(&self) -> Result<(), String> {
        let Some(previous) = exposed(self.business_webhook_previous_signing_secret.as_ref()) else {
            return Ok(());
        };
        match exposed(self.business_webhook_signing_secret.as_ref()) {
            None => Err(format!(
                "{BUSINESS_WEBHOOK_SIGNING_SECRET} is not set: \
                 {BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET} is, which serves only beside \
                 the current one"
            )),
            Some(current) if current == previous => Err(format!(
                "{BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET} equals \
                 {BUSINESS_WEBHOOK_SIGNING_SECRET}: set the previous one to the secret \
                 being replaced, or remove it"
            )),
            Some(_) => Ok(()),
        }
    }

    /// The token endpoint's pairs: each whole, the previous one only beside the current
    /// one, and then what the endpoint itself checks (see
    /// [`check_token_endpoint`](Self::check_token_endpoint)).
    fn check_token_credentials(&self) -> Result<(), String> {
        let pairs = [
            (
                BUSINESS_WEBHOOK_LOGIN,
                self.business_webhook_login.as_ref(),
                BUSINESS_WEBHOOK_TOKEN_SECRET,
                self.business_webhook_token_secret.as_ref(),
            ),
            (
                BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
                self.business_webhook_previous_login.as_ref(),
                BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
                self.business_webhook_previous_token_secret.as_ref(),
            ),
        ];
        for (login_name, login, secret_name, secret) in pairs {
            match (login, secret) {
                (Some(_), None) => {
                    return Err(format!(
                        "{secret_name} is not set: {login_name} is, and the token endpoint \
                         needs both"
                    ));
                }
                (None, Some(_)) => {
                    return Err(format!(
                        "{login_name} is not set: {secret_name} is, and the token endpoint \
                         needs both"
                    ));
                }
                _ => {}
            }
        }
        if self.business_webhook_login.is_none() && self.business_webhook_previous_login.is_some() {
            return Err(format!(
                "{BUSINESS_WEBHOOK_LOGIN} and {BUSINESS_WEBHOOK_TOKEN_SECRET} are not set: \
                 the previous pair is, which serves only beside the current one"
            ));
        }
        #[cfg(feature = "business")]
        self.check_token_endpoint()?;
        Ok(())
    }

    /// Asks each pair what the token endpoint would refuse it for, so the rules (such as
    /// the shortest secret) live in `monobank-business` alone, and names its variable.
    #[cfg(feature = "business")]
    fn check_token_endpoint(&self) -> Result<(), String> {
        for (login, secret, credentials) in self.named_token_pairs() {
            if let Some(problem) = credentials.problem() {
                return Err(token_pair_refusal(login, secret, problem));
            }
        }
        Ok(())
    }

    /// The token endpoint's credentials, the current pair first; empty when it is not
    /// set. Whole pairs only: [`check`](Self::check) refuses the rest at the start.
    #[cfg(feature = "business")]
    pub(crate) fn token_pairs(&self) -> Vec<monobank::business::webhook::TokenCredentials> {
        self.named_token_pairs()
            .map(|(_, _, credentials)| credentials)
            .collect()
    }

    /// [`token_pairs`](Self::token_pairs), each after the names of its login and token
    /// secret variables.
    #[cfg(feature = "business")]
    fn named_token_pairs(
        &self,
    ) -> impl Iterator<
        Item = (
            &'static str,
            &'static str,
            monobank::business::webhook::TokenCredentials,
        ),
    > {
        use monobank::business::webhook::TokenCredentials;

        let whole = |login: Option<&Secret>, secret: Option<&Secret>| {
            Some(TokenCredentials::new(
                login?.expose_secret(),
                secret?.clone(),
            ))
        };
        let current = whole(
            self.business_webhook_login.as_ref(),
            self.business_webhook_token_secret.as_ref(),
        )
        .map(|pair| (BUSINESS_WEBHOOK_LOGIN, BUSINESS_WEBHOOK_TOKEN_SECRET, pair));
        // The previous pair serves only beside the current one.
        let previous = current.as_ref().and_then(|_| {
            let pair = whole(
                self.business_webhook_previous_login.as_ref(),
                self.business_webhook_previous_token_secret.as_ref(),
            )?;
            Some((
                BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
                BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
                pair,
            ))
        });
        current.into_iter().chain(previous)
    }

    /// The Open Banking client needs the certificate and its key together; the
    /// environment and the root certificate only change how it is built, so setting
    /// either without them is a half of a config, not a client.
    fn check_openbanking(&self) -> Result<(), String> {
        if let Some(environment) = self.openbanking_environment.as_deref()
            && !matches!(environment, "production" | "stage")
        {
            return Err(format!(
                "{OPENBANKING_ENVIRONMENT} must be production or stage"
            ));
        }
        let set = [
            (OPENBANKING_CERT_FILE, self.openbanking_cert_file.is_some()),
            (OPENBANKING_KEY_FILE, self.openbanking_key_file.is_some()),
            (
                OPENBANKING_ENVIRONMENT,
                self.openbanking_environment.is_some(),
            ),
            (
                OPENBANKING_ROOT_CERT_FILE,
                self.openbanking_root_cert_file.is_some(),
            ),
        ];
        let Some((present, _)) = set.iter().find(|(_, is_set)| *is_set) else {
            return Ok(());
        };
        let missing = [
            (OPENBANKING_CERT_FILE, self.openbanking_cert_file.is_none()),
            (OPENBANKING_KEY_FILE, self.openbanking_key_file.is_none()),
        ]
        .into_iter()
        .filter(|(_, is_missing)| *is_missing)
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
        match missing.as_slice() {
            [] => Ok(()),
            [one] => Err(format!(
                "{one} is not set: {present} is, and the Open Banking client needs the \
                 certificate and its key"
            )),
            _ => Err(format!(
                "{OPENBANKING_CERT_FILE} and {OPENBANKING_KEY_FILE} are not set: \
                 {present} is, and the Open Banking client needs the certificate and its \
                 key"
            )),
        }
    }

    /// The variables that are set while the feature that reads them is off, with that
    /// feature: the app may expect a client that is not there.
    pub(crate) fn unused(&self) -> Vec<(&'static str, &'static str)> {
        let installment = cfg!(feature = "installment");
        let openbanking = cfg!(feature = "openbanking");
        [
            (
                cfg!(feature = "personal"),
                PERSONAL_TOKEN,
                "personal",
                self.personal_token.is_some(),
            ),
            (
                cfg!(feature = "acquiring"),
                ACQUIRING_TOKEN,
                "acquiring",
                self.acquiring_token.is_some(),
            ),
            (
                cfg!(feature = "acquiring"),
                ACQUIRING_TEST_TOKEN,
                "acquiring",
                self.acquiring_test_token.is_some(),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_TOKEN,
                "business",
                self.business_token.is_some(),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_SIGNING_SECRET,
                "business",
                self.business_webhook_signing_secret.is_some(),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET,
                "business",
                self.business_webhook_previous_signing_secret.is_some(),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_LOGIN,
                "business",
                self.business_webhook_login.is_some(),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_TOKEN_SECRET,
                "business",
                self.business_webhook_token_secret.is_some(),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
                "business",
                self.business_webhook_previous_login.is_some(),
            ),
            (
                cfg!(feature = "business"),
                BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
                "business",
                self.business_webhook_previous_token_secret.is_some(),
            ),
            (
                installment,
                INSTALLMENT_STORE_ID,
                "installment",
                self.installment_store_id.is_some(),
            ),
            (
                installment,
                INSTALLMENT_SECRET,
                "installment",
                self.installment_secret.is_some(),
            ),
            (
                cfg!(feature = "corporate"),
                CORPORATE_KEY_FILE,
                "corporate",
                self.corporate_key_file.is_some(),
            ),
            (
                openbanking,
                OPENBANKING_CERT_FILE,
                "openbanking",
                self.openbanking_cert_file.is_some(),
            ),
            (
                openbanking,
                OPENBANKING_KEY_FILE,
                "openbanking",
                self.openbanking_key_file.is_some(),
            ),
            (
                openbanking,
                OPENBANKING_ENVIRONMENT,
                "openbanking",
                self.openbanking_environment.is_some(),
            ),
            (
                openbanking,
                OPENBANKING_ROOT_CERT_FILE,
                "openbanking",
                self.openbanking_root_cert_file.is_some(),
            ),
            (
                cfg!(feature = "personal"),
                PERSONAL_WEBHOOK_PATH_SECRET,
                "personal",
                self.personal_webhook_path_secret.is_some(),
            ),
            (
                cfg!(feature = "acquiring"),
                ACQUIRING_WEBHOOK_PATH_SECRET,
                "acquiring",
                self.acquiring_webhook_path_secret.is_some(),
            ),
        ]
        .into_iter()
        .filter(|(compiled_in, _, _, set)| *set && !compiled_in)
        .map(|(_, name, feature, _)| (name, feature))
        .collect()
    }
}

/// What the start says of a pair the token endpoint refuses, given the names of its
/// login and token secret variables.
#[cfg(feature = "business")]
fn token_pair_refusal(
    login: &str,
    secret: &str,
    problem: monobank::business::webhook::CredentialsProblem,
) -> String {
    use monobank::business::webhook::CredentialsProblem;

    match problem {
        CredentialsProblem::EmptyLogin => {
            format!("{login} is refused by the token endpoint: the {problem}")
        }
        CredentialsProblem::EmptySecret | CredentialsProblem::ShortSecret => format!(
            "{secret} is refused by the token endpoint: the {problem}. The tokens are \
             computed with it; make one with `openssl rand -base64 32`"
        ),
        // A rule added to `monobank-business` later: it may concern either variable.
        _ => format!("{login} and {secret} are refused by the token endpoint: the {problem}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value that starts with `private-` and is not valid UTF-8.
    fn not_utf8() -> OsString {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt as _;
            OsString::from_vec(b"private-\xff".to_vec())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt as _;
            let mut wide: Vec<u16> = "private-".encode_utf16().collect();
            // Half of a surrogate pair.
            wide.push(0xD800);
            OsString::from_wide(&wide)
        }
    }

    fn text(name: &str, value: &str) -> (OsString, OsString) {
        (name.into(), value.into())
    }

    /// What `Env::from_process` reads of `process`, with `dotenv` under it.
    fn env_of(process: &[(OsString, OsString)], dotenv: &[(&str, &str)]) -> Env {
        let read = process
            .iter()
            .filter_map(|(name, value)| Some((name.to_str()?, value.to_str()?)));
        dotenv.iter().copied().chain(read).collect()
    }

    #[test]
    fn a_value_that_is_not_utf8_is_named_and_not_quoted() {
        let process = [text("PATH", "/bin"), (PERSONAL_TOKEN.into(), not_utf8())];
        let found = unreadable_variables(&env_of(&process, &[]), &process);
        assert!(found.reads_process);
        let names = found.names;
        assert_eq!(names, [PERSONAL_TOKEN]);
        let error = check_unreadable(&names).unwrap_err();
        assert!(
            error.starts_with("MONOBANK_PERSONAL_TOKEN is not valid UTF-8"),
            "{error}"
        );
        assert!(!error.contains("private"), "{error}");
    }

    #[test]
    fn every_such_variable_is_named() {
        let process = [
            (PERSONAL_TOKEN.into(), not_utf8()),
            text("PATH", "/bin"),
            // One the package does not read has the prefix all the same.
            ("MONOBANK_MISTYPED".into(), not_utf8()),
        ];
        let names = unreadable_variables(&env_of(&process, &[]), &process).names;
        assert_eq!(names, ["MONOBANK_MISTYPED", PERSONAL_TOKEN]);
        let error = check_unreadable(&names).unwrap_err();
        assert!(
            error.starts_with("MONOBANK_MISTYPED, MONOBANK_PERSONAL_TOKEN are not valid UTF-8"),
            "{error}"
        );
        assert!(!error.contains("private"), "{error}");
    }

    #[test]
    fn other_variables_are_not_the_packages_business() {
        let process = [
            text("PATH", "/bin"),
            text(PERSONAL_TOKEN, "token"),
            ("APP_NAME".into(), not_utf8()),
            ("OLD_MONOBANK_TOKEN".into(), not_utf8()),
            // A name that is not text is none the package reads.
            (not_utf8(), not_utf8()),
        ];
        let names = unreadable_variables(&env_of(&process, &[]), &process).names;
        assert!(names.is_empty(), "{names:?}");
        assert_eq!(check_unreadable(&names), Ok(()));
    }

    #[test]
    fn the_same_name_in_dotenv_does_not_hide_it() {
        let process = [
            text("PATH", "/bin"),
            // Laravel reads these two as no value, in the process's environment as here.
            text("EMPTY", ""),
            text("NOTHING", "null"),
            (PERSONAL_TOKEN.into(), not_utf8()),
        ];
        let env = env_of(&process, &[(PERSONAL_TOKEN, "from-dotenv")]);
        let found = unreadable_variables(&env, &process);
        assert!(found.reads_process);
        assert_eq!(found.names, [PERSONAL_TOKEN]);
    }

    /// `replace_env` in a test: the app does not read the process's variables, so the
    /// machine's cannot stop it.
    #[test]
    fn an_environment_of_the_apps_own_is_not_refused_for_the_machines_variables() {
        let process = [
            text("PATH", "/bin"),
            text("HOME", "/home/dev"),
            (PERSONAL_TOKEN.into(), not_utf8()),
        ];
        for own in [vec![], vec![("APP_ENV", "local")], vec![("PATH", "/bin")]] {
            let env = Env::from_iter(own.clone());
            let found = unreadable_variables(&env, &process);
            assert!(!found.reads_process, "{own:?}");
            // Still named, for the warning.
            assert_eq!(found.names, [PERSONAL_TOKEN], "{own:?}");
        }
    }

    #[test]
    fn user_agent_is_opt_in() {
        let config = MonobankConfig::from_env(&Env::from_iter([("APP_NAME", "private")]));
        assert!(config.user_agent.is_none());
        config.check().unwrap();
        let config =
            MonobankConfig::from_env(&Env::from_iter([("MONOBANK_USER_AGENT", "shop/2.0")]));
        assert_eq!(config.user_agent.as_deref(), Some("shop/2.0"));
        config.check().unwrap();
    }

    /// laravel-rust reads an empty variable, and the words `null` and `empty`, as no value,
    /// so `MONOBANK_USER_AGENT=` in `.env` is the same as no line.
    #[test]
    fn an_empty_user_agent_is_unset() {
        for value in ["", "null", "(empty)"] {
            let config =
                MonobankConfig::from_env(&Env::from_iter([("MONOBANK_USER_AGENT", value)]));
            assert!(config.user_agent.is_none(), "{value:?}");
            config.check().unwrap();
        }
    }

    /// `check` repeats the builder's rule. If they part, an app either does not start
    /// with a good name, or starts and fails its first call.
    #[cfg(feature = "personal")]
    #[test]
    fn the_user_agent_rule_is_the_builders() {
        let every_char = (0..=0x2100_u32)
            .filter_map(char::from_u32)
            .map(|c| format!("a{c}b"));
        let edges = [
            "",
            " ",
            "\t",
            " \t ",
            "shop/2.0",
            " shop/2.0\t",
            "\nshop",
            "shop\n",
        ]
        .map(str::to_owned);
        for value in every_char.chain(edges) {
            let config = MonobankConfig {
                user_agent: Some(value.clone()),
                ..MonobankConfig::from_env(&Env::from_iter([("APP_NAME", "x")]))
            };
            let built = monobank::personal::PublicClient::builder()
                .user_agent(&value)
                .build();
            assert_eq!(config.check().is_ok(), built.is_ok(), "{value:?}");
        }
    }

    #[test]
    fn bad_user_agent_names_only_the_variable() {
        for value in [
            "  ",
            "private\r\nX-Token: hidden",
            "private\tname",
            "private№",
        ] {
            let config =
                MonobankConfig::from_env(&Env::from_iter([("MONOBANK_USER_AGENT", value)]));
            let error = config.check().unwrap_err();
            assert!(error.contains("MONOBANK_USER_AGENT"));
            assert!(!error.contains("private"));
            assert!(!error.contains("hidden"));
        }
    }

    #[test]
    fn each_field_reads_its_own_variable() {
        let env = Env::from_iter([
            (PERSONAL_TOKEN, "p"),
            (ACQUIRING_TOKEN, "a"),
            (ACQUIRING_TEST_TOKEN, "t"),
            (BUSINESS_TOKEN, "b"),
            (INSTALLMENT_STORE_ID, "store"),
            (INSTALLMENT_SECRET, "s"),
            (CORPORATE_KEY_FILE, "corporate.pem"),
            (OPENBANKING_CERT_FILE, "qwac.pem"),
            (OPENBANKING_KEY_FILE, "qwac.key"),
            (OPENBANKING_ENVIRONMENT, "stage"),
            (OPENBANKING_ROOT_CERT_FILE, "root.pem"),
            (PERSONAL_WEBHOOK_PATH_SECRET, "pp"),
            (ACQUIRING_WEBHOOK_PATH_SECRET, "ap"),
            (BUSINESS_WEBHOOK_LOGIN, "bl"),
            (BUSINESS_WEBHOOK_TOKEN_SECRET, "bs"),
            (BUSINESS_WEBHOOK_PREVIOUS_LOGIN, "bpl"),
            (BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET, "bps"),
            (BUSINESS_WEBHOOK_SIGNING_SECRET, "bw"),
            (BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET, "bpw"),
        ]);
        let config = MonobankConfig::from_env(&env);
        assert_eq!(
            exposed(config.business_webhook_signing_secret.as_ref()),
            Some("bw")
        );
        assert_eq!(
            exposed(config.business_webhook_previous_signing_secret.as_ref()),
            Some("bpw")
        );
        assert_eq!(exposed(config.business_webhook_login.as_ref()), Some("bl"));
        assert_eq!(
            exposed(config.business_webhook_token_secret.as_ref()),
            Some("bs")
        );
        assert_eq!(
            exposed(config.business_webhook_previous_login.as_ref()),
            Some("bpl")
        );
        assert_eq!(
            exposed(config.business_webhook_previous_token_secret.as_ref()),
            Some("bps")
        );
        assert_eq!(config.corporate_key_file.as_deref(), Some("corporate.pem"));
        assert_eq!(config.openbanking_cert_file.as_deref(), Some("qwac.pem"));
        assert_eq!(config.openbanking_key_file.as_deref(), Some("qwac.key"));
        assert_eq!(config.openbanking_environment.as_deref(), Some("stage"));
        assert_eq!(
            config.openbanking_root_cert_file.as_deref(),
            Some("root.pem")
        );
        assert_eq!(exposed(config.personal_token.as_ref()), Some("p"));
        assert_eq!(exposed(config.acquiring_test_token.as_ref()), Some("t"));
        assert_eq!(
            exposed(config.personal_webhook_path_secret.as_ref()),
            Some("pp")
        );
        assert_eq!(
            exposed(config.acquiring_webhook_path_secret.as_ref()),
            Some("ap")
        );
        assert_eq!(exposed(config.acquiring_token.as_ref()), Some("a"));
        assert_eq!(exposed(config.business_token.as_ref()), Some("b"));
        assert_eq!(config.installment_store_id.as_deref(), Some("store"));
        assert_eq!(exposed(config.installment_secret.as_ref()), Some("s"));
        assert!(env.validate().is_ok());
    }

    #[test]
    fn no_variable_falls_back_to_another() {
        let env = Env::from_iter([(PERSONAL_TOKEN, "personal")]);
        let config = MonobankConfig::from_env(&env);
        assert_eq!(exposed(config.personal_token.as_ref()), Some("personal"));
        assert_eq!(exposed(config.acquiring_token.as_ref()), None);
        assert_eq!(exposed(config.acquiring_test_token.as_ref()), None);
        assert_eq!(exposed(config.business_token.as_ref()), None);
    }

    #[test]
    fn debug_masks_the_secrets() {
        let env = Env::from_iter([
            (PERSONAL_TOKEN, "personal-secret"),
            (ACQUIRING_TOKEN, "acquiring-secret"),
            (ACQUIRING_TEST_TOKEN, "acquiring-test-secret"),
            (INSTALLMENT_SECRET, "installment-secret"),
            (PERSONAL_WEBHOOK_PATH_SECRET, "personal-path-secret"),
            (ACQUIRING_WEBHOOK_PATH_SECRET, "acquiring-path-secret"),
            (
                BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET,
                "business-previous-signing-secret",
            ),
            (BUSINESS_WEBHOOK_LOGIN, "business-login-secret"),
            (BUSINESS_WEBHOOK_TOKEN_SECRET, "business-token-secret"),
            (
                BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
                "business-previous-login-secret",
            ),
            (
                BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
                "business-previous-token-secret",
            ),
        ]);
        let shown = format!("{:?}", MonobankConfig::from_env(&env));
        for value in [
            "business-previous-signing-secret",
            "business-login-secret",
            "business-token-secret",
            "business-previous-login-secret",
            "business-previous-token-secret",
            "personal-secret",
            "acquiring-secret",
            "acquiring-test-secret",
            "installment-secret",
            "personal-path-secret",
            "acquiring-path-secret",
        ] {
            assert!(!shown.contains(value), "{shown}");
        }
        assert!(shown.contains("***"), "{shown}");
    }

    #[test]
    fn usable_needs_more_than_spaces() {
        assert!(usable(Some("x")));
        assert!(!usable(Some(" \t")));
        assert!(!usable(None));
    }

    #[cfg(feature = "personal")]
    #[test]
    fn a_blank_token_is_named() {
        let env = Env::from_iter([(PERSONAL_TOKEN, "   ")]);
        let error = MonobankConfig::from_env(&env).check().unwrap_err();
        assert!(
            error.starts_with("MONOBANK_PERSONAL_TOKEN is set but blank"),
            "{error}"
        );
    }

    #[cfg(feature = "acquiring")]
    #[test]
    fn the_personal_token_in_the_acquiring_slot_is_refused() {
        let env = Env::from_iter([
            (PERSONAL_TOKEN, "the-same-token"),
            (ACQUIRING_TOKEN, "the-same-token"),
        ]);
        let error = MonobankConfig::from_env(&env).check().unwrap_err();
        assert!(
            error.starts_with("MONOBANK_ACQUIRING_TOKEN equals MONOBANK_PERSONAL_TOKEN"),
            "{error}"
        );
        assert!(!error.contains("the-same-token"), "{error}");

        // The way out the message offers.
        assert!(error.contains(ACQUIRING_TEST_TOKEN), "{error}");

        let env = Env::from_iter([(ACQUIRING_TOKEN, "merchant-token")]);
        assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
        let env = Env::from_iter([(PERSONAL_TOKEN, "a"), (ACQUIRING_TOKEN, "b")]);
        assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
    }

    #[cfg(feature = "acquiring")]
    #[test]
    fn each_acquiring_variable_alone_is_accepted() {
        let env = Env::from_iter([(ACQUIRING_TOKEN, "merchant-token")]);
        assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
        let env = Env::from_iter([(ACQUIRING_TEST_TOKEN, "test-token")]);
        assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
    }

    #[cfg(feature = "acquiring")]
    #[test]
    fn both_acquiring_tokens_are_refused_without_their_values() {
        let env = Env::from_iter([
            (ACQUIRING_TOKEN, "merchant-token-value"),
            (ACQUIRING_TEST_TOKEN, "test-token-value"),
        ]);
        let error = MonobankConfig::from_env(&env).check().unwrap_err();
        assert!(
            error.starts_with(
                "MONOBANK_ACQUIRING_TOKEN and MONOBANK_ACQUIRING_TEST_TOKEN are both set: \
                 set one of them"
            ),
            "{error}"
        );
        assert!(!error.contains("-token-value"), "{error}");
    }

    /// A test token is the personal token: that equality is what it is, and is allowed.
    #[cfg(feature = "acquiring")]
    #[test]
    fn a_test_token_equal_to_the_personal_token_is_accepted() {
        let env = Env::from_iter([
            (PERSONAL_TOKEN, "the-same-token"),
            (ACQUIRING_TEST_TOKEN, "the-same-token"),
        ]);
        assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
    }

    #[cfg(feature = "acquiring")]
    #[test]
    fn a_blank_test_token_is_named() {
        let env = Env::from_iter([(ACQUIRING_TEST_TOKEN, "  ")]);
        let error = MonobankConfig::from_env(&env).check().unwrap_err();
        assert!(
            error.starts_with("MONOBANK_ACQUIRING_TEST_TOKEN is set but blank"),
            "{error}"
        );
    }

    #[test]
    fn a_path_secret_needs_32_characters_of_the_allowed_set() {
        assert!(valid_path_secret(&"a".repeat(32)));
        assert!(valid_path_secret(
            "AZaz09-_AZaz09-_AZaz09-_AZaz09-_AZaz09-_xyz"
        ));
        assert!(!valid_path_secret(&"a".repeat(31)));
        assert!(!valid_path_secret(""));
        for forbidden in ['/', '{', '}', '%', '+', '=', '.', ' ', 'ї'] {
            let secret = format!("{}{forbidden}", "a".repeat(32));
            assert!(!valid_path_secret(&secret), "{secret}");
        }
    }

    #[cfg(feature = "personal")]
    #[test]
    fn a_wrong_path_secret_is_named_and_not_quoted() {
        for value in ["short-path-secret", &format!("{}/", "a".repeat(40))] {
            let env = Env::from_iter([(PERSONAL_WEBHOOK_PATH_SECRET, value)]);
            let error = MonobankConfig::from_env(&env).check().unwrap_err();
            assert!(
                error.starts_with("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET must be at least 32"),
                "{error}"
            );
            assert!(!error.contains(value), "{error}");
        }
        let env = Env::from_iter([(PERSONAL_WEBHOOK_PATH_SECRET, "a".repeat(32))]);
        assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
    }

    #[cfg(feature = "installment")]
    #[test]
    fn half_of_the_installment_pair_is_named() {
        let env = Env::from_iter([(INSTALLMENT_STORE_ID, "store")]);
        let error = MonobankConfig::from_env(&env).check().unwrap_err();
        assert!(
            error.starts_with("MONOBANK_INSTALLMENT_SECRET is not set"),
            "{error}"
        );

        let env = Env::from_iter([(INSTALLMENT_SECRET, "secret-value")]);
        let error = MonobankConfig::from_env(&env).check().unwrap_err();
        assert!(
            error.starts_with("MONOBANK_INSTALLMENT_STORE_ID is not set"),
            "{error}"
        );
        assert!(!error.contains("secret-value"));
    }

    #[cfg(feature = "corporate")]
    #[test]
    fn a_blank_key_path_is_named() {
        let env = Env::from_iter([(CORPORATE_KEY_FILE, "  ")]);
        let error = MonobankConfig::from_env(&env).check().unwrap_err();
        assert!(
            error.starts_with("MONOBANK_CORPORATE_KEY_FILE is set but blank"),
            "{error}"
        );
        let env = Env::from_iter([(CORPORATE_KEY_FILE, "storage/corporate.pem")]);
        assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
    }

    #[cfg(feature = "openbanking")]
    #[test]
    fn half_of_the_open_banking_config_is_named() {
        let cases = [
            (
                vec![(OPENBANKING_CERT_FILE, "qwac.pem")],
                "MONOBANK_OPENBANKING_KEY_FILE is not set: MONOBANK_OPENBANKING_CERT_FILE is",
            ),
            (
                vec![(OPENBANKING_KEY_FILE, "qwac.key")],
                "MONOBANK_OPENBANKING_CERT_FILE is not set: MONOBANK_OPENBANKING_KEY_FILE is",
            ),
            (
                vec![(OPENBANKING_ENVIRONMENT, "stage")],
                "MONOBANK_OPENBANKING_CERT_FILE and MONOBANK_OPENBANKING_KEY_FILE are not \
                 set: MONOBANK_OPENBANKING_ENVIRONMENT is",
            ),
            (
                vec![(OPENBANKING_ROOT_CERT_FILE, "root.pem")],
                "MONOBANK_OPENBANKING_CERT_FILE and MONOBANK_OPENBANKING_KEY_FILE are not \
                 set: MONOBANK_OPENBANKING_ROOT_CERT_FILE is",
            ),
        ];
        for (variables, expected) in cases {
            let error = MonobankConfig::from_env(&Env::from_iter(variables))
                .check()
                .unwrap_err();
            assert!(error.starts_with(expected), "{error}");
        }

        let whole = [
            (OPENBANKING_CERT_FILE, "qwac.pem"),
            (OPENBANKING_KEY_FILE, "qwac.key"),
        ];
        assert_eq!(
            MonobankConfig::from_env(&Env::from_iter(whole)).check(),
            Ok(())
        );
        let with_options = [
            (OPENBANKING_CERT_FILE, "qwac.pem"),
            (OPENBANKING_KEY_FILE, "qwac.key"),
            (OPENBANKING_ENVIRONMENT, "stage"),
            (OPENBANKING_ROOT_CERT_FILE, "root.pem"),
        ];
        assert_eq!(
            MonobankConfig::from_env(&Env::from_iter(with_options)).check(),
            Ok(())
        );
    }

    #[cfg(feature = "openbanking")]
    #[test]
    fn the_open_banking_environment_is_production_or_stage() {
        for environment in ["production", "stage"] {
            let env = Env::from_iter([
                (OPENBANKING_CERT_FILE, "qwac.pem"),
                (OPENBANKING_KEY_FILE, "qwac.key"),
                (OPENBANKING_ENVIRONMENT, environment),
            ]);
            assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
        }
        for wrong in ["prod", "Stage", "sandbox", "https://example.com"] {
            let env = Env::from_iter([
                (OPENBANKING_CERT_FILE, "qwac.pem"),
                (OPENBANKING_KEY_FILE, "qwac.key"),
                (OPENBANKING_ENVIRONMENT, wrong),
            ]);
            let error = MonobankConfig::from_env(&env).check().unwrap_err();
            assert_eq!(
                error, "MONOBANK_OPENBANKING_ENVIRONMENT must be production or stage",
                "{error}"
            );
        }
    }

    #[test]
    fn the_test_token_in_production_is_a_warning_not_an_error() {
        let env = Env::from_iter([(ACQUIRING_TEST_TOKEN, "test-token")]);
        let config = MonobankConfig::from_env(&env);
        assert_eq!(
            config.test_token_in_production(true),
            cfg!(feature = "acquiring")
        );
        assert!(!config.test_token_in_production(false));
        assert!(config.check().is_ok());

        let config = MonobankConfig::from_env(&Env::from_iter([(ACQUIRING_TOKEN, "merchant")]));
        assert!(!config.test_token_in_production(true));
    }

    /// 32 bytes, the shortest token secret the endpoint takes.
    const TOKEN_SECRET: &str = "0123456789abcdef0123456789abcdef";

    fn token_config(pairs: &[(&'static str, &'static str)]) -> MonobankConfig {
        MonobankConfig::from_env(&Env::from_iter(pairs.iter().copied()))
    }

    #[test]
    fn the_token_credentials_come_in_pairs() {
        if !cfg!(feature = "business") {
            return;
        }
        for (set, value, missing) in [
            (
                BUSINESS_WEBHOOK_LOGIN,
                "shop",
                BUSINESS_WEBHOOK_TOKEN_SECRET,
            ),
            (
                BUSINESS_WEBHOOK_TOKEN_SECRET,
                TOKEN_SECRET,
                BUSINESS_WEBHOOK_LOGIN,
            ),
        ] {
            let error = token_config(&[(set, value)]).check().unwrap_err();
            assert!(
                error.starts_with(&format!("{missing} is not set")),
                "{error}"
            );
            assert!(error.contains(set), "{error}");
            assert!(!error.contains(value), "{error}");
        }
        let current = [
            (BUSINESS_WEBHOOK_LOGIN, "shop"),
            (BUSINESS_WEBHOOK_TOKEN_SECRET, TOKEN_SECRET),
        ];
        for (set, value, missing) in [
            (
                BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
                "old-shop",
                BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
            ),
            (
                BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
                TOKEN_SECRET,
                BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
            ),
        ] {
            let mut pairs = current.to_vec();
            pairs.push((set, value));
            let error = token_config(&pairs).check().unwrap_err();
            assert!(
                error.starts_with(&format!("{missing} is not set")),
                "{error}"
            );
        }
    }

    #[test]
    fn the_previous_pair_needs_the_current_one() {
        if !cfg!(feature = "business") {
            return;
        }
        let error = token_config(&[
            (BUSINESS_WEBHOOK_PREVIOUS_LOGIN, "old-shop"),
            (BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET, TOKEN_SECRET),
        ])
        .check()
        .unwrap_err();
        assert!(
            error.starts_with(&format!(
                "{BUSINESS_WEBHOOK_LOGIN} and {BUSINESS_WEBHOOK_TOKEN_SECRET} are not set"
            )),
            "{error}"
        );
    }

    #[test]
    fn a_token_secret_shorter_than_32_bytes_stops_the_start() {
        if !cfg!(feature = "business") {
            return;
        }
        let short = &TOKEN_SECRET[1..];
        let error = token_config(&[
            (BUSINESS_WEBHOOK_LOGIN, "shop"),
            (BUSINESS_WEBHOOK_TOKEN_SECRET, short),
        ])
        .check()
        .unwrap_err();
        // The rule and its words are monobank-business's; the package names the variable.
        assert!(
            error.starts_with(&format!(
                "{BUSINESS_WEBHOOK_TOKEN_SECRET} is refused by the token endpoint: the token \
                 secret is shorter than 32 bytes"
            )),
            "{error}"
        );
        assert!(!error.contains(short), "{error}");

        let error = token_config(&[
            (BUSINESS_WEBHOOK_LOGIN, "shop"),
            (BUSINESS_WEBHOOK_TOKEN_SECRET, TOKEN_SECRET),
            (BUSINESS_WEBHOOK_PREVIOUS_LOGIN, "old-shop"),
            (BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET, short),
        ])
        .check()
        .unwrap_err();
        assert!(
            error.starts_with(&format!(
                "{BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET} is refused by the token endpoint: \
                 the token secret is shorter than 32 bytes"
            )),
            "{error}"
        );
    }

    #[cfg(feature = "business")]
    #[test]
    fn each_refused_pair_names_its_own_variable() {
        let secret = |value: &str| Some(Secret::new(value.to_owned()));
        let short = &TOKEN_SECRET[1..];
        for (login, token_secret, login_refused, problem) in [
            ("", TOKEN_SECRET, true, "the login is empty"),
            ("shop", "", false, "the token secret is empty"),
            (
                "shop",
                short,
                false,
                "the token secret is shorter than 32 bytes",
            ),
        ] {
            // Past `check`, which refuses a blank variable before it asks the endpoint's
            // rules, and set directly, as an empty variable reads as unset.
            let current = MonobankConfig {
                business_webhook_login: secret(login),
                business_webhook_token_secret: secret(token_secret),
                ..token_config(&[])
            };
            let previous = MonobankConfig {
                business_webhook_previous_login: secret(login),
                business_webhook_previous_token_secret: secret(token_secret),
                ..token_config(&[
                    (BUSINESS_WEBHOOK_LOGIN, "shop"),
                    (BUSINESS_WEBHOOK_TOKEN_SECRET, TOKEN_SECRET),
                ])
            };
            for (config, login_name, secret_name) in [
                (
                    current,
                    BUSINESS_WEBHOOK_LOGIN,
                    BUSINESS_WEBHOOK_TOKEN_SECRET,
                ),
                (
                    previous,
                    BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
                    BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
                ),
            ] {
                let name = if login_refused {
                    login_name
                } else {
                    secret_name
                };
                let error = config.check_token_endpoint().unwrap_err();
                assert!(
                    error.starts_with(&format!(
                        "{name} is refused by the token endpoint: {problem}"
                    )),
                    "{error}"
                );
                assert_eq!(error.contains("openssl rand"), !login_refused, "{error}");
            }
        }
    }

    #[cfg(feature = "business")]
    #[test]
    fn whole_pairs_are_fine_and_give_the_credentials() {
        let config = token_config(&[
            (BUSINESS_WEBHOOK_LOGIN, "shop"),
            (BUSINESS_WEBHOOK_TOKEN_SECRET, TOKEN_SECRET),
            (BUSINESS_WEBHOOK_PREVIOUS_LOGIN, "old-shop"),
            (BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET, TOKEN_SECRET),
        ]);
        assert!(config.check().is_ok());
        assert_eq!(config.token_pairs().len(), 2);
        assert_eq!(token_config(&[]).token_pairs().len(), 0);
        let current = token_config(&[
            (BUSINESS_WEBHOOK_LOGIN, "shop"),
            (BUSINESS_WEBHOOK_TOKEN_SECRET, TOKEN_SECRET),
        ]);
        assert!(current.check().is_ok());
        assert_eq!(current.token_pairs().len(), 1);
    }

    #[test]
    fn a_blank_token_credential_stops_the_start() {
        if !cfg!(feature = "business") {
            return;
        }
        for name in [
            BUSINESS_WEBHOOK_LOGIN,
            BUSINESS_WEBHOOK_TOKEN_SECRET,
            BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
            BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
        ] {
            let error = token_config(&[(name, "  ")]).check().unwrap_err();
            assert!(
                error.contains(&format!("{name} is set but blank")),
                "{error}"
            );
        }
    }

    #[test]
    fn the_previous_signing_secret_needs_the_current_one() {
        if !cfg!(feature = "business") {
            return;
        }
        let error = token_config(&[(BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET, "old-signing")])
            .check()
            .unwrap_err();
        assert!(
            error.starts_with(&format!("{BUSINESS_WEBHOOK_SIGNING_SECRET} is not set")),
            "{error}"
        );
        assert!(
            error.contains(BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET),
            "{error}"
        );
        assert!(!error.contains("old-signing"), "{error}");
    }

    #[test]
    fn a_blank_previous_signing_secret_stops_the_start() {
        if !cfg!(feature = "business") {
            return;
        }
        let error = token_config(&[
            (BUSINESS_WEBHOOK_SIGNING_SECRET, "new-signing"),
            (BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET, "  "),
        ])
        .check()
        .unwrap_err();
        assert!(
            error.starts_with(&format!(
                "{BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET} is set but blank"
            )),
            "{error}"
        );
    }

    #[test]
    fn a_previous_signing_secret_equal_to_the_current_one_stops_the_start() {
        if !cfg!(feature = "business") {
            return;
        }
        let error = token_config(&[
            (BUSINESS_WEBHOOK_SIGNING_SECRET, "same-signing"),
            (BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET, "same-signing"),
        ])
        .check()
        .unwrap_err();
        assert!(
            error.starts_with(&format!(
                "{BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET} equals \
                 {BUSINESS_WEBHOOK_SIGNING_SECRET}"
            )),
            "{error}"
        );
        assert!(!error.contains("same-signing"), "{error}");
    }

    #[test]
    fn two_signing_secrets_need_no_previous_token_pair() {
        let config = token_config(&[
            (BUSINESS_WEBHOOK_SIGNING_SECRET, "new-signing"),
            (BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET, "old-signing"),
        ]);
        assert_eq!(config.check(), Ok(()));
    }

    #[test]
    fn nothing_set_is_fine() {
        let config = MonobankConfig::from_env(&Env::default());
        assert!(config.check().is_ok());
        assert!(config.unused().is_empty());
    }

    #[test]
    fn a_variable_without_its_feature_is_listed() {
        let env = Env::from_iter([
            (PERSONAL_TOKEN, "p"),
            (ACQUIRING_TOKEN, "a"),
            (ACQUIRING_TEST_TOKEN, "t"),
            (BUSINESS_TOKEN, "b"),
            (BUSINESS_WEBHOOK_SIGNING_SECRET, "bw"),
            (BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET, "bpw"),
            (INSTALLMENT_STORE_ID, "s"),
            (INSTALLMENT_SECRET, "x"),
            (CORPORATE_KEY_FILE, "c"),
            (OPENBANKING_CERT_FILE, "o"),
            (OPENBANKING_KEY_FILE, "k"),
            (OPENBANKING_ENVIRONMENT, "stage"),
            (OPENBANKING_ROOT_CERT_FILE, "r"),
            (PERSONAL_WEBHOOK_PATH_SECRET, "pp"),
            (ACQUIRING_WEBHOOK_PATH_SECRET, "ap"),
            (BUSINESS_WEBHOOK_LOGIN, "bl"),
            (BUSINESS_WEBHOOK_TOKEN_SECRET, "bs"),
            (BUSINESS_WEBHOOK_PREVIOUS_LOGIN, "bpl"),
            (BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET, "bps"),
        ]);
        let mut expected = Vec::new();
        if !cfg!(feature = "personal") {
            expected.push((PERSONAL_TOKEN, "personal"));
        }
        if !cfg!(feature = "acquiring") {
            expected.push((ACQUIRING_TOKEN, "acquiring"));
            expected.push((ACQUIRING_TEST_TOKEN, "acquiring"));
        }
        if !cfg!(feature = "business") {
            expected.push((BUSINESS_TOKEN, "business"));
            expected.push((BUSINESS_WEBHOOK_SIGNING_SECRET, "business"));
            expected.push((BUSINESS_WEBHOOK_PREVIOUS_SIGNING_SECRET, "business"));
            for name in [
                BUSINESS_WEBHOOK_LOGIN,
                BUSINESS_WEBHOOK_TOKEN_SECRET,
                BUSINESS_WEBHOOK_PREVIOUS_LOGIN,
                BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET,
            ] {
                expected.push((name, "business"));
            }
        }
        if !cfg!(feature = "installment") {
            expected.push((INSTALLMENT_STORE_ID, "installment"));
            expected.push((INSTALLMENT_SECRET, "installment"));
        }
        if !cfg!(feature = "corporate") {
            expected.push((CORPORATE_KEY_FILE, "corporate"));
        }
        if !cfg!(feature = "openbanking") {
            for name in [
                OPENBANKING_CERT_FILE,
                OPENBANKING_KEY_FILE,
                OPENBANKING_ENVIRONMENT,
                OPENBANKING_ROOT_CERT_FILE,
            ] {
                expected.push((name, "openbanking"));
            }
        }
        if !cfg!(feature = "personal") {
            expected.push((PERSONAL_WEBHOOK_PATH_SECRET, "personal"));
        }
        if !cfg!(feature = "acquiring") {
            expected.push((ACQUIRING_WEBHOOK_PATH_SECRET, "acquiring"));
        }
        assert_eq!(MonobankConfig::from_env(&env).unused(), expected);
    }
}
