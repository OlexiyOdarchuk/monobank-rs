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
    let problem = match env(name) {
        Ok(value) if value.trim().is_empty() => format!("{name} is empty"),
        Ok(value) => return Ok(value),
        Err(VarError::NotPresent) => format!("set {name}"),
        // Not the error's own text: that one quotes the value.
        Err(VarError::NotUnicode(_)) => format!("{name} is not valid UTF-8"),
    };
    Err(std::io::Error::other(problem))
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
    let token_secret = var(env, TOKEN_SECRET)?;
    let signing_secret = var(env, SIGNING_SECRET)?;
    if token_secret == signing_secret {
        let problem = format!("{TOKEN_SECRET} and {SIGNING_SECRET} must differ");
        return Err(std::io::Error::other(problem));
    }

    let tokens = TokenEndpoint::new(TokenCredentials::new(login, Secret::new(token_secret)))
        .map_err(|error| std::io::Error::other(format!("{LOGIN}, {TOKEN_SECRET}: {error}")))?;
    // The receiver accepts the tokens this endpoint issues.
    let active = tokens.clone();
    let payments =
        BusinessReceiver::new(Secret::new(signing_secret), move || active.active_tokens())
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

const PUBLIC_URL: &str = "MONOBANK_PUBLIC_URL";
const ADMIN_SECRET: &str = "MONO_RELAY_ADMIN_SECRET";

impl Site {
    fn from_env(env: Env<'_>) -> std::io::Result<Self> {
        let personal_path = format!(
            "/webhooks/monobank/personal/{}",
            var(env, "MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?
        );
        let ingress = format!("{}{personal_path}", var(env, PUBLIC_URL)?);
        let admin_secret = var(env, ADMIN_SECRET)?;
        let receiver = Receiver::builder()
            .relay_any_account()
            .relay_api(RelayApi::new(ingress).admin_secret(admin_secret.into()))
            // With a `state_file`, `build_async`: it waits for the process before this one.
            .build()
            // The error says which of the two is wrong, and never shows a value.
            .map_err(|error| {
                std::io::Error::other(format!("{PUBLIC_URL}, {ADMIN_SECRET}: {error}"))
            })?;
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

// region: serve
/// How long the stop may take. Give the app longer than both together before the system
/// kills it: 45 s for these.
#[derive(Clone, Copy)]
struct StopLimits {
    /// For the deliveries already queued for the relay's targets.
    relay: Duration,
    /// For the handlers and the requests in flight together, after that.
    server: Duration,
}

const STOP_LIMITS: StopLimits = StopLimits {
    relay: Duration::from_secs(10),
    server: Duration::from_secs(30),
};

/// Serves until `stop` ends, then stops within the limits, or at once when `stop_now`
/// ends too.
async fn serve(
    listener: std::net::TcpListener,
    site: Site,
    stop: impl Future<Output = ()> + 'static,
    stop_now: impl Future<Output = ()> + 'static,
    limits: StopLimits,
) -> std::io::Result<()> {
    let receiver = site.receiver.clone();
    let payments = site.business.as_ref().map(|both| both.payments.clone());
    let server = HttpServer::new(move || App::new().configure(|config| site.routes(config)))
        // Reading the request's head only: a pull of the relay's API may then wait
        // 25 s, which actix-web does not cut. Nor does it cut a body that comes slowly:
        // limit that in the proxy in front.
        .client_request_timeout(Duration::from_secs(5))
        // Requests in flight get this long once the server stops.
        .shutdown_timeout(limits.server.as_secs())
        // Signals are handled below, so that the relay stops first.
        .disable_signals()
        .listen(listener)?
        .run();
    let handle = server.handle();
    actix_web::rt::spawn(async move {
        stop.await;
        let in_order = async {
            // First the relay: a waiting pull and the bank's POSTs to the personal webhook
            // are answered 503 at once (the spec does not say whether the bank delivers
            // again). The business webhook works as usual until the next step.
            receiver.relay().shutdown(limits.relay).await;
            // Then no new connections, and the handlers: a stopped worker without
            // connections ends at once, and would cut the handler of a sender whose
            // connection was reset.
            handle.pause().await;
            let finish = async {
                receiver.wait_for_handlers(limits.server).await;
                if let Some(payments) = payments {
                    payments.wait_for_handlers(limits.server).await;
                }
                // Then the server: requests in flight finish.
                handle.stop(true).await;
            };
            // One limit for both: the server's own begins only when it is told to stop.
            if tokio::time::timeout(limits.server, finish).await.is_err() {
                handle.stop(false).await;
            }
        };
        tokio::select! {
            () = in_order => {}
            () = stop_now => handle.stop(false).await,
        }
    });
    server.await
}

/// Ends at Ctrl+C or, on Unix, at SIGTERM. A signal the app cannot listen for is
/// reported and never ends it.
async fn shutdown_signal() {
    let interrupt = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            eprintln!("cannot listen for Ctrl+C: {error}");
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                terminate.recv().await;
            }
            Err(error) => {
                eprintln!("cannot listen for SIGTERM: {error}");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}

fn main() -> std::io::Result<()> {
    let site = Site::from_env(&|name| std::env::var(name))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:8080")?;
    // The second signal is listened for only once the first one has come.
    let serving = serve(
        listener,
        site,
        shutdown_signal(),
        shutdown_signal(),
        STOP_LIMITS,
    );
    actix_web::rt::System::new().block_on(serving)
}
// endregion

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::net::SocketAddr;

    use actix_web::test::{TestRequest, call_service, init_service, read_body};
    use monobank_testkit::InstallmentSigner;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpStream;
    use tokio::sync::oneshot;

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

    const EVENT: &str = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
    const DELIVERY: &str = "c886ec90-a348-42ad-8340-f8fa25807ec9";
    /// The corp-api spec's example body, section 4.
    const PAYMENT: &str = r#"{"version":1,"payment":{
        "id":"payment_123","externalReference":"external_ref_456","time":1789043696,
        "completedTime":1789043700,"description":"Оплата рахунку","amount":1500.00,
        "currencyCode":"UAH","receiptId":"receipt_789",
        "salaryRegistryId":"42d72595-e256-4fcd-aa2f-bc92ae5fe4e4","counterEdrpou":"12345678",
        "counterIban":"UA000000000000000000000000000",
        "companyIban":"UA000000000000000000000000001","counterName":"Контрагент компанії",
        "reverse":false,"status":"DONE",
        "ultimateDebit":{"name":"Назва кінцевого платника","idCode":"87654321"}}}"#;

