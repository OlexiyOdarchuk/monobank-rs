//! The ready actix-web resource of the token endpoint (feature `actix-web`): the same
//! answers as the axum router, from the same code.

use actix_web::HttpRequest;
use actix_web::web::{self, Bytes, Payload};
use monobank_core::webhook::__actix::{BodyError, read_body, request_headers, response};

use super::{
    MAX_TOKEN_REQUEST_BYTES, MalformedTokenRequest, TokenEndpoint, TokenError, answer,
    method_not_allowed,
};

impl TokenEndpoint {
    /// A ready [`actix_web::Resource`] for the address given as `token_url`, at `path`:
    /// the same answers as `into_router` (feature `axum`), built by the same code; see
    /// the table of [`TokenEndpoint`].
    ///
    /// `POST` runs [`issue`](Self::issue). A body over [`MAX_TOKEN_REQUEST_BYTES`] is
    /// refused with 413 while it is read (by its `Content-Length` before any of it),
    /// whatever the app's `PayloadConfig`, and one that does not arrive whole is
    /// answered 408 (actix-web's own answer would be 400). Both are reported with
    /// [`refuse_too_large`](Self::refuse_too_large) and
    /// [`refuse_incomplete_body`](Self::refuse_incomplete_body), so
    /// [`on_rejected`](super::TokenEndpointBuilder::on_rejected) sees them like any
    /// refusal. A header that actix-web takes and the `http` crate refuses is answered
    /// 400, as a malformed request. Other methods get 405 with `Allow: POST`.
    /// The whole body must arrive within [`body_timeout`](super::TokenEndpointBuilder::body_timeout)
    /// (10 seconds by default) or the endpoint reports an incomplete body (408).
    ///
    /// actix-web builds the app once per worker thread, so clone the endpoint into the
    /// factory (it is an `Arc` inside). Needs the `actix-web` feature.
    ///
    /// ```no_run
    /// use actix_web::{App, HttpServer};
    /// use monobank_business::Secret;
    /// use monobank_business::webhook::{TokenCredentials, TokenEndpoint};
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let tokens = TokenEndpoint::new(TokenCredentials::new(
    ///     "shop-webhooks",
    ///     Secret::new("a-random-secret-of-32-bytes-or-more"),
    /// ))?;
    /// HttpServer::new(move || {
    ///     App::new().service(tokens.clone().into_actix_resource("/webhooks/monobank/token"))
    /// })
    /// .bind(("0.0.0.0", 8080))?
    /// .run()
    /// .await?;
    /// # Ok(())
    /// # }
    /// ```
    #[must_use = "the resource does nothing until it is added to an App"]
    pub fn into_actix_resource(self, path: &str) -> actix_web::Resource {
        let post = move |request: HttpRequest, payload: Payload| {
            let tokens = self.clone();
            async move {
                let Some(headers) = request_headers(&request) else {
                    // A header actix-web took and `http` 1 refuses: answered and reported
                    // as any malformed request, in the endpoint's JSON.
                    let error = TokenError::Malformed(MalformedTokenRequest {
                        field: None,
                        problem: "a request header is not valid",
                    });
                    tokens.rejected(&error);
                    return response(answer(Err(error)).map(Bytes::from));
                };
                let issued = match read_body(
                    &request,
                    payload,
                    MAX_TOKEN_REQUEST_BYTES,
                    tokens.inner.body_timeout,
                )
                .await
                {
                    Ok(body) => tokens.issue(&headers, &body),
                    // Refused before `issue` sees it, so reported here.
                    Err(BodyError::TooLarge) => Err(tokens.refuse_too_large()),
                    Err(BodyError::Incomplete) => Err(tokens.refuse_incomplete_body()),
                };
                response(answer(issued).map(Bytes::from))
            }
        };
        web::resource(path)
            .route(web::post().to(post))
            .default_service(web::to(|| async {
                response(method_not_allowed().map(Bytes::from))
            }))
    }
}
