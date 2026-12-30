//! `MONOBANK_USER_AGENT` reaches every client the provider makes. The clients have the
//! bank's real addresses, so no request is sent to read the header. Instead each client is
//! built with a name its builder refuses: a client that is built all the same never got
//! the name. (monobank-core's tests check that the name a builder gets is the header.)

#![cfg(all(
    feature = "personal",
    feature = "acquiring",
    feature = "business",
    feature = "installment",
    feature = "corporate",
    feature = "openbanking"
))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::sync::{Arc, Mutex};

use laravel::container::Container;
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::testing::prelude::*;
use monobank_laravel::MonobankServiceProvider;
use support::{CORPORATE_KEY, OPENBANKING_CERT, OPENBANKING_KEY, VARIABLES, boot_error, write};

/// What became of each client: its name, and the error of building it.
type Outcomes = Arc<Mutex<Vec<(&'static str, Option<String>)>>>;

/// Asks for every client in its own `boot`. Added before `MonobankServiceProvider`, it
/// runs before that provider's checks stop the start.
struct Probe(Outcomes);

impl ServiceProvider for Probe {
    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        macro_rules! ask {
            ($($client:ty),* $(,)?) => {$(
                let error = app.resolve::<$client>().await.err().map(|e| format!("{e:#}"));
                self.0.lock().unwrap().push((stringify!($client), error));
            )*};
        }
        ask!(
            monobank::personal::Client,
            monobank::personal::PublicClient,
            monobank::acquiring::Client,
            monobank::business::Client,
            monobank::installment::Client,
            monobank::corporate::Client,
            monobank::openbanking::Client,
        );
        Ok(())
    }
}

/// An app with the credentials of every API, `acquiring` naming the variable of the
/// acquiring token.
fn every_client(test: &str, acquiring: &'static str, name: &str) -> (ApplicationBuilder, Outcomes) {
    let outcomes = Outcomes::default();
    let probe = Arc::clone(&outcomes);
    let app = Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_envs([
            ("MONOBANK_PERSONAL_TOKEN", "personal-token".to_owned()),
            (acquiring, "acquiring-token".to_owned()),
            ("MONOBANK_BUSINESS_TOKEN", "business-token".to_owned()),
            ("MONOBANK_INSTALLMENT_STORE_ID", "store".to_owned()),
            ("MONOBANK_INSTALLMENT_SECRET", "secret".to_owned()),
            (
                "MONOBANK_CORPORATE_KEY_FILE",
                write(test, "corporate.pem", CORPORATE_KEY),
            ),
            (
                "MONOBANK_OPENBANKING_CERT_FILE",
                write(test, "qwac.pem", OPENBANKING_CERT),
            ),
            (
                "MONOBANK_OPENBANKING_KEY_FILE",
                write(test, "qwac.key", OPENBANKING_KEY),
            ),
            ("MONOBANK_USER_AGENT", name.to_owned()),
        ])
        .with_providers(move |providers| {
            providers.add(Probe(probe));
            providers.add(MonobankServiceProvider);
        });
    (app, outcomes)
}

#[laravel::test]
async fn every_client_gets_the_name() {
    for (test, acquiring) in [
        ("ua_bad", "MONOBANK_ACQUIRING_TOKEN"),
        ("ua_bad_test", "MONOBANK_ACQUIRING_TEST_TOKEN"),
    ] {
        let (app, outcomes) = every_client(test, acquiring, "shop\tprivate");
        let error = boot_error(app).await;
        assert!(error.contains("MONOBANK_USER_AGENT"), "{error}");
        assert!(!error.contains("private"), "{error}");

        let outcomes = outcomes.lock().unwrap();
        assert_eq!(outcomes.len(), 7);
        for (client, error) in outcomes.iter() {
            let error = error
                .as_deref()
                .unwrap_or_else(|| panic!("{client} was built without the name ({acquiring})"));
            assert!(error.contains("user-agent"), "{client}: {error}");
            assert!(!error.contains("private"), "{client}: {error}");
        }
    }
}

#[laravel::test]
async fn a_good_name_builds_every_client() {
    let (app, outcomes) = every_client("ua_good", "MONOBANK_ACQUIRING_TOKEN", "shop/2.0");
    app.create().boot().await.unwrap();
    for (client, error) in outcomes.lock().unwrap().iter() {
        assert_eq!(*error, None, "{client}");
    }
}
