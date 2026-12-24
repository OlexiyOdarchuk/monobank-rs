//! The corp-api token endpoint the package serves (#248): the bank's token request through
//! the Laravel route gets a token, and the same app's business webhook route accepts it.
//! Requests carry `sec-fetch-site: cross-site`, as the bank's would.

#![cfg(feature = "business")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

mod support;

use std::fmt::Write as _;
use std::future::ready;
use std::sync::{Arc, Mutex};

use hmac::{Hmac, KeyInit as _, Mac as _};
use laravel::container::Container;
use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use monobank::Secret;
use monobank::business::webhook::{TokenCredentials, TokenEndpoint};
use monobank_laravel::webhook::{BUSINESS_PATH, BUSINESS_TOKEN_PATH};
use monobank_laravel::{BusinessWebhook, MonobankServiceProvider};
use sha2::Sha256;
use support::{Capture, VARIABLES, boot_error};

const SIGNING_SECRET: &str = "synthetic signing secret";
const SIGNING_VARIABLE: &str = "MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET";
const LOGIN_VARIABLE: &str = "MONOBANK_BUSINESS_WEBHOOK_LOGIN";
const SECRET_VARIABLE: &str = "MONOBANK_BUSINESS_WEBHOOK_TOKEN_SECRET";
const LOGIN: &str = "synthetic-shop-webhooks";
/// 44 characters, as `openssl rand -base64 32` gives.
const TOKEN_SECRET: &str = "c3ludGhldGljIHRva2VuIHNlY3JldCBvZiAzMiBieXQ=";
const OLD_LOGIN: &str = "synthetic-old-shop-webhooks";
const OLD_TOKEN_SECRET: &str = "b2xkIHN5bnRoZXRpYyB0b2tlbiBzZWNyZXQgb2YgMzI=";
const EVENT_ID: &str = "8e2dfb3c-b479-4623-a239-b0cc1b850d41";
const DELIVERY_ID: &str = "c886ec90-a348-42ad-8340-f8fa25807ec9";
const BODY: &str = r#"{"version":1,"payment":{"id":"pay","time":1789043696,"amount":10.00,"currencyCode":"UAH","reverse":false,"status":"DONE"}}"#;

/// An app with the provider and every `MONOBANK_*` variable unset.
fn bare() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(VARIABLES.map(|name| (name, "null")))
        .with_providers(|providers| {
            providers.add(MonobankServiceProvider);
        })
}

fn with_credentials(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder
        .with_env(LOGIN_VARIABLE, LOGIN)
        .with_env(SECRET_VARIABLE, TOKEN_SECRET)
}

fn with_routes(builder: ApplicationBuilder) -> ApplicationBuilder {
    builder.with_routing(|routing, _| {
        routing.routes(monobank_laravel::webhook::business_routes);
        routing.routes(monobank_laravel::webhook::business_token_routes);
    })
}

fn with_listener(builder: ApplicationBuilder, runs: &Arc<Mutex<usize>>) -> ApplicationBuilder {
    let runs = Arc::clone(runs);
    builder.with_events(move |events, _| {
        let runs = Arc::clone(&runs);
        events.listen(move |_: Event<BusinessWebhook>| {
            *runs.lock().unwrap() += 1;
            ready(Ok::<_, laravel::Error>(()))
        });
    })
}

/// The signing secret, the token credentials, both routes and a listener.
fn configured(runs: &Arc<Mutex<usize>>) -> ApplicationBuilder {
    let builder = with_credentials(bare().with_env(SIGNING_VARIABLE, SIGNING_SECRET));
    with_listener(with_routes(builder), runs)
}

/// The bank's token request: `login` as `client_id`, `token_secret` as `client_secret`.
async fn ask_token(app: &Application, login: &str, secret: &str) -> TestResponse {
    let body = serde_json::json!({ "client_id": login, "client_secret": secret }).to_string();
    app.post(BUSINESS_TOKEN_PATH)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .body(body)
        .await
}

fn token_of(response: &TestResponse) -> String {
    response.json()["access_token"]
        .as_str()
        .expect("an access_token")
        .to_owned()
}

