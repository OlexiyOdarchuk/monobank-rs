//! What the axum router and the actix-web resource share: reporting a rejected POST,
//! running a delivery, and reading the relay API's body.

use std::pin::pin;

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};
use http::HeaderMap;
use monobank_core::webhook::run_detached;
use tracing::Level;

use super::Receiver;
use crate::webhook::{WebhookError, WebhookEvent};

/// What the relay API reads of a body: one byte past the API's limit, so the API sees
/// that it is too large.
pub(super) const API_BODY_CAP: usize = (64 << 10) + 1;

/// Logs a POST answered with an error (the variant and status only, never the body,
/// URL or ids) and gives it to the `on_rejected` hook.
pub(super) fn rejected(receiver: &Receiver, error: &WebhookError) {
    let (variant, status) = (error.log_name(), error.status().as_u16());
    if error.log_level() == Level::WARN {
        tracing::warn!(variant, status, "monobank webhook rejected");
    } else {
        tracing::debug!(variant, status, "monobank webhook rejected");
    }
    if !error.notify(receiver.inner.on_rejected.as_deref()) {
        tracing::warn!(
            variant,
            status,
            "monobank webhook: the on_rejected hook panicked; the answer is unchanged"
        );
    }
}

/// Runs [`Receiver::handle`] on a delivery whose body was read, detached from the
/// request (see `run_detached`), and reports every failure.
pub(super) async fn deliver<B, F, Fut, E>(
    receiver: Receiver,
    headers: HeaderMap,
    body: B,
    handler: F,
) -> Result<(), WebhookError>
where
    B: AsRef<[u8]> + Send + 'static,
    F: FnOnce(WebhookEvent) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), E>> + Send + 'static,
    E: Into<Box<dyn std::error::Error + Send + Sync + 'static>> + Send + 'static,
{
    let reporter = receiver.clone();
    let outcome = run_detached(handler, move |handler| async move {
        let result = receiver.handle(&headers, body.as_ref(), handler).await;
        if let Err(error) = &result {
            rejected(&receiver, error);
        }
        result
    })
    .await;
    // Only a panic outside the handler is an `Err` here; the claim then runs out with
    // its lease.
    outcome.unwrap_or_else(|error| {
        rejected(&reporter, &error);
        Err(error)
    })
}

/// The body, read up to `cap` bytes; a body that breaks off is what came of it.
pub(super) async fn read_capped<S, E>(stream: S, cap: usize) -> Vec<u8>
where
    S: Stream<Item = Result<Bytes, E>>,
{
    let mut stream = pin!(stream);
    let mut out = Vec::new();
    while out.len() < cap {
        match stream.next().await {
            Some(Ok(chunk)) => {
                let room = cap - out.len();
                out.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
            }
            _ => break,
        }
    }
    out
}
