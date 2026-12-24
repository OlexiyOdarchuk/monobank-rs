//! The ready actix-web resource (feature `actix-web`): the same answers, limits and
//! reports as the axum router.

use actix_web::web::{self, Payload};
use actix_web::{HttpRequest, ResponseError as _};
use monobank_core::webhook::__actix::{
    BodyError, accepted, malformed_headers, read_body, request_headers, request_method, response,
};

use super::Receiver;
use super::serving::{API_BODY_CAP, deliver, read_capped, rejected};
use crate::webhook::{WebhookError, WebhookEvent};

impl Receiver {
    /// A ready [`actix_web::Resource`] for the webhook URL at `path`: GET (and HEAD)
    /// answers 200 (the bank's check of the URL), POST runs [`handle`](Self::handle)
    /// with `handler`, other methods get 405. A POST without a body (the bank's test of
    /// a corporate webhook's URL) is answered 200 without the handler. It answers as
    /// [`into_router`](Self::into_router) (feature `axum`) does.
    ///
    /// Give `path` with a secret segment (see [the module docs](super::super#the-url)),
    /// such as `/webhooks/monobank/personal/<secret>`. It matches that path but not the
    /// path with a trailing slash, so set the webhook's URL without one. Bodies over
    /// [`max_body_bytes`](super::ReceiverBuilder::max_body_bytes) are refused with 413
    /// while they are read (by their `Content-Length` before any of it), whatever the
    /// app's `PayloadConfig`. A handler error answers 500 and the event is released, so
    /// the bank delivers it again; other failures answer [`WebhookError::status`] with
    /// a short fixed text (503 for a delivery of an event another one is processing).
    ///
    /// Each POST runs in a task of its own (`tokio::spawn`, on the worker's runtime),
    /// so the handler finishes even when the bank hangs up after 5 s and actix-web drops
    /// the request, and is not stopped halfway. If the handler panics, the answer is 500
    /// and the event is released, so the redelivery runs it again.
    ///
    /// Every failure (a body over the limit and a panic outside the handler included)
    /// is logged with its variant and status, and given to
    /// [`on_rejected`](super::ReceiverBuilder::on_rejected) if set. Other failures to
    /// read the body, such as a client that disconnects halfway, are answered as
    /// actix-web answers them and not reported.
    ///
    /// actix-web builds the app once per worker thread, so clone the receiver and the
    /// handler into the factory. Needs the `actix-web` feature.
    ///
    /// ```no_run
    /// use actix_web::{App, HttpServer};
    /// use monobank_personal::webhook::{Receiver, WebhookEvent};
    ///
    /// async fn on_event(event: WebhookEvent) -> Result<(), std::convert::Infallible> {
    ///     if let Some(event) = event.as_statement_item() {
    ///         println!("{} kopiyky", event.statement_item.amount);
    ///     }
    ///     Ok(())
    /// }
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let secret = std::env::var("MONOBANK_PERSONAL_WEBHOOK_PATH_SECRET")?;
    /// let path = format!("/webhooks/monobank/personal/{secret}");
    /// let receiver = Receiver::new();
    /// HttpServer::new(move || {
    ///     App::new().service(receiver.clone().into_actix_resource(&path, on_event))
    /// })
    /// .bind(("0.0.0.0", 8080))?
    /// .run()
    /// .await?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn into_actix_resource<F, Fut, E>(self, path: &str, handler: F) -> actix_web::Resource
    where
        F: Fn(WebhookEvent) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>> + Send + 'static,
    {
        // Red-run stub: no behaviour yet.
        let _ = (self, handler);
        web::resource(path)
    }

    /// A ready [`actix_web::Route`] for the relay's HTTP API ([`RelayApi`]): every
    /// request goes to [`Relay::serve`](crate::webhook::relay::Relay::serve), with the
    /// client address of the connection ([`HttpRequest::peer_addr`]; see
    /// [`RelayApi::trusted_proxies`] behind a proxy). The twin of
    /// [`relay_api_router`](Self::relay_api_router) (feature `axum`).
    ///
    /// Give it to [`App::default_service`](actix_web::App::default_service), so it
    /// answers every path the app does not route elsewhere, and add the webhook's
    /// resource as a service if the ingress is on the same host. Bodies are read up to
    /// the API's limit of 64 KiB and one byte more, so a larger body gets the API's own
    /// `400 BAD_REQUEST`.
    ///
    /// Needs the `actix-web` feature.
    ///
    /// [`RelayApi`]: crate::webhook::relay::RelayApi
    /// [`RelayApi::trusted_proxies`]: crate::webhook::relay::RelayApi::trusted_proxies
    ///
    /// ```no_run
    /// use actix_web::{App, HttpServer};
    /// use monobank_personal::webhook::relay::RelayApi;
    /// use monobank_personal::webhook::{Receiver, WebhookEvent};
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let receiver = Receiver::builder()
    ///     .relay_any_account()
    ///     .relay_api(RelayApi::new("https://relay.example/mono/hook"))
    ///     .build()?;
    /// HttpServer::new(move || {
    ///     App::new()
    ///         .service(receiver.clone().into_actix_resource("/mono/hook", |_: WebhookEvent| async {
    ///             Ok::<_, std::convert::Infallible>(())
    ///         }))
    ///         .default_service(receiver.relay_api_actix_service())
    /// })
    /// .bind(("0.0.0.0", 8443))?
    /// .run()
    /// .await?;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn relay_api_actix_service(&self) -> actix_web::Route {
        // Red-run stub: no behaviour yet.
        web::to(async || actix_web::HttpResponse::NotFound().finish())
    }
}

