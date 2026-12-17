//! Sending: one task per target, its attempts, and the retry schedule.

use std::fmt;
use std::pin::pin;
use std::sync::Arc;

use futures_util::StreamExt as _;
use futures_util::future::{Either, select};
use futures_util::stream::FuturesUnordered;
use http::StatusCode;
use http::header::{CONTENT_TYPE, USER_AGENT};
use monobank_core::__private::reqwest;
use tokio::time::Instant;

use super::{
    DELIVERY_TIMEOUT, Forward, HOPS_HEADER, Job, MAX_IN_FLIGHT, RELAY_USER_AGENT, RETRY_DELAYS,
    Stop, Target, TargetUrl,
};

/// How much of a target's answer is read before it is dropped.
const ANSWER_LIMIT: usize = 4 * 1024;

/// How deliveries leave the process.
#[derive(Clone)]
pub(crate) enum Sender {
    Http(reqwest::Client),
    /// Unit tests: an answer made up in process, so the schedule can run on tokio's
    /// paused clock.
    #[cfg(test)]
    Fake(Arc<FakeAnswer>),
}

/// The answer of [`Sender::Fake`].
#[cfg(test)]
pub(crate) type FakeAnswer =
    dyn Fn(&TargetUrl, &Forward) -> monobank_core::BoxFuture<'static, Outcome> + Send + Sync;

impl Sender {
    /// The HTTP client of deliveries: no redirects, no proxies from the environment, a
    /// connect timeout of [`DELIVERY_TIMEOUT`].
    pub(crate) fn http() -> monobank_core::Result<Self> {
        let builder = reqwest::Client::builder()
            .connect_timeout(DELIVERY_TIMEOUT)
            .no_proxy();
        #[cfg(feature = "native-tls")]
        let builder = builder.tls_backend_native();
        builder
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map(Self::Http)
            .map_err(|error| monobank_core::TransportError::from_reqwest(error).into())
    }

    async fn send(&self, url: &TargetUrl, forward: &Forward) -> Outcome {
        match self {
            Self::Http(client) => post(client, url, forward).await,
            #[cfg(test)]
            Self::Fake(answer) => answer(url, forward).await,
        }
    }
}

/// What came of one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Delivered,
    /// Worth another attempt: a network error, a timeout, 408, 429, 5xx.
    Retry(Failure),
    /// Not worth another: any other answer.
    Refused(Failure),
}

/// Why an attempt failed, for the `warn` event: nothing from the target's URL or
/// answer body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    Status(StatusCode),
    Timeout,
    Network,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status(status) => write!(f, "HTTP {}", status.as_u16()),
            Self::Timeout => f.write_str("timeout"),
            Self::Network => f.write_str("network error"),
        }
    }
}

pub(super) fn classify(status: StatusCode) -> Outcome {
    if status.is_success() {
        Outcome::Delivered
    } else if status == StatusCode::REQUEST_TIMEOUT
        || status == StatusCode::TOO_MANY_REQUESTS
        || status.is_server_error()
    {
        Outcome::Retry(Failure::Status(status))
    } else {
        Outcome::Refused(Failure::Status(status))
    }
}

/// One POST of the bank's request to a target.
async fn post(client: &reqwest::Client, url: &TargetUrl, forward: &Forward) -> Outcome {
    let mut request = client
        .post(url.0.clone())
        .header(CONTENT_TYPE, "application/json")
        .header(USER_AGENT, RELAY_USER_AGENT)
        .header("x-sign", forward.x_sign.clone())
        .header(HOPS_HEADER, forward.hops)
        .body(forward.body.clone());
    if let Some(key_id) = &forward.x_key_id {
        request = request.header("x-key-id", key_id.clone());
    }
    // One deadline for the connection, TLS and the status line; what is left of it for
    // reading a little of the answer, so the connection can be reused.
    let deadline = Instant::now() + DELIVERY_TIMEOUT;
    let mut response = match tokio::time::timeout_at(deadline, request.send()).await {
        Err(_elapsed) => return Outcome::Retry(Failure::Timeout),
        // The error may name the URL: it is not logged.
        Ok(Err(_error)) => return Outcome::Retry(Failure::Network),
        Ok(Ok(response)) => response,
    };
    let outcome = classify(response.status());
    let _ = tokio::time::timeout_at(deadline, async {
        let mut read = 0;
        while read < ANSWER_LIMIT {
            match response.chunk().await {
                Ok(Some(chunk)) => read += chunk.len(),
                Ok(None) | Err(_) => break,
            }
        }
    })
    .await;
    outcome
}

/// Makes one attempt of `job`.
async fn attempt(sender: Sender, target: Arc<Target>, mut job: Job) -> (Job, Outcome) {
    job.attempts = job.attempts.saturating_add(1);
    let outcome = sender.send(&target.url, &job.forward).await;
    (job, outcome)
}

/// The task of one target: starts due jobs, at most [`MAX_IN_FLIGHT`] at a time, and
/// schedules retries. Ends when the relay is stopping and nothing is left that is due
/// before `shutdown` stops waiting.
pub(crate) async fn run(target: Arc<Target>, sender: Sender, stop: Arc<Stop>) {
    let mut in_flight = FuturesUnordered::new();
    loop {
        let now = Instant::now();
        let next_due = {
            let mut state = target.lock();
            while in_flight.len() < MAX_IN_FLIGHT {
                let Some(due) = state.waiting.iter().position(|job| job.not_before <= now) else {
                    break;
                };
                let Some(job) = state.waiting.remove(due) else {
                    break;
                };
                in_flight.push(attempt(sender.clone(), Arc::clone(&target), job));
            }
            state.in_flight = in_flight.len();
            if in_flight.is_empty() && stop.lets_end(&state.waiting) {
                return;
            }
            if in_flight.len() < MAX_IN_FLIGHT {
                state.waiting.iter().map(|job| job.not_before).min()
            } else {
                None
            }
        };
        // Wait for an attempt to end, a new job or shutdown, or the next retry.
        let woken = pin!(target.wake.notified());
        let due = pin!(async move {
            match next_due {
                Some(due) => tokio::time::sleep_until(due).await,
                None => std::future::pending().await,
            }
        });
        let wait = select(woken, due);
        if in_flight.is_empty() {
            wait.await;
        } else if let Either::Left((Some((job, outcome)), _)) = select(in_flight.next(), wait).await
        {
            finish(&target, job, outcome);
        }
    }
}

/// Records what came of an attempt: done, queued again for later, or dropped.
fn finish(target: &Target, mut job: Job, outcome: Outcome) {
    let mut state = target.lock();
    // The attempt is over: the count is right even if the task ends before its next
    // turn of the loop.
    state.in_flight = state.in_flight.saturating_sub(1);
    let failure = match outcome {
        Outcome::Delivered => {
            state.delivered += 1;
            return;
        }
        Outcome::Retry(failure) => {
            let delay = usize::from(job.attempts)
                .checked_sub(1)
                .and_then(|i| RETRY_DELAYS.get(i));
            if let Some(delay) = delay {
                job.not_before = Instant::now() + *delay;
                target.push(&mut state, job);
                return;
            }
            failure
        }
        Outcome::Refused(failure) => failure,
    };
    state.dropped += 1;
    tracing::warn!(
        host = target.url.host(),
        attempts = job.attempts,
        reason = %failure,
        "monobank relay: an event was dropped for a target"
    );
}
