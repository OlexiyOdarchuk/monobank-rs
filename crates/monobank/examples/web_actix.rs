//! The SDK in an actix-web app: a client in the app's state, the personal webhook, the
//! webhook relay's HTTP API and the corp-api (business) payment webhook, on one host.
//! `web_axum` is the same app on axum.
//!
//! ```sh
//! export MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET="$(openssl rand -base64 32 | tr '+/' '-_' | tr -d '=')"
//! export MONOBANK_PUBLIC_URL=https://relay.example   # the https address in front of port 8080
//! export MONO_RELAY_ADMIN_SECRET=...                 # at least 32 characters
//! # optional, the business webhook, all three or none: the values of your WebhookSettings
//! export MONOBANK_BUSINESS_WEBHOOK_LOGIN=... MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET=...
//! export MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET=...  # at least 32 bytes
//! cargo run -p monobank --features personal,business,actix-web --example web_actix
//! ```
//!
//! It serves http on 127.0.0.1:8080: put an https proxy or a tunnel in front of it.
//! `GET /usd` answers the bank's dollar rate; the webhook is at
//! `/webhooks/monobank/personal/<secret>`; the business payments, when set, come to
//! `/webhooks/monobank/business` and the bank gets their access token at
//! `/webhooks/monobank/business/token`; every other path is the relay's API.
//!
//! No route limits how long a request's body may take: set that limit in the proxy.

use std::env::VarError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use actix_web::{App, HttpResponse, HttpServer, web};
use monobank::business::webhook::{
    Receiver as BusinessReceiver, TokenCredentials, TokenEndpoint, WebhookEvent as BusinessEvent,
};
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

// region: business
/// Reads one variable: `std::env::var`, or a list in the tests.
type Env<'a> = &'a dyn Fn(&str) -> Result<String, VarError>;

fn var(env: Env<'_>, name: &str) -> std::io::Result<String> {
    env(name).map_err(|error| {
        std::io::Error::other(match error {
            VarError::NotPresent => format!("set {name}"),
            // Not the error's own text: that one quotes the value.
            VarError::NotUnicode(_) => format!("{name} is not valid UTF-8"),
        })
    })
}

/// `hookUrl` of the `WebhookSettings`: the bank POSTs the payments here.
const HOOK_PATH: &str = "/webhooks/monobank/business";
/// `tokenUrl`: the bank asks here for the access token it sends with each payment.
const TOKEN_PATH: &str = "/webhooks/monobank/business/token";

const LOGIN: &str = "MONOBANK_BUSINESS_WEBHOOK_LOGIN";
const TOKEN_SECRET: &str = "MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET";
const SIGNING_SECRET: &str = "MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET";

/// Both halves of the business webhook. Never mount the token endpoint alone: the bank
/// checks only `tokenUrl` when it saves the settings, and a payment answered 404 is lost.
#[derive(Clone)]
struct Business {
    tokens: TokenEndpoint,
    payments: BusinessReceiver,
}

/// The business webhook, or `None` when none of its three variables is set. Only some of
/// them, or a value that cannot be right, is an error, so the app does not start.
fn business(env: Env<'_>) -> std::io::Result<Option<Business>> {
    let unset = |name: &str| matches!(env(name), Err(VarError::NotPresent));
    if unset(LOGIN) && unset(TOKEN_SECRET) && unset(SIGNING_SECRET) {
        return Ok(None);
    }
    // The same three values as in the `WebhookSettings`.
    let login = var(env, LOGIN)?;
    let token_secret = Secret::new(var(env, TOKEN_SECRET)?);
    let signing_secret = Secret::new(var(env, SIGNING_SECRET)?);

    let tokens = TokenEndpoint::new(TokenCredentials::new(login, token_secret))
        .map_err(|error| std::io::Error::other(format!("{LOGIN}, {TOKEN_SECRET}: {error}")))?;
    // The receiver accepts the tokens this endpoint issues.
    let active = tokens.clone();
    let payments = BusinessReceiver::new(signing_secret, move || active.active_tokens())
        .map_err(|error| std::io::Error::other(format!("{SIGNING_SECRET}: {error}")))?;
    Ok(Some(Business { tokens, payments }))
}

/// Runs once per new event; the receiver has checked its token and signature. Write the
/// event to a durable queue here: after a 200 the bank does not send it again.
async fn on_payment(event: BusinessEvent) -> std::io::Result<()> {
    println!("a business event, {:?}", event.kind());
    Ok(())
}
// endregion