    /// The app with the required variables, unless `vars` has another value for one, and
    /// `vars`; a value of `None` is not UTF-8.
    fn site(vars: &[(&str, Option<&str>)]) -> std::io::Result<Site> {
        let required = REQUIRED.map(|(name, value)| (name, Some(value)));
        Site::from_env(&|name| {
            let mut known = vars.iter().chain(&required);
            match known.find(|(known, _)| *known == name) {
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

    /// The headers and body of a payment as the bank sends it, with this Bearer token and
    /// signed with this secret (corp-api spec, "Перевірка підпису").
    fn payment(token: &str, signing_secret: &str) -> (Vec<(&'static str, String)>, String) {
        let body = PAYMENT;
        let time = std::time::SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap()
            .as_secs();
        let text = format!("{time}.{EVENT}.{DELIVERY}.payment.incoming.{body}");
        // The testkit has no signer for corp-api, but this one is the same HMAC-SHA256, in
        // base64 instead of hex.
        let signed = InstallmentSigner::new(signing_secret).sign(text).unwrap();
        let signature = hex(signed.headers["signature"].to_str().unwrap());
        let headers = vec![
            ("authorization", format!("Bearer {token}")),
            ("x-bank-event-id", EVENT.to_owned()),
            ("x-bank-delivery-id", DELIVERY.to_owned()),
            ("x-bank-event-type", "payment.incoming".to_owned()),
            ("x-bank-timestamp", time.to_string()),
            ("x-bank-signature-version", "1".to_owned()),
            ("x-bank-signature", signature),
        ];
        (headers, body.to_owned())
    }

    /// Base64 to lowercase hex.
    fn hex(base64: &str) -> String {
        let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bits: String = base64
            .trim_end_matches('=')
            .chars()
            .map(|c| format!("{:06b}", alphabet.find(c).unwrap()))
            .collect();
        bits.as_bytes()
            .as_chunks::<8>()
            .0
            .iter()
            .map(|byte| std::str::from_utf8(byte).unwrap())
            .map(|byte| format!("{:02x}", u8::from_str_radix(byte, 2).unwrap()))
            .collect()
    }

    async fn post(site: Site, path: &str, body: String) -> (u16, String, String) {
        post_with(site, path, &[], body).await
    }

    /// POSTs `body` to `path`: the answer's status, `Cache-Control` and body.
    async fn post_with(
        site: Site,
        path: &str,
        headers: &[(&str, String)],
        body: String,
    ) -> (u16, String, String) {
        let app = init_service(App::new().configure(|config| site.routes(config))).await;
        let mut request = TestRequest::post()
            .uri(path)
            .peer_addr(SocketAddr::from(([127, 0, 0, 1], 50_000)))
            .insert_header(("content-type", "application/json"))
            .set_payload(body);
        for (name, value) in headers {
            request = request.insert_header((*name, value.as_str()));
        }
        let answer = call_service(&app, request.to_request()).await;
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

    /// The two halves work together: the receiver accepts the token the endpoint issued.
    #[test]
    fn a_signed_payment_with_the_issued_token_is_accepted() {
        actix_web::rt::System::new().block_on(async {
            let site = site(&all()).unwrap();
            let (_, _, answer) = post(site.clone(), TOKEN_PATH, token_request(SECRET)).await;
            let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
            let token = answer["access_token"].as_str().unwrap();
            let signing_secret = BUSINESS[2].1;
            for (token, signing_secret, expected) in [
                ("another-token", signing_secret, 401),
                (token, "another-signing-secret", 401),
                (token, signing_secret, 200),
            ] {
                let (headers, body) = payment(token, signing_secret);
                let (status, _, answer) = post_with(site.clone(), HOOK_PATH, &headers, body).await;
                assert_eq!(status, expected, "{answer}");
            }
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

    #[test]
    fn a_bad_required_variable_is_named_and_not_shown() {
        for (name, bad) in [
            ("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET", ""),
            ("MONOBANK_PUBLIC_URL", ""),
            ("MONOBANK_PUBLIC_URL", "no-scheme.example"),
            ("MONO_RELAY_ADMIN_SECRET", ""),
            ("MONO_RELAY_ADMIN_SECRET", "too-short"),
        ] {
            let Err(error) = site(&[(name, Some(bad))]) else {
                panic!("started with {name} = {bad:?}");
            };
            let text = error.to_string();
            assert!(text.contains(name), "{text}");
            assert!(bad.is_empty() || !text.contains(bad), "{text}");
        }
    }

    /// corp-api spec: `signingSecret` must differ from `client_secret`.
    #[test]
    fn one_secret_for_both_the_token_and_the_signature_is_refused() {
        let mut vars = all();
        vars[2].1 = Some(SECRET);
        let text = site(&vars).err().unwrap().to_string();
        assert!(text.contains(TOKEN_SECRET), "{text}");
        assert!(text.contains(SIGNING_SECRET), "{text}");
        assert!(!text.contains(SECRET), "{text}");
    }

    /// Fails the test instead of hanging it.
    async fn soon<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(20), future)
            .await
            .expect("took too long")
    }

    /// Sends a token request up to the middle of its body, once the app reads the body, and
    /// returns the rest of it.
    async fn half_a_request(address: SocketAddr) -> (TcpStream, String) {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let mut body = token_request(SECRET);
        let rest = body.split_off(10);
        let head = format!(
            "POST {TOKEN_PATH} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Expect: 100-continue\r\nContent-Length: {}\r\n\r\n",
            body.len() + rest.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut go_on = [0; 25];
        soon(stream.read_exact(&mut go_on)).await.unwrap();
        assert_eq!(&go_on, b"HTTP/1.1 100 Continue\r\n\r\n");
        stream.write_all(body.as_bytes()).await.unwrap();
        (stream, rest)
    }

    const LONG: Duration = Duration::from_secs(60);

    /// Serves with these limits for the relay and the server: the address, the senders of the
    /// first and the second signal, and the running server.
    async fn running(
        relay: Duration,
        server: Duration,
    ) -> (
        SocketAddr,
        oneshot::Sender<()>,
        oneshot::Sender<()>,
        actix_web::rt::task::JoinHandle<std::io::Result<()>>,
    ) {
        running_site(site(&all()).unwrap(), relay, server).await
    }

    async fn running_site(
        site: Site,
        relay: Duration,
        server: Duration,
    ) -> (
        SocketAddr,
        oneshot::Sender<()>,
        oneshot::Sender<()>,
        actix_web::rt::task::JoinHandle<std::io::Result<()>>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = oneshot::channel();
        let (stop_now, stopped_now) = oneshot::channel();
        let server = actix_web::rt::spawn(serve(
            listener,
            site,
            async { stopped.await.unwrap() },
            async { stopped_now.await.unwrap() },
            StopLimits { relay, server },
        ));
        (address, stop, stop_now, server)
    }

    #[test]
    fn a_request_in_flight_finishes_after_the_signal() {
        actix_web::rt::System::new().block_on(async {
            let (address, stop, _stop_now, server) = running(LONG, LONG).await;
            let (mut stream, rest) = half_a_request(address).await;
            stop.send(()).unwrap();
            // The stop has begun once the app takes no new connections.
            soon(async {
                while TcpStream::connect(address).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await;
            stream.write_all(rest.as_bytes()).await.unwrap();
            let mut answer = String::new();
            soon(stream.read_to_string(&mut answer)).await.unwrap();
            assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
            soon(server).await.unwrap().unwrap();
        });
    }

    #[test]
    fn a_hanging_request_does_not_block_the_exit() {
        actix_web::rt::System::new().block_on(async {
            let (address, stop, _stop_now, server) = running(LONG, Duration::from_secs(1)).await;
            let (_stream, _rest) = half_a_request(address).await;
            stop.send(()).unwrap();
            soon(server).await.unwrap().unwrap();
        });
    }

    /// A payment that is never done takes the wait for the handlers, a hanging request the
    /// stop of the server: both together have the one limit.
    #[test]
    fn the_handlers_and_the_requests_share_one_limit() {
        actix_web::rt::System::new().block_on(async {
            let site = site(&all()).unwrap();
            let (_, _, answer) = post(site.clone(), TOKEN_PATH, token_request(SECRET)).await;
            let answer: serde_json::Value = serde_json::from_str(&answer).unwrap();
            let token = answer["access_token"].as_str().unwrap();
            let (headers, body) = payment(token, BUSINESS[2].1);
            let payments = site.business.as_ref().unwrap().payments.clone();
            let mut map = monobank::business::webhook::HeaderMap::new();
            for (name, value) in headers {
                map.insert(name, value.parse().unwrap());
            }
            let _never_done = payments.receive(&map, body.as_bytes()).await.unwrap();
            let limit = Duration::from_secs(3);
            let (address, stop, _stop_now, server) = running_site(site, LONG, limit).await;
            let (_stream, _rest) = half_a_request(address).await;
            let start = Instant::now();
            stop.send(()).unwrap();
            soon(server).await.unwrap().unwrap();
            assert!(start.elapsed() < limit * 3 / 2, "{:?}", start.elapsed());
        });
    }

    /// The server is already waiting for its last request.
    #[test]
    fn a_second_signal_ends_the_wait_for_a_request() {
        actix_web::rt::System::new().block_on(async {
            let (address, stop, stop_now, server) = running(LONG, LONG).await;
            let (_stream, _rest) = half_a_request(address).await;
            stop.send(()).unwrap();
            tokio::time::sleep(Duration::from_secs(1)).await;
            stop_now.send(()).unwrap();
            soon(server).await.unwrap().unwrap();
        });
    }

    #[test]
    fn a_second_signal_ends_the_stop_at_once() {
        actix_web::rt::System::new().block_on(async {
            let (address, stop, stop_now, server) = running(LONG, LONG).await;
            let (_stream, _rest) = half_a_request(address).await;
            stop.send(()).unwrap();
            stop_now.send(()).unwrap();
            soon(server).await.unwrap().unwrap();
        });
    }
}
