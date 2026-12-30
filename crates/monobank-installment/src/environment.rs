//! The bank's environments of the installment API.

/// Where the installment API runs: the bank's three hosts, each with its own store
/// ids and secrets.
///
/// | Environment | Host | What it is for |
/// |---|---|---|
/// | [`Production`](Self::Production) | `https://u2.monobank.com.ua` | Real orders, with the store id and secret the bank gave you. |
/// | [`Sandbox`](Self::Sandbox) | `https://u2-demo-ext.mono.st4g3.com` | First tests: no app, the answer depends on the last digit of the phone (`…1` approved, `…2` waits for the client, `…3` over the limit, `…4` waits for the store). Public test store: `test_store_with_confirm`, secret `secret_98765432--123-123`. |
/// | [`Stage`](Self::Stage) | `https://u2-ext.mono.st4g3.com` | Pre-production with the real monobank app, store `COMFY`, secret `sign_key`, and test QR codes (see the [QR cart docs](crate::qr)). |
///
/// The hosts come from the docs' "Середовища" section and go-monobank-sdk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Environment {
    /// Real orders: `https://u2.monobank.com.ua`.
    #[default]
    Production,
    /// The sandbox: `https://u2-demo-ext.mono.st4g3.com`.
    Sandbox,
    /// Pre-production with the real app: `https://u2-ext.mono.st4g3.com`.
    Stage,
}

impl Environment {
    /// The base URL of the environment.
    #[must_use]
    pub fn base_url(self) -> &'static str {
        match self {
            Self::Production => "https://u2.monobank.com.ua",
            Self::Sandbox => "https://u2-demo-ext.mono.st4g3.com",
            Self::Stage => "https://u2-ext.mono.st4g3.com",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environments_have_the_documented_hosts() {
        assert_eq!(Environment::default(), Environment::Production);
        assert_eq!(
            Environment::Production.base_url(),
            "https://u2.monobank.com.ua"
        );
        assert_eq!(
            Environment::Sandbox.base_url(),
            "https://u2-demo-ext.mono.st4g3.com"
        );
        assert_eq!(
            Environment::Stage.base_url(),
            "https://u2-ext.mono.st4g3.com"
        );
    }
}