/// A delivery signed as the protocol says, with `token` as its Bearer token.
async fn deliver(app: &Application, token: &str) -> TestResponse {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let kind = "payment.incoming";
    let mut mac = Hmac::<Sha256>::new_from_slice(SIGNING_SECRET.as_bytes()).unwrap();
    mac.update(format!("{time}.{EVENT_ID}.{DELIVERY_ID}.{kind}.").as_bytes());
    mac.update(BODY.as_bytes());
    let signature = mac
        .finalize()
        .into_bytes()
        .iter()
        .fold(String::new(), |mut hex, byte| {
            write!(hex, "{byte:02x}").unwrap();
            hex
        });
    app.post(BUSINESS_PATH)
        .header("sec-fetch-site", "cross-site")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .header("x-bank-event-id", EVENT_ID)
        .header("x-bank-delivery-id", DELIVERY_ID)
        .header("x-bank-event-type", kind)
        .header("x-bank-timestamp", time.to_string())
        .header("x-bank-signature-version", "1")
        .header("x-bank-signature", signature)
        .body(BODY.to_owned())
        .await
}

#[laravel::test]
async fn the_banks_token_is_accepted_by_the_webhook_route() {
    let runs = Arc::default();
    let app = configured(&runs).create();
    app.boot().await.unwrap();

    let response = ask_token(&app, LOGIN, TOKEN_SECRET).await;
    response
        .assert_status(200)
        .assert_header("cache-control", "no-store")
        .assert_header("content-type", "application/json");
    assert_eq!(response.json()["expires_in"], 600);
    let token = token_of(&response);

    deliver(&app, &token).await.assert_status(200);
    assert_eq!(*runs.lock().unwrap(), 1);
}

#[laravel::test]
async fn unknown_credentials_get_401_and_no_token() {
    let runs = Arc::default();
    let app = configured(&runs).create();
    app.boot().await.unwrap();

    let response = ask_token(&app, LOGIN, OLD_TOKEN_SECRET).await;
    response.assert_status(401);
    assert_eq!(
        response.json(),
        serde_json::json!({ "error": "unknown client credentials" })
    );
    assert!(!response.text().contains(LOGIN), "{}", response.text());

    deliver(&app, "made-up-token").await.assert_status(401);
    assert_eq!(*runs.lock().unwrap(), 0);
}

#[laravel::test]
async fn a_body_that_is_not_a_token_request_is_400() {
    let runs = Arc::default();
    let app = configured(&runs).create();
    app.boot().await.unwrap();

    let response = app
        .post(BUSINESS_TOKEN_PATH)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .body("[]".to_owned())
        .await;
    response.assert_status(400);
    assert_eq!(
        response.json(),
        serde_json::json!({ "error": "malformed token request" })
    );
}

#[laravel::test]
async fn a_body_over_64_kib_is_413() {
    let runs = Arc::default();
    let app = configured(&runs).create();
    app.boot().await.unwrap();

    let body = format!(r#"{{"client_id":"{}"}}"#, "x".repeat(64 * 1024));
    app.post(BUSINESS_TOKEN_PATH)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .body(body)
        .await
        .assert_status(413);
}

/// While the secret is replaced, both pairs get tokens, and the route accepts both.
#[laravel::test]
async fn the_previous_pair_works_while_the_secret_is_replaced() {
    let runs = Arc::default();
    let builder = configured(&runs)
        .with_env("MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_LOGIN", OLD_LOGIN)
        .with_env(
            "MONOBANK_BUSINESS_WEBHOOK_PREVIOUS_TOKEN_SECRET",
            OLD_TOKEN_SECRET,
        );
    let app = builder.create();
    app.boot().await.unwrap();

    let response = ask_token(&app, OLD_LOGIN, OLD_TOKEN_SECRET).await;
    response.assert_status(200);
    deliver(&app, &token_of(&response)).await.assert_status(200);
    assert_eq!(*runs.lock().unwrap(), 1);

    ask_token(&app, LOGIN, TOKEN_SECRET)
        .await
        .assert_status(200);
}

#[laravel::test]
async fn a_mounted_token_route_needs_the_credentials() {
    let app = bare().with_routing(|routing, _| {
        routing.routes(monobank_laravel::webhook::business_token_routes);
    });

    let error = boot_error(app).await;
    assert!(error.contains(LOGIN_VARIABLE), "{error}");
    assert!(error.contains(SECRET_VARIABLE), "{error}");
}

#[laravel::test]
async fn a_short_token_secret_stops_the_start() {
    let short = "too-short-for-a-token-key";
    let app = bare()
        .with_env(LOGIN_VARIABLE, LOGIN)
        .with_env(SECRET_VARIABLE, short);

    let error = boot_error(app).await;
    assert!(error.contains(SECRET_VARIABLE), "{error}");
    assert!(error.contains("32 bytes"), "{error}");
    assert!(!error.contains(short), "{error}");
}

/// The credentials alone turn the business route on, so the signing secret is asked
/// for: half a setup stops the start.
#[laravel::test]
async fn credentials_without_the_signing_secret_stop_the_start() {
    let runs = Arc::default();
    let app = with_listener(with_routes(with_credentials(bare())), &runs);

    let error = boot_error(app).await;
    assert!(error.contains(SIGNING_VARIABLE), "{error}");
    assert!(!error.contains(TOKEN_SECRET), "{error}");
}

/// The app's own endpoint (another pair, a hook) serves the route and the receiver.
#[laravel::test]
async fn the_apps_own_token_endpoint_replaces_the_providers() {
    let runs = Arc::default();
    let builder = bare()
        .with_env(SIGNING_VARIABLE, SIGNING_SECRET)
        .with_services(|app| {
            app.singleton(|_: Container| {
                ready(
                    TokenEndpoint::new(TokenCredentials::new(
                        OLD_LOGIN,
                        Secret::from(OLD_TOKEN_SECRET),
                    ))
                    .map_err(laravel::Error::from),
                )
            });
        });
    let app = with_listener(with_routes(builder), &runs).create();
    app.boot().await.unwrap();

    let response = ask_token(&app, OLD_LOGIN, OLD_TOKEN_SECRET).await;
    response.assert_status(200);
    deliver(&app, &token_of(&response)).await.assert_status(200);
    assert_eq!(*runs.lock().unwrap(), 1);
}

#[laravel::test]
async fn an_own_token_endpoint_that_fails_stops_the_start() {
    let app = bare()
        .with_services(|app| {
            app.singleton(|_: Container| {
                ready(Err::<TokenEndpoint, _>(laravel::Error::msg(
                    "no secret store",
                )))
            });
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhook::business_token_routes);
        });

    let error = boot_error(app).await;
    assert!(error.contains("no secret store"), "{error}");
    assert!(!error.contains(LOGIN_VARIABLE), "{error}");
}

