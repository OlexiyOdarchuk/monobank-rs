//! Waiting for an invoice to settle by reading its status: for a lost webhook, and for
//! `expired`, which the bank sends a webhook for in two cases only (a hold not finalized
//! in time, and an unpaid invoice created with `saveCardData`).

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
#[derive(Debug, Clone)]
#[must_use]
pub struct InvoicePoll {
    options: PollOptions,
    /// The last state read, for [`PollOutcome::TimedOut`].
    last: Option<Invoice>,
}

/// What [`InvoicePoll::take`] says to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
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
            last: None,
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
    /// The read's error when waiting will not help: [`Error::Api`] with a 4xx other
    /// than 408 and 429, [`Error::Decode`], [`Error::InvalidRequest`] and the like. A
    /// 408, a 429, a 5xx and [`Error::Transport`] are waited out instead.
    pub fn take(&mut self, read: Result<Invoice>, elapsed: Duration) -> Result<PollStep> {
        let interval = self.options.interval;
        let pause = match read {
            Ok(invoice) if self.options.is_done(&invoice.status) => {
                return Ok(PollStep::Done(PollOutcome::Done(invoice)));
            }
            Ok(invoice) => {
                self.last = Some(invoice);
                interval
            }
            // The bank asked for a pause: at least the interval, twice it when it did
            // not say how long.
            // A 408 is the bank asking for a later request too.
            Err(Error::Api(e))
                if e.is_rate_limited() || e.status() == StatusCode::REQUEST_TIMEOUT =>
            {
                e.retry_after()
                    .unwrap_or_else(|| interval.saturating_mul(2))
                    .max(interval)
            }
            Err(Error::Api(e)) if e.status().is_server_error() => interval,
            Err(Error::Transport(_)) => interval,
            Err(e) => return Err(e),
        };
        // Read again only if the next read starts before the deadline.
        match elapsed.checked_add(pause) {
            Some(next) if next < self.options.timeout => Ok(PollStep::Wait(pause)),
            _ => Ok(PollStep::Done(PollOutcome::TimedOut(self.last.take()))),
        }
    }

    /// The outcome when the time ran out during a read: [`PollOutcome::TimedOut`] with
    /// the last state read, if any.
    pub fn timed_out(self) -> PollOutcome {
        PollOutcome::TimedOut(self.last)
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
    /// waiting ends the poll: [`Error::Api`] with a 4xx other than 408 and 429 (an unknown
    /// invoice, a bad token), [`Error::Decode`] and the like. [`Error::InvalidRequest`]
    /// if `invoice` is blank, before anything is sent. A 408, a 429, a 5xx or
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
        // A blank id is an error even when there is no time to read.
        let _checked = crate::calls::invoice_status(invoice)?;
        poll_with(|| self.invoice_status(invoice), &options).await
    }
}

