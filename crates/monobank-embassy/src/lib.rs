//! Run monobank calls on embedded devices with Embassy.
//!
//! A client runs one call at a time. Give each host its own connector and
//! credentials. Firmware supplies an allocator and an Embassy time driver.
//! The optional `embedded-tls-0_19` connector checks certificate dates only
//! when given a clock. Open Banking requires a separate mTLS connector.
//!
//! ```
//! use monobank_embassy::{Client, Connect, personal::calls};
//! use monobank_embassy::core_sdk::Result;
//!
//! async fn count_rates<C: Connect>(client: &mut Client<C>) -> Result<usize> {
//!     let mut count = 0;
//!     client.execute_rows(calls::rates()?, |_| count += 1).await?;
//!     Ok(count)
//! }
//! ```
#![no_std]
extern crate alloc;
pub mod relay;
mod rows;
use alloc::boxed::Box;
use monobank_core::Authorizer;
pub use rows::Rows;

mod http;
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use embedded_io_async::{ErrorKind, Read, Write};
pub use monobank_acquiring as acquiring;
pub use monobank_core as core_sdk;
use monobank_core::{
    Answer, ApiRequest, Call, DecodeError, Error, Headers, Result, RetryPolicy, StatusCode,
    TransportError,
};
pub use monobank_personal as personal;
pub use monobank_types as types;
use serde::de::DeserializeOwned;

/// A personal statement row for a device that needs the account balance and
/// movement. Use with [`Client::execute_rows_as`] to skip descriptions, comments
/// and counterparty details during decoding. Only the id needs owned text.
#[derive(Clone, PartialEq, Eq, serde::Deserialize)]
#[non_exhaustive]
pub struct StatementSummary {
    /// Transaction identifier for deduplication.
    pub id: personal::StatementItemId,
    /// Transaction time, decoded from Unix seconds.
    #[serde(with = "monobank_core::serde_helpers::unix_seconds")]
    pub time: personal::Timestamp,
    /// Signed amount in minor units of the account currency.
    pub amount: i64,
    /// Balance after this transaction in minor units of the account currency.
    pub balance: i64,
    /// Whether the amount is still on hold.
    pub hold: bool,
}

/// Opens one authenticated connection to the requested host. Implementations
/// must verify TLS before returning the socket and release it when dropped.
pub trait Connect {
    /// The socket may borrow buffers from the connector.
    type Socket<'a>: Read + Write
    where
        Self: 'a;
    /// Establish a fresh connection.
    fn connect(
        &mut self,
        host: &str,
    ) -> impl Future<Output = core::result::Result<Self::Socket<'_>, ErrorKind>>;
}

/// One host and its rate limits. Use separate clients for different credentials.
pub struct Client<C> {
    host: String,
    now: fn() -> Option<personal::Timestamp>,
    auth: Option<Box<dyn Authorizer>>,
    connector: C,
    timeout: Duration,
    retry: RetryPolicy,
    interval: Duration,
    next: BTreeMap<String, Instant>,
}

struct Response {
    status: StatusCode,
    headers: Headers,
    body: Vec<u8>,
}

impl<C: Connect> Client<C> {
    /// Use a DNS name without a scheme or path. The deadline includes retries.
    pub fn new(host: &str, connector: C) -> Self {
        Self {
            host: host.into(),
            now: || None,
            auth: None,
            connector,
            timeout: Duration::from_secs(30),
            retry: RetryPolicy::default(),
            interval: Duration::from_ticks(0),
            next: BTreeMap::new(),
        }
    }
    /// Sign each attempt using the credentials for this host.
    #[must_use]
    pub fn authorize(mut self, auth: impl Authorizer + 'static) -> Self {
        self.auth = Some(Box::new(auth));
        self
    }

    /// Supply a wall clock for date-valued Retry-After headers. Until it
    /// returns a timestamp, only delays in seconds are available.
    #[must_use]
    pub fn clock(mut self, now: fn() -> Option<personal::Timestamp>) -> Self {
        self.now = now;
        self
    }

