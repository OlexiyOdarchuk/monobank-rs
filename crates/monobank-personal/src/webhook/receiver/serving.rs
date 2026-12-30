//! What the axum router and the actix-web resource share: running a delivery, and
//! reading the relay API's body.

use std::pin::pin;

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};
use http::HeaderMap;
use monobank_core::webhook::__body::{BodyError, within_timeout};
use monobank_core::webhook::{run_detached, within_limit};

use super::Receiver;
use crate::webhook::{WebhookError, WebhookEvent};

/// What the relay API reads of a body: one byte past the API's limit, so the API sees
/// that it is too large.
const API_BODY_CAP: usize = (64 << 10) + 1;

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
    let limit = receiver.inner.handler_timeout;
    let handler = move |event| within_limit(limit, handler, event);
    let deliveries = reporter.inner.deliveries.clone();
    let outcome = run_detached(&deliveries, handler, move |handler, origin| async move {
        let result = receiver.run(&headers, body.as_ref(), origin, handler).await;
        if let Err(error) = &result {
            receiver.rejected(error);
        }
        result
    })
    .await;
    // Only a panic outside the handler is an `Err` here; the claim then runs out with
    // its lease.
    outcome.unwrap_or_else(|error| {
        reporter.rejected(&error);
        Err(error)
    })
}

impl Receiver {
    /// The relay API's body, or `None` when it did not arrive whole: that is logged and
    /// given to `on_rejected` here, and the route answers `Relay::incomplete_body`.
    pub(super) async fn read_relay_body<S, E>(&self, stream: S) -> Option<Vec<u8>>
    where
        S: Stream<Item = Result<Bytes, E>>,
    {
        let read = within_timeout(self.inner.body_timeout, async {
            let mut stream = pin!(stream);
            let mut out = Vec::new();
            while out.len() < API_BODY_CAP {
                let Some(chunk) = stream.next().await else {
                    break;
                };
                let chunk = chunk.map_err(|_| BodyError::Incomplete)?;
                let room = API_BODY_CAP - out.len();
                out.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
            }
            Ok::<_, BodyError>(out)
        })
        .await;
        match read {
            Ok(Ok(body)) => Some(body),
            Ok(Err(_)) | Err(_) => {
                self.rejected(&WebhookError::IncompleteBody);
                None
            }
        }
    }
}
