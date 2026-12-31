//! Waiting for an invoice to settle by reading its status: for a lost webhook, and for
//! `expired`, which the bank sends a webhook for in two cases only (a hold not finalized
//! in time, and an unpaid invoice created with `saveCardData`).

use alloc::boxed::Box;
use core::fmt;
use core::time::Duration;

use monobank_core::{Error, Result, StatusCode};

#[cfg(feature = "tokio")]
use crate::client::Client;
#[cfg(any(feature = "tokio", feature = "blocking", test))]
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
    /// request, the async client drops the request and the poll ends. The blocking
    /// client cannot drop it, so its poll can return long after `timeout`: see
    /// `blocking::Client::poll_invoice`. A `timeout` over 30 days is cut to 30 days.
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
#[derive(Debug)]
#[non_exhaustive]
#[must_use]
#[allow(
    clippy::large_enum_variant,
    reason = "one outcome per poll, matched and moved out at once; a box would only clutter the API"
)]
pub enum PollOutcome {
    /// The invoice reached a status that ends the wait: one that
    /// [`is_terminal`](InvoiceStatus::is_terminal) (`success`, `failure`, `reversed`,
    /// `expired`), or `hold` with [`PollOptions::stop_on_hold`].
    Done(Invoice),
    /// The time ran out first. The invoice may still change: read it again later.
    TimedOut(PollTimeout),
}

/// What was known when the time of a poll ran out ([`PollOutcome::TimedOut`]).
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct PollTimeout {
    /// The last state read, if any was.
    pub last: Option<Invoice>,
    /// Why the state is not newer: the error of the last read that ended, one that was
    /// waited out. `None` if that read gave a state, or if no read ended in time.
    pub error: Option<Error>,
}

/// Why a poll ended before its time: an error that waiting would not cure, with the last
/// state read before it.
///
/// `?` turns it into the SDK's [`Error`], which drops that state; `Display` is the error's
/// own text.
#[derive(Debug)]
#[non_exhaustive]
pub struct PollError {
    /// The last state read, if any was: the invoice may have changed since.
    pub last: Option<Box<Invoice>>,
    /// The error of the read that ended the poll.
    pub error: Error,
}

impl PollError {
    fn new(last: Option<Invoice>, error: Error) -> Self {
        Self {
            last: last.map(Box::new),
            error,
        }
    }
}

impl fmt::Display for PollError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl core::error::Error for PollError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        self.error.source()
    }
}

impl From<PollError> for Error {
    fn from(error: PollError) -> Self {
        error.error
    }
}

/// The steps of an invoice poll, without I/O or a clock: what
/// [`Client::poll_invoice`](crate::Client::poll_invoice) does, for a front-end of your
/// own (a device).
///
/// Read the invoice's status ([`calls::invoice_status`](crate::calls::invoice_status))
/// within [`time_left`](Self::time_left), give the result to [`take`](Self::take), and
/// do what it says: wait and read again, or stop. Time comes in as the time since the
/// poll started, from whatever clock the front-end has. If a read is still running
/// when the time is up, drop it and take [`timed_out`](Self::timed_out).
///
/// ```
/// use std::time::Duration;
///
/// use monobank_acquiring::invoice::Invoice;
/// use monobank_acquiring::poll::{InvoicePoll, PollOptions, PollOutcome, PollStep};
///
/// # fn read(_: Duration) -> monobank_acquiring::Result<Invoice> {
/// #     Ok(serde_json::from_str(r#"{"invoiceId":"p2_x","status":"success","amount":1,"ccy":980}"#).unwrap())
/// # }
/// # fn main() -> monobank_acquiring::Result<()> {
/// let mut poll = InvoicePoll::new(PollOptions::new(Duration::from_secs(300)));
/// let mut elapsed = Duration::ZERO;
/// let outcome = loop {
///     let Some(left) = poll.time_left(elapsed) else {
///         break poll.timed_out();
///     };
///     // Send `calls::invoice_status(&id)?`, waiting at most `left` for the answer.
///     let invoice = read(left);
///     match poll.take(invoice, elapsed)? {
///         PollStep::Wait(pause) => elapsed += pause, // and sleep `pause`
///         PollStep::Done(outcome) => break outcome,
///         _ => unreachable!(),
///     }
/// };
/// assert!(matches!(outcome, PollOutcome::Done(_)));
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use]
pub struct InvoicePoll {
    options: PollOptions,
    /// What [`PollOutcome::TimedOut`] would hold now.
    seen: PollTimeout,
}