fn with_webhooks(builder: ApplicationBuilder) -> ApplicationBuilder {
    #[cfg(any(feature = "personal", feature = "acquiring"))]
    let path_secret = "path-secret_0123456789abcdefghijklmnop";
    let other: &[(&str, &str)] = &[
        #[cfg(feature = "personal")]
        ("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET", path_secret),
        #[cfg(feature = "acquiring")]
        ("MONOBANK_ACQUIRING_WEBHOOK_PATH_SECRET", path_secret),
        #[cfg(feature = "acquiring")]
        ("MONOBANK_ACQUIRING_TOKEN", "synthetic-merchant-token"),
        #[cfg(feature = "installment")]
        ("MONOBANK_INSTALLMENT_STORE_ID", "synthetic-store"),
        #[cfg(feature = "installment")]
        ("MONOBANK_INSTALLMENT_SECRET", "synthetic-store-secret"),
    ];
    other
        .iter()
        .fold(builder, |builder, (name, value)| {
            builder.with_env(*name, *value)
        })
        .with_routing(|routing, _| {
            routing.routes(monobank_laravel::webhooks);
        })
        .with_events(|events, _| {
            #[cfg(feature = "personal")]
            events.listen(async |_: Event<monobank_laravel::PersonalWebhook>| {});
            #[cfg(feature = "acquiring")]
            events.listen(async |_: Event<monobank_laravel::AcquiringWebhook>| {});
            #[cfg(feature = "installment")]
            events.listen(async |_: Event<monobank_laravel::InstallmentCallback>| {});
            let _ = events;
        })
}

#[laravel::test]
async fn webhooks_serves_the_token_route_with_credentials() {
    let runs = Arc::default();
    let builder = with_credentials(bare().with_env(SIGNING_VARIABLE, SIGNING_SECRET));
    let app = with_listener(with_webhooks(builder), &runs).create();
    app.boot().await.unwrap();

    let response = ask_token(&app, LOGIN, TOKEN_SECRET).await;
    response.assert_status(200);
    deliver(&app, &token_of(&response)).await.assert_status(200);
    assert_eq!(*runs.lock().unwrap(), 1);
}

#[laravel::test]
async fn webhooks_leaves_the_token_route_off_without_credentials() {
    let capture = Capture::default();
    let _guard = tracing::subscriber::set_default(capture.clone());

    let app = with_webhooks(bare()).create();
    app.boot().await.unwrap();

    ask_token(&app, LOGIN, TOKEN_SECRET)
        .await
        .assert_status(404);
    let lines = capture.lines.lock().unwrap().clone();
    let notes: Vec<_> = lines
        .iter()
        .filter(|line| line.contains("business token route is off"))
        .collect();
    assert_eq!(notes.len(), 1, "{lines:?}");
    assert!(notes[0].starts_with("INFO:"), "{notes:?}");
}

