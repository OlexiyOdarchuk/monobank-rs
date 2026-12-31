//! The same pattern as the handlers in the receivers' docs, for an app that does not use
//! the provider, compiled and run against the framework pinned in `Cargo.lock`.
//! Each handler:
//!
//! - returns `laravel::Result<StatusCode>`: Laravel has its own `IntoResponse`, which
//!   does not cover `Result<_, WebhookError>`;
//! - takes the body as sent, as `Bytes`, whatever its `Content-Type`: Laravel's `Request`
//!   parses a JSON body and answers 400 when it is not JSON, before the receiver could take
//!   a signed body it cannot read as `Unparsed`;
//! - runs the receiver in `laravel::task::spawn`, which keeps the app's context (a
//!   plain `tokio::spawn` loses it);
//! - maps `WebhookError`: a 4xx to `laravel::abort_with` with a fixed text (an expected
//!   outcome that Laravel does not report), a 5xx to `laravel::Error::new` with the
//!   variant's name only, which is reported without the source (Laravel logs the whole
//!   cause chain, and the source of a failed key fetch or deduper may name a host or a
//!   store).
//!
//! The routes are mounted in the three places that work (a route file without a group,
//! the `api` group, and the `web` group with CSRF turned off for the route), and in
//! `web` as it comes, which answers the bank 403.

#![cfg(all(feature = "personal", feature = "acquiring", feature = "installment"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "helpers outside #[test] functions: clippy.toml allows them only inside"
)]

use std::convert::Infallible;
use std::fmt;

use laravel::axum::body::Bytes;
use laravel::foundation::ApplicationBuilder;
use laravel::http::StatusCode;
use laravel::http::header::HeaderMap;
use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use monobank::webhook::WebhookError;

mod support;

// ---- the handlers, the same pattern as in the receivers' docs ------------------------

/// A 5xx as Laravel reports it: the variant's name, without the source, which may name
/// a host or a store.
#[derive(Debug)]
struct WebhookFailed(&'static str);

impl fmt::Display for WebhookFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "monobank webhook failed: {}", self.0)
    }
}

impl std::error::Error for WebhookFailed {}

/// Laravel shows a client error's message to the sender, so a 4xx gets a fixed text, as
/// the package's routes do; a 5xx is reported, without its source.
fn refusal(error: &WebhookError) -> laravel::Error {
    if error.status().is_client_error() {
        laravel::abort_with(error.status(), "invalid request")
    } else {
        laravel::Error::new(error.status(), WebhookFailed(error.log_name()))
    }
}

async fn personal(
    receiver: Inject<monobank::personal::webhook::Receiver>,
    headers: HeaderMap,
    body: Bytes,
) -> laravel::Result<StatusCode> {
    let receiver = monobank::personal::webhook::Receiver::clone(&receiver);
    // A task of its own: it finishes even if the bank hangs up and the request is
    // dropped. `laravel::task::spawn` keeps the app's context.
    laravel::task::spawn(async move {
        receiver
            .handle(
                &headers,
                &body,
                |_event| async move { Ok::<_, Infallible>(()) },
            )
            .await
    })
    .await
    // A panic is `WebhookError::Handler` too, so its message stays out of the log.
    .unwrap_or_else(|panic| Err(WebhookError::handler(panic)))
    .map_err(|error| refusal(&error))?;
    Ok(StatusCode::OK)
}

async fn acquiring(
    receiver: Inject<monobank::acquiring::webhook::Receiver>,
    headers: HeaderMap,
    body: Bytes,
) -> laravel::Result<StatusCode> {
    let receiver = monobank::acquiring::webhook::Receiver::clone(&receiver);
    laravel::task::spawn(async move {
        receiver
            .handle(
                &headers,
                &body,
                |_event| async move { Ok::<_, Infallible>(()) },
            )
            .await
    })
    .await
    // A panic is `WebhookError::Handler` too, so its message stays out of the log.
    .unwrap_or_else(|panic| Err(WebhookError::handler(panic)))
    .map_err(|error| refusal(&error))?;
    Ok(StatusCode::OK)
}

