//! The SDK in an axum app: a client in the app's state, the personal webhook, the
//! webhook relay's HTTP API and the corp-api (business) token endpoint, on one host.
//! `web_actix` is the same app on actix-web.
//!
//! ```sh
//! export MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
//! export MONOBANK_PUBLIC_URL=https://relay.example   # the https address in front of port 8080
//! export MONO_RELAY_ADMIN_SECRET=...                 # at least 32 characters
//! # optional, the business token endpoint: the login and token secret of your WebhookSettings
//! export MONOBANK_BUSINESS_WEBHOOK_LOGIN=... MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET=...
//! cargo run -p monobank --features personal,business,axum --example web_axum
//! ```
//!
//! It serves http on 127.0.0.1:8080: put an https proxy or a tunnel in front of it.
//! `GET /usd` answers the bank's dollar rate; the webhook is at
//! `/webhooks/monobank/personal/<secret>`; the business token endpoint, when set, at
//! `/webhooks/monobank/business/token`; every other path is the relay's API.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use monobank::business::webhook::{TokenCredentials, TokenEndpoint};
use monobank::personal::webhook::relay::RelayApi;
use monobank::personal::webhook::{Receiver, WebhookEvent};
use monobank::personal::{PublicClient, Rates};
use monobank::{Currency, Secret};

// region: state
/// What the handlers share. A client is cheap to clone, and its clones share one
/// connection pool and one rate limiter: build it once, never per request.
#[derive(Clone)]
struct Bank {
    public: PublicClient,
    /// The bank updates its rates at most once in 5 minutes and answers frequent calls
    /// with 429, so the table is kept that long.
    rates: Arc<Mutex<Option<(Instant, Rates)>>>,
}

impl Bank {
    async fn usd_sell(&self) -> monobank::personal::Result<Option<f64>> {
        let cached = self
            .rates
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(300));
        let rates = match cached {
            Some((_, rates)) => rates,
            None => {
                let rates = self.public.rates().await?;
                *self.rates.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some((Instant::now(), rates.clone()));
                rates
            }
        };
        Ok(rates
            .pair(Currency::USD, Currency::UAH)
            .and_then(|row| row.rate_sell))
    }
}

async fn usd(State(bank): State<Bank>) -> Result<String, StatusCode> {
    match bank.usd_sell().await {
        Ok(Some(rate)) => Ok(format!("{rate}")),
        Ok(None) => Err(StatusCode::NOT_FOUND),
        Err(error) => {
            eprintln!("rates: {error}");
            Err(StatusCode::BAD_GATEWAY)
        }
    }
}
// endregion

/// Runs once per new event; the receiver has checked its signature.
async fn on_event(event: WebhookEvent) -> Result<(), std::convert::Infallible> {
    if let Some(event) = event.as_statement_item() {
        println!("a transaction of {} kopiyky", event.statement_item.amount);
    }
    Ok(())
}

fn var(name: &str) -> std::io::Result<String> {
    std::env::var(name).map_err(|_| std::io::Error::other(format!("set {name}")))
}

/// Where the bank asks for the business webhooks' access token.
const TOKEN_PATH: &str = "/webhooks/monobank/business/token";

/// The business token endpoint, when its credentials are set: the bank asks it for the
/// access token it then sends with the corp-api payment webhooks. The same login and
/// token secret as in the `WebhookSettings` you save; the secret is at least 32 bytes.
///
/// This is half of the business webhook flow: the events themselves go to `hookUrl`,
/// to a `monobank::business::webhook::Receiver` built with this endpoint's
/// `active_tokens`. The `business_webhook` and `webhooks_actix` examples mount both.
fn business_tokens() -> std::io::Result<Option<TokenEndpoint>> {
    let Ok(login) = std::env::var("MONOBANK_BUSINESS_WEBHOOK_LOGIN") else {
        if std::env::var_os("MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET").is_some() {
            eprintln!(
                "MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET is set without \
                 MONOBANK_BUSINESS_WEBHOOK_LOGIN: the token endpoint is not mounted"
            );
        }
        return Ok(None);
    };
    let secret = Secret::new(var("MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET")?);
    TokenEndpoint::new(TokenCredentials::new(login, secret))
        .map(Some)
        .map_err(std::io::Error::other)
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let path = format!(
        "/webhooks/monobank/personal/{}",
        var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?
    );
    let ingress = format!("{}{path}", var("MONOBANK_PUBLIC_URL")?);
    let receiver = Receiver::builder()
        .relay_any_account()
        .relay_api(RelayApi::new(ingress).admin_secret(var("MONO_RELAY_ADMIN_SECRET")?.into()))
        .build()
        .map_err(std::io::Error::other)?;
    let tokens = business_tokens()?;
    let bank = Bank {
        public: PublicClient::new(),
        rates: Arc::default(),
    };

    // region: routes
    let mut app = Router::new()
        .route("/usd", get(usd))
        .with_state(bank)
        // The bank's POSTs, checked and handled once per event.
        .nest(&path, receiver.clone().into_router(on_event));
    // The business token endpoint, if it is set: POST only, body checked.
    if let Some(tokens) = tokens {
        app = app.nest(TOKEN_PATH, tokens.into_router());
    }
    // Every path no route above takes: the relay's API (keys, targets, pull).
    let app = app.fallback_service(receiver.relay_api_router());
    // endregion

    // region: serve
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    // The client address, for the relay's limit of refused credentials. axum::serve has
    // no timeouts of its own, so a pull of the relay's API may wait its 25 s.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    // On SIGINT or SIGTERM, first the relay, so a waiting pull is answered 503 at once, the bank's
    // POSTs get 503 (it delivers again later) and deliveries already queued for the
    // targets get 10 s; then the server lets requests in flight finish.
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        receiver.relay().shutdown(Duration::from_secs(10)).await;
    })
    .await?;
    // endregion
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {},
                    _ = terminate.recv() => {},
                }
                return;
            }
            Err(error) => eprintln!("could not listen for SIGTERM: {error}"),
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