/// Neither the credentials nor a token reach the log, whatever the request. The capture
/// is global, the only one in this binary: the handlers may run on other threads.
#[laravel::test]
async fn no_credential_or_token_reaches_the_log() {
    let capture = Capture::default();
    tracing::subscriber::set_global_default(capture.clone()).unwrap();

    let runs = Arc::default();
    let app = configured(&runs).create();
    app.boot().await.unwrap();
    let token = token_of(&ask_token(&app, LOGIN, TOKEN_SECRET).await);
    ask_token(&app, LOGIN, OLD_TOKEN_SECRET)
        .await
        .assert_status(401);
    ask_token(&app, OLD_LOGIN, TOKEN_SECRET)
        .await
        .assert_status(401);
    deliver(&app, &token).await.assert_status(200);

    let lines = capture.lines.lock().unwrap().clone();
    // The refusals were logged, so an empty capture cannot pass.
    assert!(
        lines
            .iter()
            .any(|line| line.contains("business token request was refused")),
        "{lines:?}"
    );
    for secret in [
        LOGIN,
        TOKEN_SECRET,
        OLD_LOGIN,
        OLD_TOKEN_SECRET,
        token.as_str(),
    ] {
        assert!(
            !lines.iter().any(|line| line.contains(secret)),
            "{secret} in {lines:?}"
        );
    }
}

/// A token request through the app's router, so the body can be a stream: status,
/// headers and body of the answer.
async fn raw(
    app: Application,
    method: &str,
    content_type: &str,
    chunks: Vec<std::io::Result<laravel::axum::body::Bytes>>,
) -> (u16, laravel::http::HeaderMap, serde_json::Value) {
    use laravel::axum::body::{Body, to_bytes};
    use tower::ServiceExt as _;

    let request = laravel::axum::http::Request::builder()
        .method(method)
        .uri(BUSINESS_TOKEN_PATH)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", content_type)
        .header("accept", "application/json")
        .body(Body::from_stream(futures_util::stream::iter(chunks)))
        .unwrap();
    let response = app.into_router().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    (status, headers, json)
}

fn token_body() -> laravel::axum::body::Bytes {
    serde_json::json!({ "client_id": LOGIN, "client_secret": TOKEN_SECRET })
        .to_string()
        .into()
}

/// The bank asks again after a 408, as `TokenEndpoint::into_router` answers it.
#[laravel::test]
async fn a_token_request_that_breaks_off_is_408() {
    let app = configured(&Arc::default()).create();
    app.boot().await.unwrap();
    let body = token_body();
    let broken = vec![
        Ok(body.slice(..10)),
        Err(std::io::Error::other("connection reset")),
    ];
    let (status, _, json) = raw(app, "POST", "application/json", broken).await;
    assert_eq!(status, 408);
    assert_eq!(
        json,
        serde_json::json!({ "error": "request body did not arrive whole" })
    );

    // The control: the whole body, in two chunks, gets a token.
    let app = configured(&Arc::default()).create();
    app.boot().await.unwrap();
    let whole = vec![Ok(body.slice(..10)), Ok(body.slice(10..))];
    let (status, _, json) = raw(app, "POST", "application/json", whole).await;
    assert_eq!(status, 200);
    assert!(json["access_token"].is_string(), "{json}");
}

/// Without a `Content-Length` Laravel finds the excess only while reading; the answer is
/// the endpoint's own 413.
#[laravel::test]
async fn a_chunked_body_over_64_kib_is_the_endpoints_413() {
    use monobank::business::webhook::MAX_TOKEN_REQUEST_BYTES;

    let app = configured(&Arc::default()).create();
    app.boot().await.unwrap();
    let chunk = laravel::axum::body::Bytes::from(vec![b' '; 16 * 1024]);
    let chunks = (0..5).map(|_| Ok(chunk.clone())).collect();
    let (status, headers, json) = raw(app, "POST", "application/json", chunks).await;

    let endpoint =
        TokenEndpoint::new(TokenCredentials::new(LOGIN, Secret::from(TOKEN_SECRET))).unwrap();
    let refusal = endpoint
        .issue(
            &laravel::http::HeaderMap::new(),
            &vec![b' '; MAX_TOKEN_REQUEST_BYTES + 1],
        )
        .unwrap_err();
    assert_eq!(status, refusal.status().as_u16());
    assert_eq!(headers["content-type"], "application/json");
    let expected: serde_json::Value = serde_json::from_slice(&refusal.body()).unwrap();
    assert_eq!(json, expected);
}

