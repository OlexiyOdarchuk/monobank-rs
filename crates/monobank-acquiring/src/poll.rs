//! Waiting for an invoice to settle by reading its status: for a lost webhook, and for
//! `expired`, which the bank sends a webhook for in two cases only (a hold not finalized
//! in time, and an unpaid invoice created with `saveCardData`).

use std::time::Duration;

use monobank_core::{Error, Result};
use tokio::time::Instant;

use crate::client::Client;
use crate::common::InvoiceId;
use crate::invoice::{Invoice, InvoiceStatus};

/// The pause between two reads unless told otherwise: 2 s.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The shortest pause between two reads: 500 ms. A shorter one is raised to it.
pub const MIN_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// The longest wait [`PollOptions::new`] accepts: 30 days, the longest an invoice can
/// be paid. A longer one is cut to it.
const MAX_POLL_TIMEOUT: Duration = Duration::from_secs(30 * 24 * 3600);

/// How [`Client::poll_invoice`] waits: for how long at most, how often it reads, and
/// whether `hold` ends the wait.
///
/// ```
/// use std::time::Duration;
///
/// use monobank_acquiring::poll::PollOptions;
///
/// // Wait up to 10 minutes, reading every 5 s; a hold is what we wait for.
/// let options = PollOptions::new(Duration::from_secs(600))
///     .interval(Duration::from_secs(5))
///     .stop_on_hold();
/// # let _ = options;
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub struct PollOptions {
    timeout: Duration,
    interval: Duration,
    stop_on_hold: bool,
}

impl PollOptions {
    /// Waits at most `timeout` from the call, reading every
    /// [`DEFAULT_POLL_INTERVAL`]. The time spent waiting for the client's rate limiter,
    /// for retries and for an answer counts too: when the time is up in the middle of a
    /// request, the request is dropped and the poll ends. A `timeout` over 30 days is
    /// cut to 30 days.
    pub fn new(timeout: Duration) -> Self {
        Self {
            timeout: timeout.min(MAX_POLL_TIMEOUT),
            interval: DEFAULT_POLL_INTERVAL,
            stop_on_hold: false,
        }
    }

    /// The pause between the end of one read and the start of the next. Default
    /// [`DEFAULT_POLL_INTERVAL`]; at least [`MIN_POLL_INTERVAL`]. The bank documents no
    /// limit for `invoice/status`, and asks not to use it as the main way to follow an
    /// invoice: keep it modest.
    pub fn interval(mut self, interval: Duration) -> Self {
        self.interval = interval.max(MIN_POLL_INTERVAL);
        self
    }

    /// Ends the wait at `hold` as well, for a hold you then capture with
    /// [`Client::finalize_invoice`]. By default `hold` is waited through.
    pub fn stop_on_hold(mut self) -> Self {
        self.stop_on_hold = true;
        self
    }

    fn is_done(&self, status: &InvoiceStatus) -> bool {
        status.is_terminal() || (self.stop_on_hold && *status == InvoiceStatus::Hold)
    }
}

/// How [`Client::poll_invoice`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
#[must_use]
pub enum PollOutcome {
    /// The invoice reached a status that ends the wait: one that
    /// [`is_terminal`](InvoiceStatus::is_terminal) (`success`, `failure`, `reversed`,
    /// `expired`), or `hold` with [`PollOptions::stop_on_hold`].
    Done(Invoice),
    /// The time ran out first. Holds the last state read, if any was: the invoice may
    /// still change, read it again later.
    TimedOut(Option<Invoice>),
}

