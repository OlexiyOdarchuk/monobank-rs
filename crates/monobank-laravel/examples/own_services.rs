//! The code of the "Your own clients in Laravel for Rust" guide on the documentation site:
//! services registered in `with_services` replace the package's defaults, because the
//! later registration of a type wins.
//!
//! ```sh
//! cargo build -p monobank-laravel --example own_services --features personal
//! ```
//!
//! CI compiles it. It is not run: it would start a web server that needs a `.env`.

#![allow(missing_docs, reason = "an example, not an API")]

use std::process::ExitCode;
use std::time::Duration;

use laravel::container::Container;
use laravel::{Application, OrAbort as _};
use monobank::personal::webhook::Receiver;
use monobank::personal::{Client, IntervalLimiter, PublicClient};
use monobank_laravel::{CacheDeduper, MonobankConfig};

/// A forward proxy of your own, which every call to the bank goes through.
const PROXY: &str = "http://proxy.internal:3128";

fn main() -> ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(monobank_laravel::MonobankServiceProvider);
        })
        .with_services(|app| {
            // region: public_client
            // The rates and the bank's key for the personal webhook route both come
            // through this client, so the route uses the proxy too. Point it only at the
            // bank or a proxy you trust: the key that checks the events comes through it.
            app.singleton(|_: Container| async {
                Ok(PublicClient::builder().proxy(PROXY).build()?)
            });
            // endregion
            // region: client
            // The personal client with one call per 60 s for the whole token, from the
            // same variable the package reads.
            app.singleton(|_: Container| async {
                let config = laravel::config();
                let token = config
                    .get::<MonobankConfig>()
                    .and_then(|monobank| monobank.personal_token.clone())
                    .or_abort(500)?;
                Ok(Client::builder(token)
                    .rate_limiter(IntervalLimiter::new(Duration::from_secs(60)))
                    .build()?)
            });
            // endregion
            // region: receiver
            // The personal webhook receiver, remembering processed events in Redis for a
            // week instead of a day in the default store.
            app.singleton(|app: Container| async move {
                let key_client = app.resolve::<PublicClient>().await?;
                let week = Duration::from_secs(7 * 24 * 60 * 60);
                let deduper =
                    CacheDeduper::new(laravel::cache::manager().store("redis")?).window(week)?;
                Ok(Receiver::builder()
                    .key_client(PublicClient::clone(&key_client))
                    .deduper(deduper)
                    .build()?)
            });
            // endregion
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhooks);
        })
        .run()
}
