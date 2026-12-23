//! The same pattern as the handlers in the receivers' docs, for an app that does not use
//! the provider, compiled and run against `laravel-rust` 0.5.0 (the version these docs were checked
//! with), so a change in the framework that breaks them fails a test here. Each one:
//!
//! - returns `laravel::Result<StatusCode>`: Laravel has its own `IntoResponse`, which
//!   does not cover `Result<_, WebhookError>`;
//! - reads the body with `request.content().or_abort(400)?`: `content()` is an `Option`,
//!   `None` for a multipart body;
//! - runs the receiver in `laravel::task::spawn`, which keeps the app's context (a
//!   plain `tokio::spawn` loses it);
//! - maps `WebhookError`: a 4xx to `laravel::abort_with` with a fixed text (an expected
//!   outcome that Laravel does not report), a 5xx to `laravel::Error::new`, which is
//!   reported.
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

use laravel::foundation::ApplicationBuilder;
use laravel::http::StatusCode;
use laravel::http::middleware::PreventRequestForgery;
use laravel::prelude::*;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use monobank::webhook::WebhookError;

// ---- the handlers, the same pattern as in the receivers' docs ------------------------

/// Laravel shows a client error's message to the sender, so a 4xx gets a fixed text, as
/// the package's routes do; a 5xx keeps the error, which Laravel reports.
fn refusal(error: WebhookError) -> laravel::Error {
    if error.status().is_client_error() {
        laravel::abort_with(error.status(), "invalid request")
    } else {
        laravel::Error::new(error.status(), error)
    }
}

async fn personal(
    receiver: Inject<monobank::personal::webhook::Receiver>,
    request: Request,
) -> laravel::Result<StatusCode> {
    let receiver = monobank::personal::webhook::Receiver::clone(&receiver);
    let headers = request.headers().clone();
    // `None` only for a multipart body, which the bank never sends.
    let body = request.content().or_abort(400)?.clone();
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
    .map_err(WebhookError::handler)?
    .map_err(refusal)?;
    Ok(StatusCode::OK)
}

async fn acquiring(
    receiver: Inject<monobank::acquiring::webhook::Receiver>,
    request: Request,
) -> laravel::Result<StatusCode> {
    let receiver = monobank::acquiring::webhook::Receiver::clone(&receiver);
    let headers = request.headers().clone();
    let body = request.content().or_abort(400)?.clone();
    laravel::task::spawn(async move {
        receiver
            .handle(&headers, &body, |_invoice| async move {
                Ok::<_, Infallible>(())
            })
            .await
    })
    .await
    .map_err(WebhookError::handler)?
    .map_err(refusal)?;
    Ok(StatusCode::OK)
}

async fn installment(
    receiver: Inject<monobank::installment::webhook::Receiver>,
    request: Request,
) -> laravel::Result<StatusCode> {
    let receiver = monobank::installment::webhook::Receiver::clone(&receiver);
    let headers = request.headers().clone();
    let body = request.content().or_abort(400)?.clone();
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
    .map_err(WebhookError::handler)?
    .map_err(refusal)?;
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

    // A port that was free a moment ago and has no listener now.
    let dead = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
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
    response.assert_reported::<WebhookError>();
}

/// Laravel gives no raw body for a multipart request, so `or_abort(400)` refuses it
/// before the receiver sees it.
#[laravel::test]
async fn a_multipart_body_is_400() {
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
            .assert_status(400);
    }
}