impl Client {
    /// Reads an invoice's status until it settles or the time runs out: what to do
    /// when a webhook did not come, and how to see `expired` for an invoice that gets
    /// no webhook for it (see [`InvoiceStatus`]).
    ///
    /// Calls `GET /api/merchant/invoice/status?invoiceId=...`
    /// ([`invoice_status`](Self::invoice_status);
    /// [official docs](https://monobank.ua/api-docs/acquiring/methods/ia/get--api--merchant--invoice--status))
    /// at once, then after each [`interval`](PollOptions::interval), until the status
    /// [`is_terminal`](InvoiceStatus::is_terminal) (or is `hold`, with
    /// [`stop_on_hold`](PollOptions::stop_on_hold)). **Not every expired invoice sends a
    /// webhook**: the `invoice/create` docs promise one only for a hold not finalized in
    /// time and for an unpaid invoice created with `saveCardData`, and the
    /// `payment-direct` and `wallet/payment` docs promise none. For the rest, a receiver
    /// alone never learns that an unpaid invoice is dead.
    ///
    /// Every read goes through the client's rate limiter and retries; waiting for them
    /// counts against the timeout. A 429 the retries did not get past is waited out
    /// (its `Retry-After`, or twice the interval) and the poll goes on; so does a
    /// transport error or a 5xx, after one interval. The poll returns
    /// as soon as no further read fits before the deadline, and drops a read still
    /// running at the deadline; it then answers [`PollOutcome::TimedOut`] with the last
    /// state read, never an error. Nothing runs in the background: dropping the future
    /// stops the poll.
    ///
    /// The bank asks not to use the status call as the main way to follow invoices;
    /// webhooks are (see [`webhook`](crate::webhook)).
    ///
    /// # Errors
    ///
    /// The first error of [`invoice_status`](Self::invoice_status) that will not pass by
    /// waiting ends the poll: [`Error::Api`] with a 4xx other than 429 (an unknown
    /// invoice, a bad token), [`Error::Decode`] and the like. [`Error::InvalidRequest`]
    /// if `invoice` is blank, before anything is sent. A 429, a 5xx or
    /// [`Error::Transport`] is not returned: the poll reads again, and if the time runs
    /// out first the answer is [`PollOutcome::TimedOut`] with the last state read.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::time::Duration;
    ///
    /// use monobank_acquiring::poll::{PollOptions, PollOutcome};
    /// use monobank_acquiring::{Client, InvoiceId};
    ///
    /// # async fn run() -> monobank_acquiring::Result<()> {
    /// let client = Client::new(std::env::var("MONO_ACQUIRING_TOKEN").unwrap_or_default());
    /// let id = InvoiceId::new("p2_9ZgpZVsl3");
    /// match client.poll_invoice(&id, PollOptions::new(Duration::from_secs(300))).await? {
    ///     PollOutcome::Done(invoice) => println!("{}: {}", invoice.invoice_id, invoice.status),
    ///     PollOutcome::TimedOut(last) => println!("still open: {:?}", last.map(|i| i.status)),
    ///     _ => {}
    /// }
    /// # Ok(())
    /// # }
    /// ```
    #[doc(alias = "/api/merchant/invoice/status")]
    #[doc(alias = "PollInvoice")]
    pub async fn poll_invoice(
        &self,
        invoice: &InvoiceId,
        options: PollOptions,
    ) -> Result<PollOutcome> {
        poll_with(|| self.invoice_status(invoice), &options).await
    }
}