    /// Set the minimum time between requests sharing a limiter key.
    #[must_use]
    pub fn interval(mut self, interval: Duration) -> Self {
        self.interval = interval;
        self
    }
    /// Set the deadline for the entire call.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
    /// Set the retry policy.
    #[must_use]
    pub fn retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }
    /// Return the connector and its buffers.
    pub fn into_inner(self) -> C {
        self.connector
    }

    /// Execute a call with a buffered answer, capped at 32 KiB.
    ///
    /// # Errors
    /// Returns the SDK request, transport, size, bank or decoding error.
    pub async fn execute<T>(&mut self, call: Call<T>) -> Result<T> {
        let reply = self.run(call.request(), None).await?;
        call.finish(
            &Answer::new(reply.status, &reply.headers, &reply.body),
            (self.now)(),
        )
    }

    /// Decode a top-level JSON array incrementally, up to 8 KiB per row.
    /// Use only for direct array calls. The call's whole-body decoder is skipped.
    /// Rows already delivered are never replayed on a read failure.
    ///
    /// # Errors
    /// A failed call or malformed array can follow successfully delivered rows.
    pub async fn execute_rows<T: DeserializeOwned>(
        &mut self,
        call: Call<impl IntoIterator<Item = T>>,
        emit: impl FnMut(T),
    ) -> Result<()> {
        self.execute_rows_as(call, emit).await
    }

    /// Read a top-level array as a smaller row type. The decoder validates
    /// only the selected fields. Each raw element must still fit in 8 KiB.
    /// Use [`Self::execute_rows`] to decode all fields instead.
    ///
    /// ```
    /// use monobank_embassy::{Client, Connect, StatementSummary, personal::{AccountId, Timestamp, calls}};
    /// use monobank_embassy::core_sdk::Result;
    ///
    /// async fn read<C: Connect>(client: &mut Client<C>, from: Timestamp, now: Timestamp) -> Result<()> {
    ///     let call = calls::statement(&AccountId::default_account(), from, None, now)?;
    ///     client.execute_rows_as::<StatementSummary>(call, |row| {
    ///         // Deduplicate by row.id before applying row.amount.
    ///         let _ = (row.id, row.amount, row.hold);
    ///     }).await
    /// }
    /// ```
    ///
    /// # Errors
    /// Transport, framing and decoding errors may follow rows already delivered.
    pub async fn execute_rows_as<T: DeserializeOwned>(
        &mut self,
        call: Call<impl IntoIterator>,
        mut emit: impl FnMut(T),
    ) -> Result<()> {
        let mut rows = Rows::new(8192);
        let req = call.request();
        let decode = |status, err| {
            Error::Decode(DecodeError::new(
                *req.method(),
                req.route(),
                status,
                err,
                &[],
            ))
        };
        let reply = self
            .run(
                req,
                Some(&mut |status, bytes| {
                    rows.feed(bytes, |row| {
                        emit(serde_json::from_slice(row)?);
                        Ok(())
                    })
                    .map_err(|e| decode(status, e))
                }),
            )
            .await?;
        rows.finish().map_err(|e| decode(reply.status, e))
    }

    async fn run(&mut self, req: &ApiRequest, mut sink: Option<&mut Sink<'_>>) -> Result<Response> {
        with_timeout(self.timeout, async {
            let mut attempt = 1;
            loop {
                if self.interval.as_ticks() > 0 {
                    let key = req.limiter_key_str().unwrap_or_else(|| req.route());
                    if let Some(slot) = self.next.get(key) {
                        Timer::at(*slot).await;
                    }
                    let now = Instant::now();
                    self.next.retain(|_, t| *t > now);
                    if let Some(next) = now.checked_add(self.interval) {
                        self.next.insert(key.into(), next);
                    }
                }
                let head = http::request(&self.host, req, self.auth.as_deref())?;
                let result = async {
                    let socket = self
                        .connector
                        .connect(&self.host)
                        .await
                        .map_err(|_| TransportError::device(false, false))?;
                    http::exchange(socket, req, &head, &mut sink).await
                }
                .await;
                let err = match result {
                    Ok(reply) if req.expects(reply.status) => return Ok(reply),
                    Ok(reply) => Error::Api(req.error(
                        &Answer::new(reply.status, &reply.headers, &reply.body),
                        (self.now)(),
                    )),
                    Err(err) => err,
                };
                let hint = match &err {
                    Error::Api(api) if req.should_retry(api) => api.retry_after(),
                    Error::Transport(e) if e.is_retryable(req.is_replay_safe()) => None,
                    _ => return Err(err),
                };
                let Some(delay) = self
                    .retry
                    .next_delay(attempt, hint, Instant::now().as_ticks())
                    .and_then(|d| Duration::try_from(d).ok())
                else {
                    return Err(err);
                };
                Timer::after(delay).await;
                attempt += 1;
            }
        })
        .await
        .map_err(|_| TransportError::device(true, false))?
    }
}
type Sink<'a> = dyn FnMut(StatusCode, &[u8]) -> Result<()> + 'a;

#[cfg(feature = "embedded-tls-0_19")]
pub mod tls;