/// What [`InvoicePoll::take`] says to do next.
#[derive(Debug)]
#[non_exhaustive]
#[must_use]
#[allow(
    clippy::large_enum_variant,
    reason = "one step per read, matched and moved out at once; a box would only clutter the API"
)]
pub enum PollStep {
    /// Wait this long, then read again; the next read starts before the deadline.
    Wait(Duration),
    /// The poll is over.
    Done(PollOutcome),
}

impl InvoicePoll {
    /// A poll that has read nothing yet.
    pub fn new(options: PollOptions) -> Self {
        Self {
            options,
            seen: PollTimeout::default(),
        }
    }

    /// How long the next read may take, `elapsed` after the start: the time left before
    /// the deadline, or `None` when it is up.
    #[must_use]
    pub fn time_left(&self, elapsed: Duration) -> Option<Duration> {
        self.options
            .timeout
            .checked_sub(elapsed)
            .filter(|left| !left.is_zero())
    }

    /// Takes the result of a read that ended `elapsed` after the start: an invoice, or
    /// the error of [`invoice_status`](crate::calls::invoice_status).
    ///
    /// # Errors
    ///
    /// [`PollError`] with the read's error and the last state when waiting will not help:
    /// [`Error::Api`] with a 4xx other than 408 and 429 or with 501 or 505, [`Error::Decode`],
    /// [`Error::InvalidRequest`] and the like, and an [`Error::Transport`] for a certificate
    /// that is refused, a host that does not speak TLS or a request that cannot be built. A
    /// 408, a 429, a 5xx other than 501 and 505, and any other [`Error::Transport`] are waited
    /// out instead.
    pub fn take(
        &mut self,
        read: Result<Invoice>,
        elapsed: Duration,
    ) -> core::result::Result<PollStep, PollError> {
        let pause = match read {
            Ok(invoice) if self.options.is_done(&invoice.status) => {
                return Ok(PollStep::Done(PollOutcome::Done(invoice)));
            }
            Ok(invoice) => {
                self.seen = PollTimeout {
                    last: Some(invoice),
                    error: None,
                };
                self.options.interval
            }
            Err(error) => {
                let Some(pause) = self.pause_after(&error) else {
                    return Err(PollError::new(self.seen.last.take(), error));
                };
                self.seen.error = Some(error);
                pause
            }
        };
        // Read again only if the next read starts before the deadline.
        match elapsed.checked_add(pause) {
            Some(next) if next < self.options.timeout => Ok(PollStep::Wait(pause)),
            _ => Ok(PollStep::Done(PollOutcome::TimedOut(core::mem::take(
                &mut self.seen,
            )))),
        }
    }

    /// How long to wait after a read that failed; `None` when waiting will not help.
    fn pause_after(&self, error: &Error) -> Option<Duration> {
        let interval = self.options.interval;
        match error {
            // The bank asked for a pause: at least the interval, twice it when it did
            // not say how long.
            // A 408 is the bank asking for a later request too.
            Error::Api(e) if e.is_rate_limited() || e.status() == StatusCode::REQUEST_TIMEOUT => {
                let asked = e.retry_after();
                Some(
                    asked
                        .unwrap_or_else(|| interval.saturating_mul(2))
                        .max(interval),
                )
            }
            // 501 and 505: the server does not do this, now or later.
            Error::Api(e) if matches!(e.status().as_u16(), 501 | 505) => None,
            Error::Api(e) if e.status().is_server_error() => Some(interval),
            Error::Transport(e) if !e.is_permanent() => Some(interval),
            _ => None,
        }
    }

    /// The outcome when the time ran out during a read: [`PollOutcome::TimedOut`] with
    /// the last state read and the last error, if any.
    pub fn timed_out(self) -> PollOutcome {
        PollOutcome::TimedOut(self.seen)
    }
}

