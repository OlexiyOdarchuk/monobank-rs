//! The credentials, read from `MONOBANK_*` environment variables.

use laravel::config::Section;
use monobank::Secret;

/// The monobank credentials of the app, one environment variable each.
///
/// Every field is optional: an app sets only the APIs it uses, and the provider
/// registers a client only when all of its variables are set. No variable falls back to
/// another. In particular the acquiring test token (the personal token from
/// <https://api.monobank.ua/>) is never taken from `MONOBANK_PERSONAL_TOKEN`, and the app
/// refuses to start when `MONOBANK_ACQUIRING_TOKEN` equals it: that is a test token in
/// the production slot, and its invoices take no money.
///
/// | Field | Variable | Client |
/// |---|---|---|
/// | [`personal_token`](Self::personal_token) | `MONOBANK_PERSONAL_TOKEN` | `monobank::personal::Client` |
/// | [`acquiring_token`](Self::acquiring_token) | `MONOBANK_ACQUIRING_TOKEN` | `monobank::acquiring::Client` |
/// | [`business_token`](Self::business_token) | `MONOBANK_BUSINESS_TOKEN` | `monobank::business::Client` |
/// | [`installment_store_id`](Self::installment_store_id), [`installment_secret`](Self::installment_secret) | `MONOBANK_INSTALLMENT_STORE_ID`, `MONOBANK_INSTALLMENT_SECRET` | `monobank::installment::Client` |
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
    /// The personal API token (`X-Token`), from <https://api.monobank.ua/>.
    #[env("MONOBANK_PERSONAL_TOKEN")]
    pub personal_token: Option<Secret>,

    /// The acquiring merchant token (`X-Token`), from the business cabinet. The test token
    /// from <https://api.monobank.ua/> works here too while `MONOBANK_PERSONAL_TOKEN` is
    /// unset; its own variable, `MONOBANK_ACQUIRING_TEST_TOKEN`, is issue #94.
    #[env("MONOBANK_ACQUIRING_TOKEN")]
    pub acquiring_token: Option<Secret>,

    /// The corp-api token (`X-Token`) of a legal entity or sole proprietor.
    #[env("MONOBANK_BUSINESS_TOKEN")]
    pub business_token: Option<Secret>,

    /// The store id of Покупка частинами (`store-id`), given by the bank with the secret.
    #[env("MONOBANK_INSTALLMENT_STORE_ID")]
    pub installment_store_id: Option<String>,

    /// The secret of Покупка частинами that signs requests and the bank's callbacks.
    #[env("MONOBANK_INSTALLMENT_SECRET")]
    pub installment_secret: Option<Secret>,
}

// The names again, for the messages of the startup checks: `#[env(..)]` takes only
// literals. A test reads each one through `from_env`, so they cannot drift apart.
pub(crate) const PERSONAL_TOKEN: &str = "MONOBANK_PERSONAL_TOKEN";
pub(crate) const ACQUIRING_TOKEN: &str = "MONOBANK_ACQUIRING_TOKEN";
pub(crate) const BUSINESS_TOKEN: &str = "MONOBANK_BUSINESS_TOKEN";
pub(crate) const INSTALLMENT_STORE_ID: &str = "MONOBANK_INSTALLMENT_STORE_ID";
pub(crate) const INSTALLMENT_SECRET: &str = "MONOBANK_INSTALLMENT_SECRET";

/// Whether a credential is there and not only spaces. Laravel already reads an empty
/// variable as unset; spaces pass its check and would fail every call to the bank.
pub(crate) fn usable(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.trim().is_empty())
}

pub(crate) fn exposed(secret: Option<&Secret>) -> Option<&str> {
    secret.map(Secret::expose_secret)
}