async fn installment(
    receiver: Inject<monobank::installment::webhook::Receiver>,
    headers: HeaderMap,
    body: Bytes,
) -> laravel::Result<StatusCode> {
    let receiver = monobank::installment::webhook::Receiver::clone(&receiver);
    laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |_state| async move {
                // Panics without the app's context, which a plain `tokio::spawn` loses:
                // the signed delivery below would be answered 500, not 200.
                let _ = laravel::config();
                Ok::<_, Infallible>(())
            })
            .await
    })
    .await
    // A panic is `WebhookError::Handler` too, so its message stays out of the log.
    .unwrap_or_else(|panic| Err(WebhookError::handler(panic)))
    .map_err(|error| refusal(&error))?;
    Ok(StatusCode::OK)
}

/// What a panicking handler says, which must reach no log line.
const PANIC_MARKER: &str = "panic-marker-7f3a";

#[allow(clippy::panic, reason = "the panic is what the test is about")]
async fn installment_panics(
    receiver: Inject<monobank::installment::webhook::Receiver>,
    headers: HeaderMap,
    body: Bytes,
) -> laravel::Result<StatusCode> {
    let receiver = monobank::installment::webhook::Receiver::clone(&receiver);
    laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |_state| async move {
                // The `return` gives the closure its type; the panic always comes first.
                if PANIC_MARKER.is_empty() {
                    return Ok::<_, Infallible>(());
                }
                panic!("{PANIC_MARKER}");
            })
            .await
    })
    .await
    .unwrap_or_else(|panic| Err(WebhookError::handler(panic)))
    .map_err(|error| refusal(&error))?;
    Ok(StatusCode::OK)
}

// ---- the app -----------------------------------------------------------------------

/// The sandbox store of Покупка частинами and the signature of the body with its secret
/// (the vector of `monobank-installment`'s own tests), so one delivery can be accepted
/// with no call to the bank.
const STORE_ID: &str = "test_store_with_confirm";
const STORE_SECRET: &str = "secret_98765432--123-123";
const INSTALLMENT_BODY: &str = r#"{"order_id":"fa4a8249-336e-4e6d-9b85-79bc8be62377","state":"IN_PROCESS","order_sub_state":"WAITING_FOR_STORE_CONFIRM"}"#;
const INSTALLMENT_SIGNATURE: &str = "CE1ALTdJn2dCaK6XWvxgcsOwVx8l5eB9n9gwnpwV4Bs=";

/// The routes of the three receivers under `prefix`, in `route`.
fn mount(route: &mut Router, prefix: &str) {
    route.post(&format!("{prefix}/personal"), personal);
    route.post(&format!("{prefix}/acquiring"), acquiring);
    route.post(&format!("{prefix}/installment"), installment);
}

/// An app that does not use the provider: the receivers are registered by hand.
fn base() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_services(|app| {
            app.singleton(async |_| Ok(monobank::personal::webhook::Receiver::new()));
            app.singleton(async |_| {
                Ok(monobank::acquiring::webhook::Receiver::new(
                    monobank::acquiring::Client::new("token"),
                ))
            });
            app.singleton(async |_| {
                Ok(monobank::installment::webhook::Receiver::new(
                    monobank::installment::Client::new(STORE_ID, STORE_SECRET),
                ))
            });
        })
}

/// A delivery as the bank sends it: from another site, with no cookie.
async fn post(app: &Application, path: &str, signature: Option<&str>) -> TestResponse {
    let mut request = app
        .post(path)
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json");
    if let Some(signature) = signature {
        request = request.header("signature", signature);
    }
    request.body(INSTALLMENT_BODY).await
}

/// What every mount must do: a forged delivery is 401 for each receiver (the 4xx
/// mapping), and a signed installment callback is 200.
async fn assert_works(app: &Application, prefix: &str) {
    for api in ["personal", "acquiring", "installment"] {
        let response = post(app, &format!("{prefix}/{api}"), None).await;
        response.assert_status(401);
        // An expected outcome: Laravel does not report a 4xx.
        response.assert_not_reported::<WebhookError>();
    }
    post(
        app,
        &format!("{prefix}/installment"),
        Some(INSTALLMENT_SIGNATURE),
    )
    .await
    .assert_status(200);
}

