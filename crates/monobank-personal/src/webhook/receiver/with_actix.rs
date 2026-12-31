//! The ready actix-web resource (feature `actix-web`): the same answers, limits and
//! reports as the axum router.

use actix_web::web::{self, Payload};
use actix_web::{HttpRequest, ResponseError as _};
use monobank_core::webhook::__actix::{
    BodyError, accepted, malformed_headers, not_allowed, read_body, request_headers,
    request_method, response,
};

use super::Receiver;
use super::serving::deliver;
use crate::webhook::WebhookEvent;

impl Receiver {
    /// A ready [`actix_web::Resource`] for the webhook URL at `path`: GET (and HEAD)
    /// answers 200 (the bank's check of the URL), POST runs [`handle`](Self::handle)
    /// with `handler`, other methods get 405. A POST without a body (the bank's test of
    /// a corporate webhook's URL) is answered 200 without the handler. It answers as
    /// `into_router` (feature `axum`) does.
    ///
    /// Give `path` with a secret segment (see [the module docs](super::super#the-url)),
    /// such as `/webhooks/monobank/personal/<secret>`. It matches that path but not the
    /// path with a trailing slash, so set the webhook's URL without one. The headers are
    /// checked first: a request whose `X-Sign` is missing or cannot be a signature is
    /// answered 401 without waiting for its body (one with no body at all is the bank's
    /// test, 200). Bodies over
    /// [`max_body_bytes`](super::ReceiverBuilder::max_body_bytes) are refused with 413
    /// while they are read (by their `Content-Length` before any of it), whatever the
    /// app's `PayloadConfig`. A handler error answers 500 and the event is released, so
    /// a retry can run the handler again; other failures answer
    /// [`WebhookError::status`](crate::webhook::WebhookError::status) with
    /// a short fixed text (503 for a delivery of an event another process is handling).
    ///
    /// [`body_timeout`](super::ReceiverBuilder::body_timeout) gives the whole body
    /// 10 seconds by default. A timeout is reported as an incomplete body (408).
    /// The handler runs outside this limit.
    ///
    /// Each POST runs in a task of its own (`tokio::spawn`, on the worker's runtime), so
    /// the handler must be `Send` here too. A bank that hangs up does not stop it:
    /// actix-web keeps the request of a client that closes its side, and the task finishes
    /// the delivery even when a request is dropped. A server that stops may: a worker
    /// without connections ends at once, and at the shutdown timeout every worker does, each
    /// with the tasks on its runtime. A handler whose sender reset the connection is then cut,
    /// and its claim stays until the lease runs out. So stop in this order:
    /// `ServerHandle::pause`, [`wait_for_handlers`](Self::wait_for_handlers) on a clone of
    /// the receiver, `ServerHandle::stop(true)`, whose shutdown timeout begins only
    /// then. If the handler panics, the answer is 500
    /// and the event is released, so a redelivery can run it again.
    ///
    /// Every failure (a body over the limit and a panic outside the handler included)
    /// is logged with its variant and status, and given to
    /// [`on_rejected`](super::ReceiverBuilder::on_rejected) if set. A body cut off mid-request
    /// gets the same reporting and a 408 (`IncompleteBody`).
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
        let limit = self.inner.max_body;
        let corporate = self.inner.corporate;
        let post = move |request: HttpRequest, payload: Payload| {
            let receiver = self.clone();
            let handler = handler.clone();
            async move {
                let Some(headers) = request_headers(&request) else {
                    return malformed_headers();
                };
                let mut payload = payload;
                let read = match receiver.__check_head(&headers, || &mut payload).await {
                    Ok(read) => read,
                    Err(error) => return error.error_response(),
                };
                let timeout = receiver.inner.body_timeout;
                let body = if read {
                    match read_body(&request, payload, limit, timeout).await {
                        Ok(body) => body,
                        // Refused before `handle` sees it, so reported here.
                        Err(BodyError::TooLarge) => {
                            return receiver.refuse_too_large().error_response();
                        }
                        // actix-web's own answer would be 400.
                        Err(BodyError::Incomplete) => {
                            return receiver.refuse_incomplete_body().error_response();
                        }
                    }
                } else {
                    web::Bytes::new()
                };
                match deliver(receiver, headers, body, handler).await {
                    Ok(()) => accepted(),
                    Err(error) => error.error_response(),
                }
            }
        };
        if corporate {
            return web::resource(path)
                .route(web::post().to(post))
                .default_service(not_allowed("POST"));
        }
        web::resource(path)
            .route(web::get().to(async || accepted()))
            .route(web::head().to(async || accepted()))
            .route(web::post().to(post))
            .default_service(not_allowed("GET,HEAD,POST"))
    }

    /// A ready [`actix_web::Route`] for the relay's HTTP API ([`RelayApi`]): every
    /// request goes to [`Relay::serve`](crate::webhook::relay::Relay::serve), with the
    /// client address of the connection ([`HttpRequest::peer_addr`]; see
    /// [`RelayApi::trusted_proxies`] behind a proxy). The twin of
    /// `relay_api_router` (feature `axum`).
    ///
    /// Give it to [`App::default_service`](actix_web::App::default_service), so it
    /// answers every path the app does not route elsewhere, and add the webhook's
    /// resource as a service if the ingress is on the same host. The route and the
    /// credential are checked first, then the body is read, up to
    /// the API's limit of 64 KiB and one byte more, so a larger body gets the API's own
    /// `400 BAD_REQUEST`.
    /// The receiver's [`body_timeout`](super::ReceiverBuilder::body_timeout)
    /// covers reading the request, excluding the wait for an event. A timeout
    /// or broken stream is logged, sent to `on_rejected` and answered with the API's
    /// own `408 BAD_REQUEST`.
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
    ///         .service(
    ///             receiver
    ///                 .clone()
    ///                 .into_actix_resource("/mono/hook", |_: WebhookEvent| async {
    ///                     Ok::<_, std::convert::Infallible>(())
    ///                 }),
    ///         )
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
        let receiver = self.clone();
        web::to(move |request: HttpRequest, payload: Payload| {
            let receiver = receiver.clone();
            async move {
                let (Some(method), Some(headers)) =
                    (request_method(&request), request_headers(&request))
                else {
                    return malformed_headers();
                };
                let peer = request.peer_addr().map(|address| address.ip());
                let target = request
                    .uri()
                    .path_and_query()
                    .map_or_else(|| request.path().to_owned(), |pq| pq.as_str().to_owned());
                let read_body = || receiver.read_relay_body(payload);
                let answer = receiver
                    .relay()
                    .serve_reading(&method, &target, &headers, read_body, peer)
                    .await;
                response(answer)
            }
        })
    }
}