/// The loop of [`Client::poll_invoice`], over any way to read the invoice: the steps of
/// [`InvoicePoll`] on tokio's clock, with each read cut at the deadline.
#[cfg(feature = "tokio")]
async fn poll_with<F, Fut>(mut read: F, options: &PollOptions) -> Result<PollOutcome>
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
    /// As [`Client::poll_invoice`](crate::Client::poll_invoice): the first error of
    /// `invoice_status` that will not pass by waiting, or
    /// [`Error::InvalidRequest`] for a blank `invoice`. A 408, a 429, a 5xx or
    /// [`Error::Transport`] is read again, and if the time runs out first the answer is
    /// [`PollOutcome::TimedOut`] with the last state read.
    #[doc(alias = "/api/merchant/invoice/status")]
    #[doc(alias = "PollInvoice")]
    pub fn poll_invoice(&self, invoice: &InvoiceId, options: PollOptions) -> Result<PollOutcome> {
        // A blank id is an error even when there is no time to read.
        let _checked = crate::calls::invoice_status(invoice)?;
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
        assert_eq!(outcome, PollOutcome::Done(invoice("success")));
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
        assert_eq!(outcome, PollOutcome::Done(invoice("expired")));
    }

    #[cfg(feature = "tokio")]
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

    #[cfg(feature = "tokio")]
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
        assert_eq!(outcome, PollOutcome::TimedOut(Some(invoice("processing"))));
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
        assert_eq!(outcome, PollOutcome::TimedOut(None));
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
                let step = poll.take(Ok(invoice("processing")), elapsed).unwrap();
                if index + 1 == expected_starts.len() {
                    assert_eq!(
                        step,
                        PollStep::Done(PollOutcome::TimedOut(Some(invoice("processing"))))
                    );
                } else {
                    assert_eq!(step, PollStep::Wait(interval));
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
            let step = poll.take(Ok(invoice("success")), elapsed).unwrap();
            assert_eq!(step, PollStep::Done(PollOutcome::Done(invoice("success"))));
        }
        let mut poll = InvoicePoll::new(ten_seconds().stop_on_hold());
        let step = poll.take(Ok(invoice("hold")), secs(1)).unwrap();
        assert_eq!(step, PollStep::Done(PollOutcome::Done(invoice("hold"))));
        let mut poll = InvoicePoll::new(ten_seconds());
        let step = poll.take(Ok(invoice("hold")), secs(1)).unwrap();
        assert_eq!(step, PollStep::Wait(secs(2)));
    }

    #[test]
    fn an_open_invoice_is_read_again_while_the_next_read_fits() {
        let mut poll = InvoicePoll::new(ten_seconds());
        let step = poll.take(Ok(invoice("created")), secs(1)).unwrap();
        assert_eq!(step, PollStep::Wait(secs(2)));
        // 7 + 2 = 9 < 10: one more read fits.
        let step = poll.take(Ok(invoice("processing")), secs(7)).unwrap();
        assert_eq!(step, PollStep::Wait(secs(2)));
        // 8 + 2 = 10: the next read would start at the deadline, so the poll ends.
        assert_eq!(
            poll.take(Ok(invoice("processing")), secs(8)).unwrap(),
            PollStep::Done(PollOutcome::TimedOut(Some(invoice("processing"))))
        );
    }

    #[test]
    fn a_429_and_a_408_are_waited_out() {
        waits_out(429, r#"{"errCode":"TMR"}"#);
        waits_out(408, "");
    }

    fn waits_out(status: u16, body: &str) {
        let mut poll = InvoicePoll::new(ten_seconds());
        let limited = |after: Option<&'static str>| {
            let headers: Vec<(&'static str, &'static str)> =
                after.map(|a| ("retry-after", a)).into_iter().collect();
            answered(status, &headers, body)
        };
        let step = poll.take(limited(Some("5")), secs(0)).unwrap();
        assert_eq!(step, PollStep::Wait(secs(5)));
        // No Retry-After: twice the interval.
        let step = poll.take(limited(None), secs(0)).unwrap();
        assert_eq!(step, PollStep::Wait(secs(4)));
        // Never shorter than the interval.
        let step = poll.take(limited(Some("1")), secs(0)).unwrap();
        assert_eq!(step, PollStep::Wait(secs(2)));
        // Past the deadline, or past anything a Duration holds: the poll ends.
        assert_eq!(
            poll.take(limited(Some("9")), secs(1)).unwrap(),
            PollStep::Done(PollOutcome::TimedOut(None))
        );
        assert_eq!(
            poll.take(limited(Some("18446744073709551615")), secs(1))
                .unwrap(),
            PollStep::Done(PollOutcome::TimedOut(None))
        );
    }

    #[test]
    fn a_server_error_is_read_again_and_keeps_the_last_state() {
        let mut poll = InvoicePoll::new(ten_seconds());
        let step = poll.take(Ok(invoice("created")), secs(0)).unwrap();
        assert_eq!(step, PollStep::Wait(secs(2)));
        let step = poll.take(answered(503, &[], ""), secs(2)).unwrap();
        assert_eq!(step, PollStep::Wait(secs(2)));
        assert_eq!(
            poll.take(answered(500, &[], ""), secs(9)).unwrap(),
            PollStep::Done(PollOutcome::TimedOut(Some(invoice("created"))))
        );
    }

    #[test]
    fn other_errors_end_the_poll() {
        let mut poll = InvoicePoll::new(ten_seconds());
        let err = poll
            .take(answered(404, &[], r#"{"errCode":"NOT_FOUND"}"#), secs(0))
            .unwrap_err();
        assert!(
            matches!(&err, Error::Api(e) if e.status() == 404),
            "{err:?}"
        );
        let err = poll.take(answered(200, &[], "{"), secs(0)).unwrap_err();
        assert!(matches!(err, Error::Decode(_)), "{err:?}");
        let refused = Err(Error::from(monobank_core::InvalidRequest::new("blank")));
        assert!(matches!(
            poll.take(refused, secs(0)),
            Err(Error::InvalidRequest(_))
        ));
    }

    #[test]
    fn timed_out_holds_the_last_state() {
        let mut poll = InvoicePoll::new(ten_seconds());
        assert_eq!(poll.clone().timed_out(), PollOutcome::TimedOut(None));
        let _ = poll.take(Ok(invoice("processing")), secs(0)).unwrap();
        assert_eq!(
            poll.timed_out(),
            PollOutcome::TimedOut(Some(invoice("processing")))
        );
    }

    #[test]
    fn the_interval_has_a_floor_and_the_timeout_a_ceiling() {
        let options = PollOptions::new(Duration::MAX).interval(Duration::ZERO);
        assert_eq!(options.interval, MIN_POLL_INTERVAL);
        assert_eq!(options.timeout, MAX_POLL_TIMEOUT);
    }
}