#[laravel::test]
async fn a_route_file_without_a_group_works() {
    let app = base()
        .with_routing(|routing, _| {
            routing.routes(|route| mount(route, "/webhooks/monobank"));
        })
        .create();
    assert_works(&app, "/webhooks/monobank").await;
}

/// Laravel puts `/api` in front of the routes of `routes/api.rs`.
#[laravel::test]
async fn the_api_group_works() {
    let app = base()
        .with_routing(|routing, _| {
            routing.api(|route| mount(route, "/webhooks/monobank"));
        })
        .create();
    assert_works(&app, "/api/webhooks/monobank").await;
}

#[laravel::test]
async fn the_web_group_works_with_csrf_turned_off_for_the_route() {
    let app = base()
        .with_routing(|routing, _| {
            routing.web(|route| {
                route
                    .prefix("/webhooks/monobank")
                    .without_middleware::<PreventRequestForgery>()
                    .group(|route| mount(route, ""));
            });
        })
        .create();
    assert_works(&app, "/webhooks/monobank").await;
}

/// The control: as it comes, `web` answers the bank 403 before the handler runs, so a
/// 401 above is the receiver's own.
#[laravel::test]
async fn the_web_group_as_it_comes_answers_the_bank_403() {
    let app = base()
        .with_routing(|routing, _| {
            routing.web(|route| mount(route, "/webhooks/monobank"));
        })
        .create();
    let response = post(
        &app,
        "/webhooks/monobank/installment",
        Some(INSTALLMENT_SIGNATURE),
    )
    .await;
    response.assert_status(403);
}

/// The other half of the mapping: a 5xx is a failure, which Laravel reports. The delivery
/// is well formed and signed (with a key of ours, which the bank would not know), but the
/// bank's key cannot be fetched (nothing listens on the port), so the answer is 503.
#[laravel::test]
async fn a_5xx_is_reported() {
    use base64::Engine as _;
    use p256::ecdsa::signature::Signer as _;

    const BODY: &str = r#"{"invoiceId":"p2_9ZgpZVsl3","status":"success","amount":4200,"ccy":980,"modifiedDate":"2026-12-16T10:01:00Z"}"#;
    let key = p256::ecdsa::SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap();
    let signature: p256::ecdsa::Signature = key.sign(BODY.as_bytes());
    let x_sign = base64::engine::general_purpose::STANDARD.encode(signature.to_der().as_bytes());

    // A port that refuses connections: the listener's, after it is gone, while a connection
    // it accepted is open. No `bind(0)` or `connect` is given the port meanwhile.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let server = listener.accept().unwrap().0;
    drop(listener);
    let _held = (client, server);
    let dead = format!("http://127.0.0.1:{port}");
    let app = base()
        .with_services(move |app| {
            app.singleton(move |_| {
                let dead = dead.clone();
                async move {
                    Ok(monobank::acquiring::webhook::Receiver::new(
                        monobank::acquiring::Client::builder("token")
                            .base_url(dead.clone())
                            .retry(monobank::RetryPolicy::none())
                            .build()?,
                    ))
                }
            });
        })
        .with_routing(|routing, _| {
            routing.routes(|route| mount(route, "/webhooks/monobank"));
        })
        .create();
    let response = app
        .post("/webhooks/monobank/acquiring")
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .header("x-sign", x_sign)
        .body(BODY)
        .await;
    response.assert_status(503);
    response.assert_reported::<WebhookFailed>();
    // The variant alone: the source (why the key could not be fetched) is not reported.
    response.assert_error_where::<WebhookFailed>(|error| error.0 == "KeyUnavailable");
    let reported = response.error().unwrap();
    assert_eq!(
        reported.chain().count(),
        1,
        "{:?}",
        reported
            .chain()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
    );
}

