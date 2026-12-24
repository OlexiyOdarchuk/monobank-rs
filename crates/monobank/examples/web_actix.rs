//! The SDK in an actix-web app: a client in the app's state, the personal webhook, and
//! the webhook relay's HTTP API on the same host. `web_axum` is the same app on axum.
//!
//! ```sh
//! export MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
//! export MONOBANK_PUBLIC_URL=https://relay.example   # the https address in front of port 8080
//! export MONO_RELAY_ADMIN_SECRET=...                 # at least 32 characters
//! cargo run -p monobank --features actix-web --example web_actix
//! ```
//!
//! It serves http on 127.0.0.1:8080: put an https proxy or a tunnel in front of it.
//! `GET /usd` answers the bank's dollar rate; the webhook is at
//! `/webhooks/monobank/personal/<secret>`; every other path is the relay's API.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use actix_web::{App, HttpResponse, HttpServer, web};
use monobank::Currency;
use monobank::personal::webhook::relay::RelayApi;
use monobank::personal::webhook::{Receiver, WebhookEvent};
use monobank::personal::{PublicClient, Rates};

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

async fn usd(bank: web::Data<Bank>) -> HttpResponse {
    match bank.usd_sell().await {
        Ok(Some(rate)) => HttpResponse::Ok().body(format!("{rate}")),
        Ok(None) => HttpResponse::NotFound().finish(),
        Err(error) => {
            eprintln!("rates: {error}");
            HttpResponse::BadGateway().finish()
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

fn main() -> std::io::Result<()> {
    actix_web::rt::System::new().block_on(serve())
}

async fn serve() -> std::io::Result<()> {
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
    let bank = Bank {
        public: PublicClient::new(),
        rates: Arc::default(),
    };

    // region: routes
    // actix-web builds the app once per worker thread: clone what it holds into it.
    let app_receiver = receiver.clone();
    let server = HttpServer::new(move || {
        App::new()
            .app_data(web::Data::new(bank.clone()))
            .route("/usd", web::get().to(usd))
            // The bank's POSTs, checked and handled once per event.
            .service(app_receiver.clone().into_actix_resource(&path, on_event))
            // Every path no route above takes: the relay's API (keys, targets, pull).
            .default_service(app_receiver.relay_api_actix_service())
    });
    // endregion

    // region: serve
    let server = server
        // Reading the request's head only: a pull of the relay's API may then wait
        // 25 s, which actix-web does not cut.
        .client_request_timeout(Duration::from_secs(5))
        // Requests in flight get this long once the server stops.
        .shutdown_timeout(30)
        // Ctrl+C is handled below, so that the relay stops first.
        .disable_signals()
        .bind(("127.0.0.1", 8080))?
        .run();
    let handle = server.handle();
    actix_web::rt::spawn(async move {
        let _ = actix_web::rt::signal::ctrl_c().await;
        // A waiting pull is answered 503 at once, the bank's POSTs get 503 (it delivers
        // again later) and deliveries already queued for the targets get 10 s.
        receiver.relay().shutdown(Duration::from_secs(10)).await;
        handle.stop(true).await;
    });
    server.await?;
    // endregion
    Ok(())
}
