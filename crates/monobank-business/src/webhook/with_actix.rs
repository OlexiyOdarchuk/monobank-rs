//! The ready actix-web resource (feature `actix-web`): the same answers, limits and
//! reports as the axum router.

use actix_web::web::{self, Payload};
use actix_web::{HttpRequest, ResponseError as _};
use monobank_core::webhook::__actix::{
    BodyError, accepted, malformed_headers, not_allowed, read_body, request_headers,
};

use super::{BoxError, Receiver, WebhookEvent};

impl Receiver {
    /// A ready [`actix_web::Resource`] for the registered hook URL at `path`: POST runs
    /// [`handle`](Self::handle) with `handler`; other methods get 405. It answers as
    /// `into_router` (feature `axum`) does.
    ///
    /// Bodies over [`max_body_bytes`](super::ReceiverBuilder::max_body_bytes) are
    /// refused with 413 while they are read (by their `Content-Length` before any of
    /// it), whatever the app's `PayloadConfig`, and a body that does not arrive whole is
    /// answered 408, which the bank retries (actix-web's own answer, 400, it would not).
    /// Both are logged and given to [`on_rejected`](super::ReceiverBuilder::on_rejected)
    /// like any failure.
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
    /// then. If the handler panics, the answer is 500 and its
    /// claim is released for a retry; a panic elsewhere (a deduper's) is answered 500 and
    /// reported too, and its claim runs out with the lease.
    ///
    /// actix-web builds the app once per worker thread, so clone the receiver and the
    /// handler into the factory. Needs the `actix-web` feature.
    ///
    /// ```no_run
    /// use actix_web::{App, HttpServer};
    /// use monobank_business::Secret;
    /// use monobank_business::webhook::{Receiver, WebhookEvent};
    ///
    /// async fn on_event(event: WebhookEvent) -> Result<(), std::convert::Infallible> {
    ///     if let WebhookEvent::Payment(payment) = event {
    ///         println!("{:?}", payment.kind);
    ///     }
    ///     Ok(())
    /// }
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let secret = Secret::new(std::env::var("MONOBANK_BUSINESS_WEBHOOK_SIGNING_SECRET")?);
    /// // The tokens your token endpoint issued and that are in force.
    /// let receiver = Receiver::builder(secret, || None::<Secret>).build()?;
    /// HttpServer::new(move || {
    ///     App::new().service(
    ///         receiver
    ///             .clone()
    ///             .into_actix_resource("/webhooks/monobank/business", on_event),
    ///     )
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
        E: Into<BoxError> + Send + 'static,
    {
        let limit = self.inner.max_body;
        let post = move |request: HttpRequest, payload: Payload| {
            let receiver = self.clone();
            let handler = handler.clone();
            async move {
                let Some(headers) = request_headers(&request) else {
                    return malformed_headers();
                };
                let body =
                    match read_body(&request, payload, limit, receiver.inner.body_timeout).await {
                        Ok(body) => body,
                        // Refused before `handle` sees it, so reported here.
                        Err(BodyError::TooLarge) => {
                            return receiver.refuse_too_large().error_response();
                        }
                        Err(BodyError::Incomplete) => {
                            return receiver.refuse_incomplete_body().error_response();
                        }
                    };
                match receiver.deliver(headers, body, handler).await {
                    Ok(()) => accepted(),
                    Err(error) => error.error_response(),
                }
            }
        };
        web::resource(path)
            .route(web::post().to(post))
            .default_service(not_allowed("POST"))
    }
}