#[cfg(feature = "tokio")]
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
    /// counts against the timeout. A 408 or 429 the retries did not get past is waited out
    /// (its `Retry-After`, or twice the interval) and the poll goes on; so does a 5xx (not 501 or 505) or a
    /// transport error that may pass, after one interval. The poll returns
    /// as soon as no further read fits before the deadline, and drops a read still
    /// running at the deadline; it then answers [`PollOutcome::TimedOut`] with the last
    /// state read and the last error ([`PollTimeout`]). Nothing runs in the background: dropping the future
    /// stops the poll.
    ///
    /// The bank asks not to use the status call as the main way to follow invoices;
    /// webhooks are (see [`webhook`](crate::webhook)).
    ///
    /// # Errors
    ///
    /// [`PollError`]: the first error of [`invoice_status`](Self::invoice_status) that will
    /// not pass by waiting, with the last state read before it. That is [`Error::Api`] with a
    /// 4xx other than 408 and 429 (an unknown invoice, a bad token), a 501 or 505,
    /// [`Error::Decode`] and the
    /// like, and [`Error::Transport`] when the host's certificate is refused, the host does
    /// not speak TLS, or the request cannot be built. [`Error::InvalidRequest`]
    /// if `invoice` is blank, before anything is sent. A 408, a 429, another 5xx or
    /// any other [`Error::Transport`] is not returned: the poll reads again, and if the time
    /// runs out first the answer is [`PollOutcome::TimedOut`] with it. In a function that
    /// returns the SDK's `Result`, `?` keeps the error alone.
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
    ///     PollOutcome::TimedOut(seen) => {
    ///         println!("still open: {:?}", seen.last.map(|i| i.status));
    ///         if let Some(error) = seen.error {
    ///             println!("the last read failed: {error}");
    ///         }
    ///     }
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
    ) -> core::result::Result<PollOutcome, PollError> {
        // A blank id is an error even when there is no time to read.
        let _checked =
            crate::calls::invoice_status(invoice).map_err(|error| PollError::new(None, error))?;
        poll_with(|| self.invoice_status(invoice), &options).await
    }
}

/// The loop of [`Client::poll_invoice`], over any way to read the invoice: the steps of
/// [`InvoicePoll`] on tokio's clock, with each read cut at the deadline.
#[cfg(feature = "tokio")]
async fn poll_with<F, Fut>(
    mut read: F,
    options: &PollOptions,
) -> core::result::Result<PollOutcome, PollError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<Invoice>>,
{
    let started = tokio::time::Instant::now();
    let mut poll = InvoicePoll::new(*options);
    loop {
        let Some(left) = poll.time_left(started.elapsed()) else {
            return Ok(poll.timed_out());
        };
        let Ok(result) = tokio::time::timeout(left, read()).await else {
            return Ok(poll.timed_out());
        };
        match poll.take(result, started.elapsed())? {
            PollStep::Wait(pause) => tokio::time::sleep(pause).await,
            PollStep::Done(outcome) => return Ok(outcome),
        }
    }
}