#[laravel::test]
async fn a_multipart_token_request_is_400_as_json() {
    let app = configured(&Arc::default()).create();
    app.boot().await.unwrap();
    let form = "--x\r\ncontent-disposition: form-data; name=\"client_id\"\r\n\r\nshop\r\n--x--\r\n";
    let (status, headers, json) = raw(
        app,
        "POST",
        "multipart/form-data; boundary=x",
        vec![Ok(form.into())],
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(headers["content-type"], "application/json");
    assert_eq!(
        json,
        serde_json::json!({ "error": "malformed token request" })
    );
}

/// Laravel's method routing answers another method before the endpoint does.
#[laravel::test]
async fn another_method_is_405_with_allow_post() {
    let app = configured(&Arc::default()).create();
    app.boot().await.unwrap();
    let (status, headers, _) = raw(app, "GET", "application/json", Vec::new()).await;
    assert_eq!(status, 405);
    assert_eq!(headers["allow"], "POST");
}

/// `webhooks` serves the token route from the app's own endpoint, with no credentials
/// in the environment.
#[laravel::test]
async fn webhooks_serves_the_apps_own_token_endpoint() {
    let runs = Arc::default();
    let builder = bare()
        .with_env(SIGNING_VARIABLE, SIGNING_SECRET)
        .with_services(|app| {
            app.singleton(|_: Container| {
                ready(
                    TokenEndpoint::new(TokenCredentials::new(
                        OLD_LOGIN,
                        Secret::from(OLD_TOKEN_SECRET),
                    ))
                    .map_err(laravel::Error::from),
                )
            });
        });
    let app = with_listener(with_webhooks(builder), &runs).create();
    app.boot().await.unwrap();

    let response = ask_token(&app, OLD_LOGIN, OLD_TOKEN_SECRET).await;
    response.assert_status(200);
    deliver(&app, &token_of(&response)).await.assert_status(200);
    assert_eq!(*runs.lock().unwrap(), 1);
}

/// The app's own `BusinessWebhookTokens` replaces the tokens only: the token route still
/// serves the package's endpoint, and the receiver takes the app's tokens, not its.
#[laravel::test]
async fn the_apps_own_tokens_replace_only_the_tokens() {
    const OWN_TOKEN: &str = "synthetic-own-token";
    let runs = Arc::default();
    let builder = configured(&runs).with_services(|app| {
        app.singleton(|_: Container| {
            ready(Ok(monobank_laravel::BusinessWebhookTokens::new(|| {
                Some(Secret::from(OWN_TOKEN))
            })))
        });
    });
    let app = builder.create();
    app.boot().await.unwrap();

    let response = ask_token(&app, LOGIN, TOKEN_SECRET).await;
    response.assert_status(200);
    deliver(&app, &token_of(&response)).await.assert_status(401);
    deliver(&app, OWN_TOKEN).await.assert_status(200);
    assert_eq!(*runs.lock().unwrap(), 1);
}

/// What the route refuses while reading the body reaches the endpoint's `on_rejected`
/// hook too (#322): a chunked body over the limit, and one that broke off.
#[laravel::test]
async fn refusals_while_reading_reach_on_rejected() {
    let seen: Arc<Mutex<Vec<u16>>> = Arc::default();
    let app = |seen: &Arc<Mutex<Vec<u16>>>| {
        let seen = Arc::clone(seen);
        bare()
            .with_services(move |app| {
                let seen = Arc::clone(&seen);
                app.singleton(move |_: Container| {
                    let seen = Arc::clone(&seen);
                    ready(
                        TokenEndpoint::builder(TokenCredentials::new(
                            LOGIN,
                            Secret::from(TOKEN_SECRET),
                        ))
                        .on_rejected(move |error| {
                            seen.lock().unwrap().push(error.status().as_u16());
                        })
                        .build()
                        .map_err(laravel::Error::from),
                    )
                });
            })
            .with_routing(|routing, _| {
                routing.routes(monobank_laravel::webhook::business_token_routes);
            })
            .create()
    };

    let over = app(&seen);
    over.boot().await.unwrap();
    let chunk = laravel::axum::body::Bytes::from(vec![b' '; 16 * 1024]);
    let chunks = (0..5).map(|_| Ok(chunk.clone())).collect();
    let (status, _, _) = raw(over, "POST", "application/json", chunks).await;
    assert_eq!(status, 413);

    let broken = app(&seen);
    broken.boot().await.unwrap();
    let body = token_body();
    let chunks = vec![
        Ok(body.slice(..10)),
        Err(std::io::Error::other("connection reset")),
    ];
    let (status, _, _) = raw(broken, "POST", "application/json", chunks).await;
    assert_eq!(status, 408);

    assert_eq!(*seen.lock().unwrap(), [413, 408]);
}