// region: routes
/// Everything the routes hold.
#[derive(Clone)]
struct Site {
    bank: Bank,
    personal_path: String,
    receiver: Receiver,
    business: Option<Business>,
}

impl Site {
    /// For `App::configure`. actix-web builds the app once per worker thread, so this
    /// clones what the app holds.
    fn routes(&self, config: &mut web::ServiceConfig) {
        config
            .app_data(web::Data::new(self.bank.clone()))
            .route("/usd", web::get().to(usd))
            // The bank's POSTs, checked and handled once per event.
            .service(
                self.receiver
                    .clone()
                    .into_actix_resource(&self.personal_path, on_event),
            )
            // Every path no route here takes: the relay's API (keys, targets, pull).
            .default_service(self.receiver.relay_api_actix_service());
        // The business webhook, if it is set: the token endpoint and the payments.
        if let Some(business) = self.business.clone() {
            config
                .service(business.tokens.into_actix_resource(TOKEN_PATH))
                .service(business.payments.into_actix_resource(HOOK_PATH, on_payment));
        }
    }
}
// endregion

impl Site {
    fn from_env(env: Env<'_>) -> std::io::Result<Self> {
        let personal_path = format!(
            "/webhooks/monobank/personal/{}",
            var(env, "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?
        );
        let ingress = format!("{}{personal_path}", var(env, "MONOBANK_PUBLIC_URL")?);
        let admin_secret = var(env, "MONO_RELAY_ADMIN_SECRET")?;
        let receiver = Receiver::builder()
            .relay_any_account()
            .relay_api(RelayApi::new(ingress).admin_secret(admin_secret.into()))
            .build()
            .map_err(std::io::Error::other)?;
        Ok(Self {
            bank: Bank {
                public: PublicClient::new(),
                rates: Arc::default(),
            },
            personal_path,
            receiver,
            business: business(env)?,
        })
    }
}

fn main() -> std::io::Result<()> {
    actix_web::rt::System::new().block_on(serve())
}

async fn serve() -> std::io::Result<()> {
    let site = Site::from_env(&|name| std::env::var(name))?;
    let receiver = site.receiver.clone();

    // region: serve
    let server = HttpServer::new(move || App::new().configure(|config| site.routes(config)))
        // Reading the request's head only: a pull of the relay's API may then wait
        // 25 s, which actix-web does not cut. Nor does it cut a body that comes slowly:
        // limit that in the proxy in front.
        .client_request_timeout(Duration::from_secs(5))
        // Requests in flight get this long once the server stops.
        .shutdown_timeout(30)
        // Signals are handled below, so that the relay stops first.
        .disable_signals()
        .bind(("127.0.0.1", 8080))?
        .run();
    let handle = server.handle();
    actix_web::rt::spawn(async move {
        shutdown_signal().await;
        // A waiting pull is answered 503 at once, the bank's POSTs get 503 (it delivers
        // again later) and deliveries already queued for the targets get 10 s.
        receiver.relay().shutdown(Duration::from_secs(10)).await;
        handle.stop(true).await;
    });
    server.await?;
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

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use actix_web::test::{TestRequest, call_service, init_service, read_body};

    use super::*;

    const SECRET: &str = "a-token-secret-only-for-the-tests";
    const REQUIRED: [(&str, &str); 3] = [
        (
            "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET",
            "kV2x9Qm4Tz7Lp0Rs8Wn3Yb6Hc1Jd5Fg-",
        ),
        ("MONOBANK_PUBLIC_URL", "https://relay.example"),
        (
            "MONO_RELAY_ADMIN_SECRET",
            "an-admin-secret-only-for-the-tests",
        ),
    ];
    const BUSINESS: [(&str, &str); 3] = [
        (LOGIN, "shop-webhooks"),
        (TOKEN_SECRET, SECRET),
        (SIGNING_SECRET, "a-signing-secret-only-for-the-tests"),
    ];

    /// The app with the required variables and `business`; a value of `None` is not UTF-8.
    fn site(business: &[(&str, Option<&str>)]) -> std::io::Result<Site> {
        Site::from_env(&|name| {
            if let Some((_, value)) = REQUIRED.iter().find(|(known, _)| *known == name) {
                return Ok((*value).to_owned());
            }
            match business.iter().find(|(known, _)| *known == name) {
                Some((_, Some(value))) => Ok((*value).to_owned()),
                Some((_, None)) => Err(VarError::NotUnicode(OsString::from("not-utf-8"))),
                None => Err(VarError::NotPresent),
            }
        })
    }

    fn all() -> Vec<(&'static str, Option<&'static str>)> {
        BUSINESS.map(|(name, value)| (name, Some(value))).to_vec()
    }

    fn token_request(secret: &str) -> String {
        format!(r#"{{"client_id":"shop-webhooks","client_secret":"{secret}"}}"#)
    }

    /// POSTs `body` to `path`: the answer's status, `Cache-Control` and body.
    async fn post(site: Site, path: &str, body: String) -> (u16, String, String) {
        let app = init_service(App::new().configure(|config| site.routes(config))).await;
        let request = TestRequest::post()
            .uri(path)
            .peer_addr(std::net::SocketAddr::from(([127, 0, 0, 1], 50_000)))
            .insert_header(("content-type", "application/json"))
            .set_payload(body)
            .to_request();
        let answer = call_service(&app, request).await;
        let status = answer.status().as_u16();
        let cache = answer.headers().get("cache-control");
        let cache = cache.map_or("", |value| value.to_str().unwrap()).to_owned();
        let body = read_body(answer).await;
        (status, cache, String::from_utf8(body.to_vec()).unwrap())
    }

    #[test]
    fn the_token_answer_is_200_and_not_stored() {
        actix_web::rt::System::new().block_on(async {
            let site = site(&all()).unwrap();
            let (status, cache, body) = post(site, TOKEN_PATH, token_request(SECRET)).await;
            assert_eq!(status, 200, "{body}");
            assert_eq!(cache, "no-store");
            assert!(body.contains("access_token"), "{body}");
        });
    }

    #[test]
    fn wrong_token_credentials_get_401() {
        actix_web::rt::System::new().block_on(async {
            let site = site(&all()).unwrap();
            let (status, _, body) = post(site, TOKEN_PATH, token_request("wrong")).await;
            assert_eq!(status, 401, "{body}");
        });
    }

    /// The bank takes a 404 as final too, but it means that nothing receives the payments.
    #[test]
    fn an_unsigned_payment_gets_the_receivers_401() {
        actix_web::rt::System::new().block_on(async {
            let site = site(&all()).unwrap();
            let (status, _, body) = post(site, HOOK_PATH, "{}".to_owned()).await;
            assert_eq!(status, 401, "{body}");
        });
    }

    #[test]
    fn without_the_business_variables_neither_path_is_served() {
        actix_web::rt::System::new().block_on(async {
            for path in [TOKEN_PATH, HOOK_PATH] {
                let site = site(&[]).unwrap();
                let (status, _, body) = post(site, path, token_request(SECRET)).await;
                assert_eq!(status, 404, "{path}: {body}");
            }
        });
    }

    #[test]
    fn a_half_set_business_webhook_refuses_to_start() {
        // Every choice of one or two of the three variables.
        for chosen in 1..7_u8 {
            let is_set = |i: &usize| chosen & (1 << i) != 0;
            let some: Vec<_> = (0..3).filter(is_set).map(|i| all()[i]).collect();
            let Err(error) = site(&some) else {
                panic!("started with only {some:?}");
            };
            let text = error.to_string();
            let missing = |i: &usize| !is_set(i);
            assert!(
                (0..3).filter(missing).any(|i| text.contains(BUSINESS[i].0)),
                "{text}"
            );
            assert!(BUSINESS.iter().all(|(_, v)| !text.contains(v)), "{text}");
        }
    }

    #[test]
    fn a_value_that_cannot_be_right_is_named_and_not_shown() {
        for (i, (name, _)) in BUSINESS.iter().enumerate() {
            // Not UTF-8, empty.
            for bad in [None, Some("")] {
                let mut vars = all();
                vars[i].1 = bad;
                let Err(error) = site(&vars) else {
                    panic!("started with {name} = {bad:?}");
                };
                let text = error.to_string();
                assert!(text.contains(name), "{text}");
                assert!(!text.contains("not-utf-8"), "{text}");
            }
        }
        let mut vars = all();
        vars[1].1 = Some("too-short");
        let text = site(&vars).err().unwrap().to_string();
        assert!(text.contains(TOKEN_SECRET), "{text}");
        assert!(!text.contains("too-short"), "{text}");
    }
}