#[cfg(feature = "blocking")]
impl crate::blocking::Client {
    /// Reads an invoice's status until it settles or the time runs out: the blocking
    /// form of [`Client::poll_invoice`](crate::Client::poll_invoice), with the same
    /// steps ([`InvoicePoll`]), sleeping the calling thread between reads.
    ///
    /// Calls `GET /api/merchant/invoice/status?invoiceId=...`
    /// ([official docs](https://monobank.ua/api-docs/acquiring/methods/ia/get--api--merchant--invoice--status))
    /// at once, then after each [`interval`](PollOptions::interval).
    /// Do not call it from an async task: use the async client there.
    ///
    /// # How long it can hold the thread
    ///
    /// Longer than the poll's timeout. A blocking read cannot be dropped at the deadline:
    /// one that started before it runs to its end, and its answer still counts. The
    /// client's [`timeout`](crate::blocking::ClientBuilder::timeout) (60 s by default)
    /// limits each attempt, not the read: the client's retries, the pauses between them
    /// and the wait for its rate limiter before each attempt come on top. With the default settings (3
    /// attempts, pauses of up to 30 s) a poll of 5 s can hold the thread for minutes when
    /// the bank does not answer.
    ///
    /// For a tight poll, give the client
    /// [`RetryPolicy::none`](crate::RetryPolicy::none) (the poll itself reads again after
    /// a failure) or a shorter `timeout`, or both:
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use monobank_acquiring::{RetryPolicy, blocking::Client};
    ///
    /// # fn main() -> monobank_acquiring::Result<()> {
    /// // Without a rate limiter, a read ends at most 5 s after the poll's deadline.
    /// let client = Client::builder("merchant token")
    ///     .retry(RetryPolicy::none())
    ///     .timeout(Duration::from_secs(5))
    ///     .build()?;
    /// # let _ = client;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Client::poll_invoice`](crate::Client::poll_invoice): [`PollError`] with the first
    /// error of `invoice_status` that will not pass by waiting and the last state read, or
    /// with [`Error::InvalidRequest`] for a blank `invoice`. A 408, a 429, another 5xx or an
    /// [`Error::Transport`] that may pass is read again, and if the time runs out first the
    /// answer is [`PollOutcome::TimedOut`] with the last state and the last error.
    #[doc(alias = "/api/merchant/invoice/status")]
    #[doc(alias = "PollInvoice")]
    pub fn poll_invoice(
        &self,
        invoice: &InvoiceId,
        options: PollOptions,
    ) -> core::result::Result<PollOutcome, PollError> {
        // A blank id is an error even when there is no time to read.
        let _checked =
            crate::calls::invoice_status(invoice).map_err(|error| PollError::new(None, error))?;
        let started = std::time::Instant::now();
        let mut poll = InvoicePoll::new(options);
        loop {
            if poll.time_left(started.elapsed()).is_none() {
                return Ok(poll.timed_out());
            }
            let result = self.invoice_status(invoice);
            match poll.take(result, started.elapsed())? {
                PollStep::Wait(pause) => std::thread::sleep(pause),
                PollStep::Done(outcome) => return Ok(outcome),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "tokio")]
    use std::sync::Arc;
    #[cfg(feature = "tokio")]
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(feature = "tokio")]
    use tokio::time::Instant;

    use super::*;
    use crate::prelude::*;

    /// An outcome to compare: errors have no `==`.
    #[derive(Debug, PartialEq)]
    enum End {
        Wait(Duration),
        Done(Invoice),
        /// The last state, and whether there is an error beside it.
        TimedOut(Option<Invoice>, bool),
    }

    fn end(outcome: PollOutcome) -> End {
        match outcome {
            PollOutcome::Done(invoice) => End::Done(invoice),
            PollOutcome::TimedOut(seen) => End::TimedOut(seen.last, seen.error.is_some()),
        }
    }

    fn next(step: core::result::Result<PollStep, PollError>) -> End {
        match step.unwrap() {
            PollStep::Wait(pause) => End::Wait(pause),
            PollStep::Done(outcome) => end(outcome),
        }
    }

    fn invoice(status: &str) -> Invoice {
        serde_json::from_str(&format!(
            r#"{{"invoiceId":"i","status":"{status}","amount":1,"ccy":980}}"#
        ))
        .unwrap()
    }

    /// Answers `statuses` in order (the last one again after that), and counts reads.
    #[cfg(feature = "tokio")]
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

    #[cfg(feature = "tokio")]
    #[tokio::test(start_paused = true)]
    async fn stops_at_a_terminal_status() {
        let (read, reads) = bank(&["created", "processing", "success"]);
        let started = Instant::now();
        let outcome = poll_with(read, &PollOptions::new(Duration::from_secs(60)))
            .await
            .unwrap();
        assert_eq!(end(outcome), End::Done(invoice("success")));
        assert_eq!(reads.load(Ordering::SeqCst), 3);
        assert_eq!(started.elapsed(), 2 * DEFAULT_POLL_INTERVAL);
    }

    #[cfg(feature = "tokio")]
    #[tokio::test(start_paused = true)]
    async fn expired_ends_the_wait() {
        let (read, _) = bank(&["created", "expired"]);
        let outcome = poll_with(read, &PollOptions::new(Duration::from_secs(60)))
            .await
            .unwrap();
        assert_eq!(end(outcome), End::Done(invoice("expired")));
    }

    #[cfg(feature = "tokio")]
    #[tokio::test(start_paused = true)]
    async fn hold_ends_the_wait_only_when_asked() {
        let (read, _) = bank(&["processing", "hold", "success"]);
        let options = PollOptions::new(Duration::from_secs(60));
        assert_eq!(
            end(poll_with(read, &options.stop_on_hold()).await.unwrap()),
            End::Done(invoice("hold"))
        );
        let (read, _) = bank(&["processing", "hold", "success"]);
        assert_eq!(
            end(poll_with(read, &options).await.unwrap()),
            End::Done(invoice("success"))
        );
    }