/// The body is read as sent, whatever its `Content-Type`: a multipart body reaches the
/// receiver as bytes, and without the bank's signature it is 401.
#[laravel::test]
async fn a_multipart_body_is_only_bytes() {
    let app = base()
        .with_routing(|routing, _| {
            routing.routes(|route| mount(route, "/webhooks/monobank"));
        })
        .create();
    for api in ["personal", "acquiring", "installment"] {
        app.post(format!("/webhooks/monobank/{api}"))
            .header("sec-fetch-site", "cross-site")
            .header("content-type", "multipart/form-data; boundary=x")
            .body("--x\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n--x--\r\n")
            .await
            .assert_status(401);
    }
}

/// A signed body that is not JSON, sent as `application/json`, reaches the personal
/// receiver, which hands it on as `Unparsed` and answers 200. Laravel's `Request` would
/// parse it first and answer 400.
#[laravel::test]
async fn a_signed_body_that_is_not_json_reaches_the_receiver() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use k256::ecdsa::signature::Signer as _;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const BODY: &str = "not json";
    const KEY_ID: &str = "2626ff34473bb66260b930af946fa9641a06bcd4";
    let key = k256::ecdsa::SigningKey::from_slice(&(1..=32).collect::<Vec<u8>>()).unwrap();
    let bank = MockServer::start().await;
    let point = key.verifying_key().to_sec1_point(false);
    Mock::given(method("GET"))
        .and(path("/bank/sync"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "serverKeyId": KEY_ID,
            "serverPubKey": STANDARD.encode(point.as_bytes()),
            "serverTimeMsec": 1_755_509_467_397_i64,
        })))
        .mount(&bank)
        .await;
    let uri = bank.uri();
    let app = base()
        .with_services(move |app| {
            app.singleton(move |_| {
                let uri = uri.clone();
                async move {
                    let client = monobank::personal::PublicClient::builder()
                        .base_url(uri)
                        .retry(monobank::RetryPolicy::none())
                        .build()?;
                    Ok(monobank::personal::webhook::Receiver::builder()
                        .key_client(client)
                        .build()?)
                }
            });
        })
        .with_routing(|routing, _| {
            routing.routes(|route| mount(route, "/webhooks/monobank"));
        })
        .create();
    let signature: k256::ecdsa::Signature = key.sign(BODY.as_bytes());
    let response = app
        .post("/webhooks/monobank/personal")
        .header("sec-fetch-site", "cross-site")
        .header("content-type", "application/json")
        .header("x-key-id", KEY_ID)
        .header("x-sign", STANDARD.encode(signature.to_bytes()))
        .body(BODY)
        .await;
    response.assert_status(200);
}

/// A handler that panics: 500, reported as `WebhookFailed("Handler")` with no source, and
/// the panic's message in no log line (a `JoinError` as the source would carry it).
#[laravel::test]
async fn a_panic_in_the_handler_stays_out_of_the_log() {
    let capture = support::Capture::default();
    tracing::subscriber::set_global_default(capture.clone()).unwrap();
    let app = base()
        .with_routing(|routing, _| {
            routing.routes(|route| {
                route.post("/webhooks/monobank/panics", installment_panics);
            });
        })
        .create();
    let response = post(
        &app,
        "/webhooks/monobank/panics",
        Some(INSTALLMENT_SIGNATURE),
    )
    .await;
    response.assert_status(500);
    response.assert_error_where::<WebhookFailed>(|error| error.0 == "Handler");
    let reported = response.error().unwrap();
    assert_eq!(reported.chain().count(), 1);
    assert!(
        !reported
            .chain()
            .any(|cause| cause.to_string().contains(PANIC_MARKER)),
        "{reported:?}"
    );
    let lines = capture.lines.lock().unwrap().clone();
    // The report itself was captured, so an empty capture cannot pass.
    assert!(
        lines
            .iter()
            .any(|line| line.contains("monobank webhook failed: Handler")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains(PANIC_MARKER)),
        "{lines:?}"
    );
}