/// The loop of [`Client::poll_invoice`], over any way to read the invoice.
async fn poll_with<F, Fut>(mut read: F, options: &PollOptions) -> Result<PollOutcome>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Invoice>>,
{
    let deadline = Instant::now() + options.timeout;
    let mut last = None;
    loop {
        let pause = match tokio::time::timeout_at(deadline, read()).await {
            Err(_elapsed) => return Ok(PollOutcome::TimedOut(last)),
            Ok(Ok(invoice)) => {
                if options.is_done(&invoice.status) {
                    return Ok(PollOutcome::Done(invoice));
                }
                last = Some(invoice);
                options.interval
            }
            Ok(Err(Error::Api(error))) if error.is_rate_limited() => error
                .retry_after()
                .unwrap_or_else(|| options.interval.saturating_mul(2))
                .max(options.interval),
            // The client's own retries are spent, but the poll still has time: a
            // network failure or a 5xx may pass, so it waits and reads again.
            Ok(Err(Error::Transport(_))) => options.interval,
            Ok(Err(Error::Api(error))) if error.status().is_server_error() => options.interval,
            Ok(Err(error)) => return Err(error),
        };
        // `Retry-After` is the bank's number: it may be past anything `Instant` holds.
        match Instant::now().checked_add(pause) {
            Some(next) if next < deadline => tokio::time::sleep_until(next).await,
            _ => return Ok(PollOutcome::TimedOut(last)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    fn invoice(status: &str) -> Invoice {
        serde_json::from_str(&format!(
            r#"{{"invoiceId":"i","status":"{status}","amount":1,"ccy":980}}"#
        ))
        .unwrap()
    }

    /// Answers `statuses` in order (the last one again after that), and counts reads.
    fn bank(
        statuses: &[&'static str],
    ) -> (
        impl FnMut() -> std::future::Ready<Result<Invoice>>,
        Arc<AtomicUsize>,
    ) {
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&reads);
        let statuses = statuses.to_vec();
        let read = move || {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            let status = statuses[n.min(statuses.len() - 1)];
            std::future::ready(Ok(invoice(status)))
        };
        (read, reads)
    }

    #[tokio::test(start_paused = true)]
    async fn stops_at_a_terminal_status() {
        let (read, reads) = bank(&["created", "processing", "success"]);
        let started = Instant::now();
        let outcome = poll_with(read, &PollOptions::new(Duration::from_secs(60)))
            .await
            .unwrap();
        assert_eq!(outcome, PollOutcome::Done(invoice("success")));
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        assert_eq!(started.elapsed(), 2 * DEFAULT_POLL_INTERVAL);
    }

    #[tokio::test(start_paused = true)]
    async fn expired_ends_the_wait() {
        let (read, _) = bank(&["created", "expired"]);
        let outcome = poll_with(read, &PollOptions::new(Duration::from_secs(60)))
            .await
            .unwrap();
        assert_eq!(outcome, PollOutcome::Done(invoice("expired")));
    }

    #[tokio::test(start_paused = true)]
    async fn hold_ends_the_wait_only_when_asked() {
        let (read, _) = bank(&["processing", "hold", "success"]);
        let options = PollOptions::new(Duration::from_secs(60));
        assert_eq!(
            poll_with(read, &options.stop_on_hold()).await.unwrap(),
            PollOutcome::Done(invoice("hold"))
        );
        let (read, _) = bank(&["processing", "hold", "success"]);
        assert_eq!(
            poll_with(read, &options).await.unwrap(),
            PollOutcome::Done(invoice("success"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn times_out_with_the_last_state_and_no_read_past_the_deadline() {
        let (read, reads) = bank(&["created"]);
        let started = Instant::now();
        let options = PollOptions::new(Duration::from_secs(10)).interval(Duration::from_secs(3));
        let outcome = poll_with(read, &options).await.unwrap();
        assert_eq!(outcome, PollOutcome::TimedOut(Some(invoice("created"))));
        // Reads at 0, 3, 6, 9 s; the next would be at 12 s, past the deadline.
        assert_eq!(reads.load(Ordering::SeqCst), 4);
        assert_eq!(started.elapsed(), Duration::from_secs(9));
    }

    #[tokio::test(start_paused = true)]
    async fn a_read_hanging_at_the_deadline_is_a_timeout_with_the_last_state() {
        // go-monobank-sdk returned the raw deadline error and no state here.
        let reads = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&reads);
        let read = move || {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 0 {
                    Ok(invoice("processing"))
                } else {
                    std::future::pending().await
                }
            }
        };
        let started = Instant::now();
        let outcome = poll_with(read, &PollOptions::new(Duration::from_secs(10)))
            .await
            .unwrap();
        assert_eq!(outcome, PollOutcome::TimedOut(Some(invoice("processing"))));
        assert_eq!(started.elapsed(), Duration::from_secs(10));
    }

    #[tokio::test(start_paused = true)]
    async fn the_first_read_hanging_times_out_with_nothing() {
        let outcome = poll_with(
            std::future::pending::<Result<Invoice>>,
            &PollOptions::new(Duration::from_secs(5)),
        )
        .await
        .unwrap();
        assert_eq!(outcome, PollOutcome::TimedOut(None));
    }

    #[test]
    fn the_interval_has_a_floor_and_the_timeout_a_ceiling() {
        let options = PollOptions::new(Duration::MAX).interval(Duration::ZERO);
        assert_eq!(options.interval, MIN_POLL_INTERVAL);
        assert_eq!(options.timeout, MAX_POLL_TIMEOUT);
    }
}