    #[cfg(feature = "tokio")]
    #[tokio::test(start_paused = true)]
    async fn times_out_with_the_last_state_and_no_read_past_the_deadline() {
        let (read, reads) = bank(&["created"]);
        let started = Instant::now();
        let options = PollOptions::new(Duration::from_secs(10)).interval(Duration::from_secs(3));
        let outcome = poll_with(read, &options).await.unwrap();
        assert_eq!(end(outcome), End::TimedOut(Some(invoice("created")), false));
        // Reads at 0, 3, 6, 9 s; the next would be at 12 s, past the deadline.
        assert_eq!(reads.load(Ordering::SeqCst), 4);
        assert_eq!(started.elapsed(), Duration::from_secs(9));
    }

    #[cfg(feature = "tokio")]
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
        assert_eq!(
            end(outcome),
            End::TimedOut(Some(invoice("processing")), false)
        );
        assert_eq!(started.elapsed(), Duration::from_secs(10));
    }

    #[cfg(feature = "tokio")]
    #[tokio::test(start_paused = true)]
    async fn the_first_read_hanging_times_out_with_nothing() {
        let outcome = poll_with(
            std::future::pending::<Result<Invoice>>,
            &PollOptions::new(Duration::from_secs(5)),
        )
        .await
        .unwrap();
        assert_eq!(end(outcome), End::TimedOut(None, false));
    }

    /// The answer of a call to `invoice/status` with `status`, `headers` and `body`.
    fn answered(
        status: u16,
        headers: &[(&'static str, &'static str)],
        body: &str,
    ) -> Result<Invoice> {
        let mut map = monobank_core::Headers::new();
        for (name, value) in headers {
            map.insert(*name, *value);
        }
        let call = crate::calls::invoice_status(&InvoiceId::new("i")).unwrap();
        let status = StatusCode::from_u16(status).unwrap();
        call.finish(
            &monobank_core::Answer::new(status, &map, body.as_bytes()),
            None,
        )
    }

    fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    fn ten_seconds() -> PollOptions {
        PollOptions::new(secs(10)).interval(secs(2))
    }

    #[test]
    fn time_spent_reading_counts_toward_the_poll_deadline() {
        let interval = Duration::from_millis(500);
        let options = PollOptions::new(Duration::from_millis(1200)).interval(interval);
        // Instant replies allow starts at 0, 500, 1000 ms. Two 100 ms reads
        // put the third start exactly at the deadline, so only two fit.
        for (latency, expected_starts) in [(0, &[0, 500, 1000][..]), (100, &[0, 600][..])] {
            let mut poll = InvoicePoll::new(options);
            let mut elapsed = Duration::ZERO;
            for (index, start) in expected_starts.iter().enumerate() {
                assert_eq!(elapsed, Duration::from_millis(*start));
                elapsed += Duration::from_millis(latency);
                let step = next(poll.take(Ok(invoice("processing")), elapsed));
                if index + 1 == expected_starts.len() {
                    assert_eq!(step, End::TimedOut(Some(invoice("processing")), false));
                } else {
                    assert_eq!(step, End::Wait(interval));
                    elapsed += interval;
                }
            }
        }
    }

    #[test]
    fn the_time_left_is_the_rest_of_the_timeout() {
        let poll = InvoicePoll::new(ten_seconds());
        assert_eq!(poll.time_left(Duration::ZERO), Some(secs(10)));
        assert_eq!(poll.time_left(secs(4)), Some(secs(6)));
        assert_eq!(poll.time_left(secs(10)), None);
        assert_eq!(poll.time_left(secs(11)), None);
    }

    #[test]
    fn a_status_that_ends_the_wait_is_done_whenever_it_comes() {
        for elapsed in [Duration::ZERO, secs(9), secs(30)] {
            let mut poll = InvoicePoll::new(ten_seconds());
            let step = next(poll.take(Ok(invoice("success")), elapsed));
            assert_eq!(step, End::Done(invoice("success")));
        }
        let mut poll = InvoicePoll::new(ten_seconds().stop_on_hold());
        let step = next(poll.take(Ok(invoice("hold")), secs(1)));
        assert_eq!(step, End::Done(invoice("hold")));
        let mut poll = InvoicePoll::new(ten_seconds());
        let step = next(poll.take(Ok(invoice("hold")), secs(1)));
        assert_eq!(step, End::Wait(secs(2)));
    }

    #[test]
    fn an_open_invoice_is_read_again_while_the_next_read_fits() {
        let mut poll = InvoicePoll::new(ten_seconds());
        let step = next(poll.take(Ok(invoice("created")), secs(1)));
        assert_eq!(step, End::Wait(secs(2)));
        // 7 + 2 = 9 < 10: one more read fits.
        let step = next(poll.take(Ok(invoice("processing")), secs(7)));
        assert_eq!(step, End::Wait(secs(2)));
        // 8 + 2 = 10: the next read would start at the deadline, so the poll ends.
        assert_eq!(
            next(poll.take(Ok(invoice("processing")), secs(8))),
            End::TimedOut(Some(invoice("processing")), false)
        );
    }

    #[test]
    fn a_429_and_a_408_are_waited_out() {
        waits_out(429, r#"{"errCode":"TMR"}"#);
        waits_out(408, "");
    }

    /// `TMR` is the bank's "too many requests", whatever its status and whatever stands
    /// beside it: never the state of the invoice.
    #[test]
    fn a_tmr_is_waited_out_whatever_stands_beside_it() {
        for body in [
            r#"{"errCode":"TMR"}"#,
            r#"{"errCode":"TMR","errText":"too many requests"}"#,
            r#"{"errCode":"TMR","message":"too many requests"}"#,
            r#"{"errCode":"TMR","status":"failure"}"#,
            r#"{"errCode":"TMR","status":429}"#,
            r#"{"errCode":"TMR","failureReason":"too many requests"}"#,
            r#"{"errCode":"TMR","status":"failure","failureReason":"x","message":"y"}"#,
            // A refund that cannot be read does not make it a broken state.
            r#"{"errCode":"TMR","cancelList":[{"amount":"x"}]}"#,
            "\u{feff}{\"errCode\":\"TMR\",\"status\":\"failure\"}",
        ] {
            for status in [429, 200] {
                waits_out(status, body);
            }
        }
    }

    fn waits_out(status: u16, body: &str) {
        let mut poll = InvoicePoll::new(ten_seconds());
        let limited = |after: Option<&'static str>| {
            let headers: Vec<(&'static str, &'static str)> =
                after.map(|a| ("retry-after", a)).into_iter().collect();
            answered(status, &headers, body)
        };
        let step = next(poll.take(limited(Some("5")), secs(0)));
        assert_eq!(step, End::Wait(secs(5)));
        // No Retry-After: twice the interval.
        let step = next(poll.take(limited(None), secs(0)));
        assert_eq!(step, End::Wait(secs(4)));
        // Never shorter than the interval.
        let step = next(poll.take(limited(Some("1")), secs(0)));
        assert_eq!(step, End::Wait(secs(2)));
        // Past the deadline, or past anything a Duration holds: the poll ends.
        assert_eq!(
            next(poll.take(limited(Some("9")), secs(1))),
            End::TimedOut(None, true)
        );
        assert_eq!(
            next(poll.take(limited(Some("18446744073709551615")), secs(1))),
            End::TimedOut(None, true)
        );
    }

    #[test]
    fn a_server_error_is_read_again_and_keeps_the_last_state() {
        let mut poll = InvoicePoll::new(ten_seconds());
        let step = next(poll.take(Ok(invoice("created")), secs(0)));
        assert_eq!(step, End::Wait(secs(2)));
        let step = next(poll.take(answered(503, &[], ""), secs(2)));
        assert_eq!(step, End::Wait(secs(2)));
        assert_eq!(
            next(poll.take(answered(500, &[], ""), secs(9))),
            End::TimedOut(Some(invoice("created")), true)
        );
    }

    #[test]
    fn other_errors_end_the_poll() {
        let mut poll = InvoicePoll::new(ten_seconds());
        let refused = Err(Error::from(monobank_core::InvalidRequest::new("blank")));
        let failed = |read| {
            InvoicePoll::new(ten_seconds())
                .take(read, secs(0))
                .unwrap_err()
                .error
        };
        let err = failed(answered(404, &[], r#"{"errCode":"NOT_FOUND"}"#));
        assert!(
            matches!(&err, Error::Api(e) if e.status() == 404),
            "{err:?}"
        );
        assert!(matches!(failed(answered(200, &[], "{")), Error::Decode(_)));
        assert!(matches!(failed(refused), Error::InvalidRequest(_)));
        // An answer about another invoice.
        let other = r#"{"invoiceId":"other","status":"success","amount":1,"ccy":980}"#;
        assert!(matches!(
            failed(answered(200, &[], other)),
            Error::Decode(_)
        ));
        // Nothing was read before it.
        let err = poll.take(answered(404, &[], ""), secs(0)).unwrap_err();
        assert!(err.last.is_none());
    }

    #[test]
    fn a_5xx_is_waited_out_unless_it_stays() {
        for status in [500, 502, 503, 504, 599] {
            let step =
                next(InvoicePoll::new(ten_seconds()).take(answered(status, &[], ""), secs(0)));
            assert_eq!(step, End::Wait(secs(2)), "{status}");
        }
        for status in [501, 505] {
            let mut poll = InvoicePoll::new(ten_seconds());
            let _ = next(poll.take(Ok(invoice("processing")), secs(0)));
            let err = poll.take(answered(status, &[], ""), secs(2)).unwrap_err();
            assert!(matches!(&err.error, Error::Api(e) if e.status() == status));
            assert_eq!(err.last.as_deref(), Some(&invoice("processing")));
        }
    }

    #[test]
    fn a_deadline_in_the_pause_after_a_failed_read_keeps_the_failure() {
        // Whether the pause does not fit, or the clock runs past the deadline in it.
        let mut poll = InvoicePoll::new(ten_seconds());
        let PollStep::Done(PollOutcome::TimedOut(seen)) =
            poll.take(answered(503, &[], ""), secs(9)).unwrap()
        else {
            panic!("no other read fits")
        };
        assert!(matches!(seen.error, Some(Error::Api(e)) if e.status() == 503));
        let mut poll = InvoicePoll::new(ten_seconds());
        let _ = next(poll.take(answered(503, &[], ""), secs(7)));
        assert_eq!(poll.time_left(secs(11)), None);
        let PollOutcome::TimedOut(seen) = poll.timed_out() else {
            panic!("the time ran out")
        };
        assert!(matches!(seen.error, Some(Error::Api(e)) if e.status() == 503));
    }

    #[test]
    fn an_error_that_ends_the_poll_comes_with_the_last_state() {
        let mut poll = InvoicePoll::new(ten_seconds());
        let _ = next(poll.take(Ok(invoice("processing")), secs(0)));
        // One that was waited out does not lose it.
        let _ = next(poll.take(answered(503, &[], ""), secs(2)));
        let err = poll.take(answered(200, &[], "{"), secs(4)).unwrap_err();
        assert_eq!(err.last.as_deref(), Some(&invoice("processing")));
        assert_eq!(err.to_string(), err.error.to_string());
        assert!(matches!(Error::from(err), Error::Decode(_)));
    }

    #[test]
    fn a_timeout_has_the_last_state_and_the_error_of_the_last_read() {
        assert_eq!(
            end(InvoicePoll::new(ten_seconds()).timed_out()),
            End::TimedOut(None, false)
        );
        let mut poll = InvoicePoll::new(ten_seconds());
        let _ = next(poll.take(answered(500, &[], ""), secs(0)));
        let _ = next(poll.take(answered(503, &[], ""), secs(1)));
        let PollOutcome::TimedOut(seen) = poll.timed_out() else {
            panic!("a poll that ends by itself")
        };
        assert!(seen.last.is_none());
        assert!(matches!(seen.error, Some(Error::Api(e)) if e.status() == 503));
        // A state read after the error is the newest there is.
        let mut poll = InvoicePoll::new(ten_seconds());
        let _ = next(poll.take(answered(500, &[], ""), secs(0)));
        let _ = next(poll.take(Ok(invoice("processing")), secs(2)));
        assert_eq!(
            end(poll.timed_out()),
            End::TimedOut(Some(invoice("processing")), false)
        );
    }

    #[test]
    fn the_interval_has_a_floor_and_the_timeout_a_ceiling() {
        let options = PollOptions::new(Duration::MAX).interval(Duration::ZERO);
        assert_eq!(options.interval, MIN_POLL_INTERVAL);
        assert_eq!(options.timeout, MAX_POLL_TIMEOUT);
    }
}
