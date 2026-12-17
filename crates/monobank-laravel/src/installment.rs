//! Callbacks of Покупка частинами, checked and deduplicated like the other webhooks.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use monobank::installment::{Client, OrderStateInfo};
use monobank::webhook::{DEFAULT_LEASE, Deduper, MemoryDeduper, WebhookError, handle_with};

/// Checks the bank's callbacks with the store's client and runs a handler once per
/// state: the installment counterpart of the personal and acquiring `Receiver`s.
///
/// The SDK checks a callback with
/// [`Client::receive_callback`](monobank::installment::Client::receive_callback) and
/// leaves deduplication to the caller; this adds a [`Deduper`] (by default a
/// [`MemoryDeduper`], lost on restart) keyed by `order_id|state|order_sub_state`, so
/// the same state delivered twice runs the handler once. The provider registers one
/// when the installment client is configured; replace it in `with_services` to share
/// the deduper between instances.
#[derive(Clone)]
pub struct InstallmentReceiver {
    client: Client,
    dedup: Arc<dyn Deduper>,
    lease: Duration,
}

impl std::fmt::Debug for InstallmentReceiver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstallmentReceiver")
            .field("client", &self.client)
            .field("dedup_lease", &self.lease)
            .finish_non_exhaustive()
    }
}

impl InstallmentReceiver {
    /// A receiver that checks callbacks with `client`'s store secret, with a
    /// [`MemoryDeduper`] and the default lease.
    #[must_use]
    pub fn new(client: Client) -> Self {
        Self {
            client,
            dedup: Arc::new(MemoryDeduper::new()),
            lease: DEFAULT_LEASE,
        }
    }

    /// Uses another deduper, such as one shared by every instance of the app.
    #[must_use]
    pub fn with_deduper(mut self, deduper: impl Deduper + 'static) -> Self {
        self.dedup = Arc::new(deduper);
        self
    }

    /// Checks a callback (size, the `signature` header, the body) and runs `handler`
    /// on its state, once per state: `Ok` for a new state the handler processed and for
    /// a repeat of one already processed. If the handler fails, the claim is released
    /// and the result is [`WebhookError::Handler`] (500), so the bank's next delivery
    /// runs it again.
    ///
    /// # Errors
    ///
    /// [`WebhookError`]: 413 too large, 401 a missing or wrong signature, 400 not an
    /// order state, 503 another delivery of the state is being handled or the deduper
    /// failed, 500 the handler failed. [`WebhookError::status`] is the answer.
    pub async fn handle<F, Fut, E>(
        &self,
        headers: &laravel::http::HeaderMap,
        body: &[u8],
        handler: F,
    ) -> Result<(), WebhookError>
    where
        F: FnOnce(OrderStateInfo) -> Fut,
        Fut: Future<Output = Result<(), E>>,
        E: Into<Box<dyn std::error::Error + Send + Sync + 'static>>,
    {
        let state = self.client.receive_callback(headers, body)?;
        handle_with(&*self.dedup, state, self.lease, handler).await
    }
}