impl MonobankConfig {
    /// Checks the variables of the APIs that are compiled in, and names the first wrong
    /// one: blank, one half of the installment pair without the other, or the personal
    /// token in the acquiring slot. It never quotes a value.
    pub(crate) fn check(&self) -> Result<(), String> {
        let installment = cfg!(feature = "installment");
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
                cfg!(feature = "business"),
                BUSINESS_TOKEN,
                exposed(self.business_token.as_ref()),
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
        ];
        for (compiled_in, name, value) in credentials {
            if compiled_in && value.is_some() && !usable(value) {
                return Err(format!(
                    "{name} is set but blank: set the credential, or remove the variable"
                ));
            }
        }

        // The maintainer's decision of 2026-12-17 (plans/acquiring-test-mode.md, item 3):
        // the shop would hand out goods for payments that took no money.
        if cfg!(feature = "acquiring")
            && self.acquiring_token.is_some()
            && exposed(self.acquiring_token.as_ref()) == exposed(self.personal_token.as_ref())
        {
            return Err(format!(
                "{ACQUIRING_TOKEN} equals {PERSONAL_TOKEN}: that is a test token in the \
                 production slot, and its invoices would take no money. Put the merchant \
                 token from the business cabinet into {ACQUIRING_TOKEN}"
            ));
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

    /// The variables that are set while the feature that reads them is off, with that
    /// feature: the app may expect a client that is not there.
    pub(crate) fn unused(&self) -> Vec<(&'static str, &'static str)> {
        let installment = cfg!(feature = "installment");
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
                cfg!(feature = "business"),
                BUSINESS_TOKEN,
                "business",
                self.business_token.is_some(),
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
        ]
        .into_iter()
        .filter(|(compiled_in, _, _, set)| *set && !compiled_in)
        .map(|(_, name, feature, _)| (name, feature))
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use laravel::config::Env;

    use super::*;

    #[test]
    fn each_field_reads_its_own_variable() {
        let env = Env::from_iter([
            (PERSONAL_TOKEN, "p"),
            (ACQUIRING_TOKEN, "a"),
            (BUSINESS_TOKEN, "b"),
            (INSTALLMENT_STORE_ID, "store"),
            (INSTALLMENT_SECRET, "s"),
        ]);
        let config = MonobankConfig::from_env(&env);
        assert_eq!(exposed(config.personal_token.as_ref()), Some("p"));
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
        assert_eq!(exposed(config.business_token.as_ref()), None);
    }

    #[test]
    fn debug_masks_the_secrets() {
        let env = Env::from_iter([
            (PERSONAL_TOKEN, "personal-secret"),
            (ACQUIRING_TOKEN, "acquiring-secret"),
            (INSTALLMENT_SECRET, "installment-secret"),
        ]);
        let shown = format!("{:?}", MonobankConfig::from_env(&env));
        for value in ["personal-secret", "acquiring-secret", "installment-secret"] {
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

        let env = Env::from_iter([(ACQUIRING_TOKEN, "test-token")]);
        assert_eq!(MonobankConfig::from_env(&env).check(), Ok(()));
        let env = Env::from_iter([(PERSONAL_TOKEN, "a"), (ACQUIRING_TOKEN, "b")]);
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
            (BUSINESS_TOKEN, "b"),
            (INSTALLMENT_STORE_ID, "s"),
            (INSTALLMENT_SECRET, "x"),
        ]);
        let mut expected = Vec::new();
        if !cfg!(feature = "personal") {
            expected.push((PERSONAL_TOKEN, "personal"));
        }
        if !cfg!(feature = "acquiring") {
            expected.push((ACQUIRING_TOKEN, "acquiring"));
        }
        if !cfg!(feature = "business") {
            expected.push((BUSINESS_TOKEN, "business"));
        }
        if !cfg!(feature = "installment") {
            expected.push((INSTALLMENT_STORE_ID, "installment"));
            expected.push((INSTALLMENT_SECRET, "installment"));
        }
        assert_eq!(MonobankConfig::from_env(&env).unused(), expected);
    }
}
