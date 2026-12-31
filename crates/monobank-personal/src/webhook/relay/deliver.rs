//! Sending: one task per target, its attempts, and the retry schedule.

use std::fmt;
use std::pin::pin;
use std::sync::Arc;

use futures_util::future::{Either, select};
use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt as _, StreamExt as _};
use http::StatusCode;
use http::header::{CONTENT_TYPE, USER_AGENT};
use monobank_core::__private::reqwest;
use tokio::time::Instant;

use super::address::forbidden_socket;
use super::api::{Gets, Registry};
use super::notice::{Notice, RefusedBy};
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
    /// paused clock. A validation `GET` gets `200`.
    #[cfg(test)]
    Fake(Arc<FakeAnswer>),
    /// Unit tests: [`Fake`](Self::Fake) with a made-up answer to validation `GET`s too.
    #[cfg(test)]
    FakeGet(Arc<FakeAnswer>, Arc<FakeGetAnswer>),
}

/// The answer of [`Sender::Fake`].
#[cfg(test)]
pub(crate) type FakeAnswer =
    dyn Fn(&TargetUrl, &Forward) -> monobank_core::BoxFuture<'static, Outcome> + Send + Sync;

/// The answer of [`Sender::FakeGet`] to a validation `GET`.
#[cfg(test)]
pub(crate) type FakeGetAnswer =
    dyn Fn(&TargetUrl) -> monobank_core::BoxFuture<'static, Result<(), GetFailure>> + Send + Sync;

/// The most a target's answer to a validation `GET` may have in headers: nothing in
/// them is read but the status.
const MAX_ANSWER_HEADERS: usize = 64 << 10;

/// Why a validation `GET` failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GetFailure {
    /// The host has an address that is not globally reachable.
    Forbidden,
    /// No `200` within 5 s: another status (a redirect too), a timeout, a network error,
    /// headers over 64 KiB.
    Failed,
}

/// Resolves the hosts of targets registered over HTTP and refuses a host when any of
/// its addresses is not globally reachable, so a name that resolves elsewhere between
/// two connections is checked again. The connection goes to an address it checked; TLS
/// still uses the host name.
struct CheckingResolver {
    allow_private: bool,
    lookup: Lookup,
}

/// Finds the addresses of a host name: the system's resolver, or a stub in tests.
type Lookup = Arc<
    dyn Fn(String) -> monobank_core::BoxFuture<'static, std::io::Result<Vec<std::net::SocketAddr>>>
        + Send
        + Sync,
>;

fn system_lookup() -> Lookup {
    Arc::new(|host: String| {
        Box::pin(async move { Ok(tokio::net::lookup_host((host.as_str(), 0)).await?.collect()) })
    })
}

/// The error of [`CheckingResolver`] for a forbidden address.
#[derive(Debug)]
struct ForbiddenAddress;

impl fmt::Display for ForbiddenAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the host has an address that is not globally reachable")
    }
}

impl std::error::Error for ForbiddenAddress {}

impl reqwest::dns::Resolve for CheckingResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let allow_private = self.allow_private;
        let lookup = (self.lookup)(name.as_str().to_owned());
        Box::pin(async move {
            let found = lookup.await?;
            let addrs = checked_addrs(found, allow_private)?;
            let addrs: reqwest::dns::Addrs = Box::new(addrs.into_iter());
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(addrs)
        })
    }
}

/// The addresses a resolver found, IPv4-mapped ones as IPv4 (what is then connected
/// to), or an error when there is none or one is forbidden.
fn checked_addrs(
    found: Vec<std::net::SocketAddr>,
    allow_private: bool,
) -> Result<Vec<std::net::SocketAddr>, Box<dyn std::error::Error + Send + Sync>> {
    if found.is_empty() {
        return Err("the host has no address".into());
    }
    if !allow_private && found.iter().any(|addr| forbidden_socket(*addr)) {
        return Err(Box::new(ForbiddenAddress));
    }
    Ok(found
        .into_iter()
        .map(|addr| std::net::SocketAddr::new(addr.ip().to_canonical(), addr.port()))
        .collect())
}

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

    /// The client of targets registered over HTTP and adopted ones: as
    /// [`http`](Self::http), and it resolves every host itself, refusing one with an
    /// address that is not globally reachable unless `allow_private`.
    pub(crate) fn checked(allow_private: bool) -> monobank_core::Result<Self> {
        Self::checked_with(allow_private, system_lookup())
    }

    fn checked_with(allow_private: bool, lookup: Lookup) -> monobank_core::Result<Self> {
        let builder = reqwest::Client::builder()
            .connect_timeout(DELIVERY_TIMEOUT)
            .no_proxy()
            .dns_resolver(Arc::new(CheckingResolver {
                allow_private,
                lookup,
            }))
            .http2_max_header_list_size(u32::try_from(MAX_ANSWER_HEADERS).unwrap_or(u32::MAX));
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
            Self::Fake(answer) | Self::FakeGet(answer, _) => answer(url, forward).await,
        }
    }

    /// The `GET` the bank sends a new webhook: the target must answer `200` within 5 s.
    /// A redirect is another answer; it is not followed.
    pub(crate) async fn validate(&self, url: &TargetUrl) -> Result<(), GetFailure> {
        match self {
            Self::Http(client) => get(client, url).await,
            #[cfg(test)]
            Self::Fake(_) => Ok(()),
            #[cfg(test)]
            Self::FakeGet(_, answer) => answer(url).await,
        }
    }
}

async fn get(client: &reqwest::Client, url: &TargetUrl) -> Result<(), GetFailure> {
    let Some(address) = url.url.clone() else {
        return Err(GetFailure::Failed);
    };
    let request = client
        .get(address)
        .header(USER_AGENT, RELAY_USER_AGENT)
        .send();
    let response = match tokio::time::timeout(DELIVERY_TIMEOUT, request).await {
        Err(_elapsed) => return Err(GetFailure::Failed),
        Ok(Err(error)) => {
            // The error may name the URL: only whether the resolver refused is read.
            let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&error);
            while let Some(error) = cause {
                if error.is::<ForbiddenAddress>() {
                    return Err(GetFailure::Forbidden);
                }
                cause = error.source();
            }
            return Err(GetFailure::Failed);
        }
        Ok(Ok(response)) => response,
    };
    let headers: usize = response
        .headers()
        .iter()
        .map(|(name, value)| name.as_str().len() + value.len())
        .sum();
    if response.status() != StatusCode::OK || headers > MAX_ANSWER_HEADERS {
        return Err(GetFailure::Failed);
    }
    Ok(())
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
    // A target without one is held back, so nothing is queued for it.
    let Some(address) = url.url.clone() else {
        return Outcome::Retry(Failure::Network);
    };
    let mut request = client
        .post(address)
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

/// What [`attempt`] did.
#[derive(Clone, Copy)]
pub(super) enum Attempted {
    Made(Outcome),
    /// The target was removed or paused: dropped.
    Gone,
    /// The target's filter, or its key's scope, no longer lets the event through: dropped.
    Skipped(RefusedBy),
    /// The target's key has expired: queued again, not sent. [`run`] has the target
    /// removed, unless a new expiry is on its way.
    Expired,
    /// The target was held after the job was taken: queued again, not sent.
    Held,
}

/// Makes one attempt of `job`, unless the target no longer gets its event (a retry may
/// be due after the key was revoked or the target changed) or it was held since the job
/// was taken. A hold starts nothing new; an attempt already sending is not stopped.
pub(super) async fn attempt(
    sender: Sender,
    target: Arc<Target>,
    registry: Option<Registry>,
    mut job: Job,
) -> (Job, Attempted) {
    if target.lock().held > 0 {
        return (job, Attempted::Held);
    }
    if let Some(registry) = &registry {
        match registry.still_gets(&target, &job.forward.body) {
            Gets::Yes => {}
            Gets::Gone => return (job, Attempted::Gone),
            Gets::No(by) => return (job, Attempted::Skipped(by)),
            Gets::KeyExpired => return (job, Attempted::Expired),
        }
    }
    job.attempts = job.attempts.saturating_add(1);
    let outcome = sender.send(&target.url, &job.forward).await;
    (job, Attempted::Made(outcome))
}

/// The task of one target: starts due jobs, at most [`MAX_IN_FLIGHT`] at a time, and
/// schedules retries. Ends when the target was removed and nothing is in flight, or when
/// the relay is stopping and nothing is left that is due before `shutdown` stops waiting.
pub(crate) async fn run(
    target: Arc<Target>,
    sender: Sender,
    stop: Arc<Stop>,
    registry: Option<Registry>,
) {
    let mut in_flight = FuturesUnordered::new();
    loop {
        let now = Instant::now();
        let next_due = {
            let mut state = target.lock();
            // Held: its removal is being saved, so nothing is sent until it is released.
            while state.held == 0 && in_flight.len() < MAX_IN_FLIGHT {
                let Some(due) = state.waiting.iter().position(|job| job.not_before <= now) else {
                    break;
                };
                let Some(job) = state.waiting.remove(due) else {
                    break;
                };
                in_flight.push(attempt(
                    sender.clone(),
                    Arc::clone(&target),
                    registry.clone(),
                    job,
                ));
            }
            state.in_flight = in_flight.len();
            // A removed target queues nothing more, so no task is started for it again.
            if in_flight.is_empty() && (state.removed || stop.lets_end(&state.waiting)) {
                return;
            }
            if state.held == 0 && in_flight.len() < MAX_IN_FLIGHT {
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
        } else if let Either::Left((Some(first), _)) = select(in_flight.next(), wait).await {
            let more = || in_flight.next().now_or_never().flatten();
            let expired = settle(&target, registry.as_ref(), first, more);
            if expired && let Some(registry) = &registry {
                // In a task of its own: it may have to wait for a change being saved.
                tokio::spawn(Arc::clone(registry).remove_expired(&target));
            }
        }
    }
}

/// [`finish`]es the attempts that have ended: `first`, and those `more` gives. All of
/// them, so that the jobs taken together after the key expired are back in the queue
/// before it is dropped, and counted with it. One warning says how many were lost because
/// the target was removed or paused; what a changed filter dropped is gathered until
/// [`report_now`]. Returns whether the key has expired.
pub(super) fn settle(
    target: &Arc<Target>,
    registry: Option<&Registry>,
    first: (Job, Attempted),
    more: impl FnMut() -> Option<(Job, Attempted)>,
) -> bool {
    let mut expired = false;
    let mut lost = 0;
    for (job, attempted) in std::iter::once(first).chain(std::iter::from_fn(more)) {
        expired |= matches!(attempted, Attempted::Expired);
        lost += u64::from(finish(target, registry, job, attempted));
    }
    if lost > 0 {
        let removed = target.lock().removed;
        let id = target.id().clone();
        Notice::TargetGone { id, removed, lost }.write();
    }
    let refused = {
        let mut state = target.lock();
        let idle = state.waiting.is_empty() && state.in_flight == 0;
        report_now(state.refused.since, idle, Instant::now())
            .then(|| state.refused.take(target.id()))
    };
    refused.into_iter().flatten().for_each(Notice::write);
    expired
}

/// How long what a changed filter dropped may go unlogged: the longest pause before a retry
/// and one attempt. By then what was queued when the first was dropped has normally been
/// tried.
fn report_after() -> std::time::Duration {
    let pause = RETRY_DELAYS.into_iter().max().unwrap_or_default();
    pause.saturating_add(DELIVERY_TIMEOUT)
}

/// Whether what a changed filter or key scope dropped is logged now: `since` the first of
/// it was dropped (`None`: there is nothing), with `idle` for a target that has nothing
/// waiting or being sent.
fn report_now(since: Option<Instant>, idle: bool, now: Instant) -> bool {
    since.is_some_and(|since| idle || now.saturating_duration_since(since) >= report_after())
}

/// Records what came of an attempt: done, queued again for later, or dropped. For a
/// target registered over HTTP or adopted, also its health: it is removed once every
/// attempt failed for longer than the failure TTL and three different events were given
/// up. Returns whether the job was dropped because the target was removed or paused,
/// which [`settle`] says in one warning.
fn finish(
    target: &Arc<Target>,
    registry: Option<&Registry>,
    mut job: Job,
    attempted: Attempted,
) -> bool {
    let outcome = match attempted {
        Attempted::Made(outcome) => outcome,
        Attempted::Skipped(by) => {
            let mut state = target.lock();
            state.in_flight = state.in_flight.saturating_sub(1);
            state.dropped += 1;
            state.refused.add(by, Instant::now());
            return false;
        }
        Attempted::Gone => {
            let mut state = target.lock();
            state.in_flight = state.in_flight.saturating_sub(1);
            state.dropped += 1;
            return true;
        }
        Attempted::Held | Attempted::Expired => {
            let mut state = target.lock();
            state.in_flight = state.in_flight.saturating_sub(1);
            if state.removed || state.paused {
                state.dropped += 1;
                return true;
            }
            // Ahead of what came during the hold.
            let full = target.put_back(&mut state, job);
            drop(state);
            if let Some(full) = full {
                full.write();
            }
            return false;
        }
    };
    let registered = registry.filter(|_| target.is_registered());
    let health_changed = registered
        .is_some_and(|registry| target.note_health(outcome == Outcome::Delivered, registry.now()));
    let mut state = target.lock();
    // The attempt is over: the count is right even if the task ends before its next
    // turn of the loop.
    state.in_flight = state.in_flight.saturating_sub(1);
    let forward = Arc::clone(&job.forward);
    let (mut gone, mut full) = (false, None);
    let failure = match outcome {
        Outcome::Delivered => {
            state.delivered += 1;
            None
        }
        Outcome::Retry(_) | Outcome::Refused(_) if state.removed || state.paused => {
            state.dropped += 1;
            gone = true;
            None
        }
        Outcome::Retry(failure) => {
            let delay = usize::from(job.attempts)
                .checked_sub(1)
                .and_then(|i| RETRY_DELAYS.get(i));
            match delay {
                Some(delay) => {
                    job.not_before = Instant::now() + *delay;
                    full = target.push(&mut state, job);
                    None
                }
                None => Some((failure, job.attempts)),
            }
        }
        Outcome::Refused(failure) => Some((failure, job.attempts)),
    };
    if failure.is_some() {
        state.dropped += 1;
        state.give_up(&forward.body);
    }
    drop(state);
    if let Some(full) = full {
        full.write();
    }
    if let Some((failure, attempts)) = failure {
        tracing::warn!(
            host = target.url.host(),
            attempts,
            reason = %failure,
            "monobank relay: an event was dropped for a target"
        );
    }
    // One that was paused meanwhile stays: its owner is seeing to it.
    let remove = !gone
        && registered
            .is_some_and(|registry| target.failed_for_good(registry.failure_ttl(), registry.now()));
    after(target, registered, remove, health_changed);
    gone
}

/// What an attempt leaves to do: remove a target that keeps failing, or save that its
/// health changed.
fn after(target: &Arc<Target>, registry: Option<&Registry>, remove: bool, health_changed: bool) {
    let Some(registry) = registry else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if remove {
        runtime.spawn(Arc::clone(registry).remove_failing(Arc::clone(target)));
    } else if health_changed {
        runtime.spawn(Arc::clone(registry).save_health());
    }
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::net::SocketAddr;
    use std::str::FromStr as _;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use reqwest::dns::Resolve as _;

    use http::HeaderValue;
    use tokio::time::Instant;

    use super::super::notice::Notice;
    use super::super::{Filter, Forward, Job, MAX_QUEUED, Rule, Stop, Target, TargetUrl};
    use super::{
        Attempted, CheckingResolver, ForbiddenAddress, GetFailure, Lookup, Outcome, Sender,
        attempt, checked_addrs, finish, run,
    };
    use monobank_core::__private::reqwest;

    /// A resolver that answers `answers` in turn, the last one from then on.
    fn stub(answers: Vec<Vec<&'static str>>) -> (Lookup, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let lookup: Lookup = Arc::new(move |_host: String| {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            let answer = answers
                .get(n)
                .or_else(|| answers.last())
                .cloned()
                .unwrap_or_default();
            Box::pin(async move { Ok(addrs(&answer)) })
        });
        (lookup, calls)
    }

    #[tokio::test]
    async fn every_resolution_is_checked_so_a_name_that_rebinds_is_refused() {
        let (lookup, calls) = stub(vec![vec!["93.184.215.14:0"], vec!["127.0.0.1:0"]]);
        let resolver = CheckingResolver {
            allow_private: false,
            lookup,
        };
        let name = || reqwest::dns::Name::from_str("rebind.example").unwrap();
        let first: Vec<SocketAddr> = resolver.resolve(name()).await.unwrap().collect();
        assert_eq!(first, addrs(&["93.184.215.14:0"]));
        let second = resolver.resolve(name()).await.err().unwrap();
        assert!(
            second.downcast_ref::<ForbiddenAddress>().is_some(),
            "{second}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2, "nothing is cached");
    }

    #[tokio::test]
    async fn a_get_to_a_name_with_a_private_address_is_refused_before_it_connects() {
        let (lookup, calls) = stub(vec![vec!["10.0.0.1:0", "93.184.215.14:0"]]);
        let sender = Sender::checked_with(false, lookup).unwrap();
        // The address rule does not depend on the scheme, and `http` needs no TLS, so
        // every build states it.
        let url = TargetUrl::parse("http://rebind.example:8443/hook", true).unwrap();
        for _ in 0..2 {
            assert!(matches!(
                sender.validate(&url).await,
                Err(GetFailure::Forbidden)
            ));
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "resolved again for each connection"
        );

        // An HTTP client without TLS refuses `https` before it resolves the name, so
        // only a build with TLS can say why. Another crate in the same build may turn
        // TLS on, so without these features only the refusal is certain.
        let url = TargetUrl::parse("https://rebind.example:8443/hook", false).unwrap();
        let refused = sender.validate(&url).await;
        if cfg!(any(feature = "rustls", feature = "native-tls")) {
            assert!(matches!(refused, Err(GetFailure::Forbidden)), "{refused:?}");
        } else {
            assert!(refused.is_err());
        }
    }

    #[test]
    fn what_a_filter_dropped_is_logged_when_idle_or_after_a_pause_and_an_attempt() {
        use std::time::Duration;
        // The last retry comes 600 s after the second attempt; an attempt takes 5 s.
        assert_eq!(super::report_after(), Duration::from_secs(600 + 5));
        let since = Instant::now();
        let after = |millis| since + Duration::from_millis(millis);
        for (lost, idle, now, want) in [
            (false, true, after(10_000_000), false),
            (false, false, after(10_000_000), false),
            (true, true, since, true),
            (true, true, after(1), true),
            (true, false, since, false),
            (true, false, after(604_999), false),
            (true, false, after(605_000), true),
            (true, false, after(10_000_000), true),
        ] {
            let lost = lost.then_some(since);
            assert_eq!(
                super::report_now(lost, idle, now),
                want,
                "{lost:?} {idle} {now:?}"
            );
        }
        // A clock that went back is not an elapsed pause.
        assert!(!super::report_now(Some(after(1000)), false, since));
    }

    fn job(body: &[u8]) -> Job {
        Job {
            forward: Arc::new(Forward {
                body: body.to_vec(),
                x_sign: HeaderValue::from_static("s"),
                x_key_id: None,
                hops: 1,
            }),
            attempts: 0,
            not_before: Instant::now(),
            place: 0,
        }
    }

    /// Takes the first waiting job, as the worker does before an attempt.
    fn take(target: &Target) -> Job {
        let mut state = target.lock();
        state.in_flight += 1;
        state.waiting.pop_front().unwrap()
    }

    fn waiting(target: &Target) -> Vec<Vec<u8>> {
        let state = target.lock();
        let bodies = state.waiting.iter().map(|job| job.forward.body.clone());
        bodies.collect()
    }

    fn target_with(bodies: impl IntoIterator<Item = String>) -> Arc<Target> {
        let url = TargetUrl::parse("https://hook.example/a", false).unwrap();
        let target = Arc::new(Target::new(url, Rule::Filter(Filter::default())));
        for body in bodies {
            assert!(
                target
                    .push(&mut target.lock(), job(body.as_bytes()))
                    .is_none()
            );
        }
        target
    }

    #[test]
    fn jobs_put_back_by_a_hold_keep_their_order_whichever_ends_first() {
        for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
            let target = target_with(["1", "2", "3", "4"].map(str::to_owned));
            let mut taken: Vec<_> = (0..3).map(|_| Some(take(&target))).collect();
            for i in order {
                finish(&target, None, taken[i].take().unwrap(), Attempted::Held);
            }
            assert_eq!(waiting(&target), [b"1", b"2", b"3", b"4"], "{order:?}");
            assert_eq!(target.counters(), (4, 0, 0, 0));
        }
    }

    #[test]
    fn jobs_put_back_by_a_hold_keep_the_queues_bound() {
        let target = target_with((0..2).map(|n| n.to_string()));
        let taken = [take(&target), take(&target)];
        for n in 2..MAX_QUEUED + 1 {
            assert!(
                target
                    .push(&mut target.lock(), job(n.to_string().as_bytes()))
                    .is_none()
            );
        }
        for job in taken {
            finish(&target, None, job, Attempted::Held);
        }
        // One too many: the oldest is dropped and counted, as when an event comes.
        let kept: Vec<_> = (1..=MAX_QUEUED)
            .map(|n| n.to_string().into_bytes())
            .collect();
        assert_eq!(waiting(&target), kept);
        assert_eq!(target.counters(), (MAX_QUEUED, 0, 0, 1));
    }

    /// Runs the task of `target` with a sender whose attempts wait for a permit of the
    /// semaphore, then answer `outcome`.
    fn spawn_run(
        target: &Arc<Target>,
        outcome: Outcome,
    ) -> (tokio::task::JoinHandle<()>, Arc<tokio::sync::Semaphore>) {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let waits = Arc::clone(&gate);
        let sender = Sender::Fake(Arc::new(move |_: &TargetUrl, _: &Forward| {
            let waits = Arc::clone(&waits);
            Box::pin(async move {
                waits.acquire().await.unwrap().forget();
                outcome
            })
        }));
        let task = tokio::spawn(run(
            Arc::clone(target),
            sender,
            Arc::new(Stop::default()),
            None,
        ));
        (task, gate)
    }

    /// Lets the tasks run: on the paused clock time moves on once they all wait.
    async fn rest() {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_task_of_a_removed_target_ends_once_nothing_is_in_flight() {
        for outcome in [Outcome::Delivered, Outcome::Retry(super::Failure::Timeout)] {
            // Five: four in flight, one waiting.
            let target = target_with((0..5).map(|n| n.to_string()));
            let (task, gate) = spawn_run(&target, outcome);
            rest().await;
            assert_eq!(target.counters(), (1, 4, 0, 0));
            let lines = Lines::default();
            let _guard = tracing::subscriber::set_default(lines.clone());
            target.close(true).into_iter().for_each(Notice::write);
            gate.add_permits(3);
            rest().await;
            assert!(!task.is_finished(), "one is in flight");
            gate.add_permits(1);
            rest().await;
            assert!(task.is_finished(), "{outcome:?}");
            let (waiting, in_flight, delivered, dropped) = target.counters();
            assert_eq!((waiting, in_flight, delivered + dropped), (0, 0, 5));
            // Also those that failed after the removal.
            assert_eq!(lost(&lines), dropped, "{lines:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_task_of_a_removed_target_ends_under_a_hold_and_with_a_retry_pending() {
        let held = target_with(["1".to_owned()]);
        held.hold();
        let (task, _gate) = spawn_run(&held, Outcome::Delivered);
        rest().await;
        let _ = held.close(true);
        rest().await;
        assert!(task.is_finished(), "under a hold");

        let retrying = target_with(["1".to_owned()]);
        let (task, gate) = spawn_run(&retrying, Outcome::Retry(super::Failure::Timeout));
        gate.add_permits(1);
        rest().await;
        assert_eq!(retrying.counters(), (1, 0, 0, 0), "a retry waits");
        let _ = retrying.close(true);
        rest().await;
        assert!(task.is_finished(), "with a retry pending");
        assert_eq!(retrying.counters(), (0, 0, 0, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn the_task_of_a_paused_target_goes_on() {
        let target = target_with(["1".to_owned()]);
        let (task, gate) = spawn_run(&target, Outcome::Delivered);
        gate.add_permits(2);
        rest().await;
        let _ = target.close(false);
        rest().await;
        assert!(!task.is_finished());
        target.reopen();
        assert!(target.push(&mut target.lock(), job(b"2")).is_none());
        target.wake.notify_one();
        rest().await;
        assert_eq!(target.counters(), (0, 0, 2, 0));
        task.abort();
    }

    /// Collects events as lines of text.
    #[derive(Clone, Default, Debug)]
    pub(crate) struct Lines(pub(crate) Arc<std::sync::Mutex<Vec<String>>>);

    struct Line(String);

    impl tracing::field::Visit for Line {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            use std::fmt::Write as _;
            write!(self.0, " {}={value:?}", field.name()).unwrap();
        }
    }

    /// An event as text: the level, then the fields and the message.
    pub(crate) fn line(event: &tracing::Event<'_>) -> String {
        let mut line = Line(event.metadata().level().to_string());
        event.record(&mut line);
        line.0
    }

    /// The sum of `lost` over the warnings.
    pub(crate) fn lost(lines: &Lines) -> u64 {
        let lines = lines.0.lock().unwrap();
        lines
            .iter()
            .filter(|line| line.starts_with("WARN"))
            .filter_map(|line| {
                let number = line.split_once("lost=")?.1.split(' ').next()?;
                number.parse::<u64>().ok()
            })
            .sum()
    }

    impl tracing::Subscriber for Lines {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            self.0.lock().unwrap().push(line(event));
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[test]
    fn a_dropped_queue_is_one_warning_with_the_id_and_the_number() {
        for (removed, says, not) in [(true, "removed", "paused"), (false, "paused", "removed")] {
            let target = target_with((0..3).map(|n| format!("PRIVATE-{n}")));
            let lines = Lines::default();
            tracing::subscriber::with_default(lines.clone(), || {
                target.close(removed).into_iter().for_each(Notice::write);
                // Nothing is left to drop, and nothing to say.
                assert!(target.close(removed).is_empty());
            });
            let lines = lines.0.lock().unwrap().clone();
            assert_eq!(lines.len(), 1, "{lines:?}");
            let line = &lines[0];
            assert!(line.starts_with("WARN"), "{line}");
            assert!(line.contains(target.id().as_str()), "{line}");
            assert!(line.contains("lost=3"), "{line}");
            // Without the id: it is random, and may have a short word in it.
            let rest = line.replace(target.id().as_str(), "<id>");
            assert!(rest.contains(says) && !rest.contains(not), "{line}");
            for secret in ["PRIVATE", "hook.example", "https"] {
                assert!(!rest.contains(secret), "{line}");
            }
        }
    }

    #[tokio::test]
    async fn a_job_taken_just_before_a_hold_goes_back_to_the_head_and_is_sent_once_released() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = Arc::clone(&sent);
        let sender = Sender::Fake(Arc::new(move |_: &TargetUrl, forward: &Forward| {
            seen.lock().unwrap().push(forward.body.clone());
            Box::pin(async { Outcome::Delivered })
        }));
        // The worker took "taken" and is about to send it; "later" came after.
        let target = target_with(["taken", "later"].map(str::to_owned));
        let taken = take(&target);
        target.hold();
        let (taken, attempted) = attempt(sender.clone(), Arc::clone(&target), None, taken).await;
        assert!(matches!(attempted, Attempted::Held));
        assert_eq!(taken.attempts, 0, "no attempt counted");
        finish(&target, None, taken, attempted);
        {
            let state = target.lock();
            assert_eq!(state.in_flight, 0);
            assert_eq!(state.dropped, 0);
            let order: Vec<&[u8]> = state
                .waiting
                .iter()
                .map(|job| job.forward.body.as_slice())
                .collect();
            assert_eq!(order, [&b"taken"[..], b"later"], "back at the head");
        }
        assert!(sent.lock().unwrap().is_empty(), "nothing sent while held");
        assert!(target.release().is_none());
        let worker = tokio::spawn(run(
            Arc::clone(&target),
            sender,
            Arc::new(Stop::default()),
            None,
        ));
        for _ in 0..200 {
            if sent.lock().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        worker.abort();
        assert_eq!(
            *sent.lock().unwrap(),
            vec![b"taken".to_vec(), b"later".to_vec()],
            "each sent once, in order"
        );
    }

    fn addrs(list: &[&str]) -> Vec<SocketAddr> {
        list.iter().map(|addr| addr.parse().unwrap()).collect()
    }

    #[test]
    fn a_name_with_any_address_not_globally_reachable_is_refused() {
        // One bad address is enough: the client may pick any of them.
        for found in [
            &["93.184.215.14:443", "127.0.0.1:443"][..],
            &["10.0.0.1:443"],
            &["[::1]:443"],
            &["[::ffff:192.168.1.1]:443"],
            &["[fd00::1]:443"],
        ] {
            let error = checked_addrs(addrs(found), false).unwrap_err();
            assert!(
                error.downcast_ref::<ForbiddenAddress>().is_some(),
                "{found:?}"
            );
        }
        assert!(checked_addrs(Vec::new(), false).is_err());
    }

    #[test]
    fn public_addresses_pass_and_mapped_ones_are_dialled_as_ipv4() {
        let found = addrs(&[
            "93.184.215.14:443",
            "[2606:2800:21f:cb07:6820:80da:af6b:8b2c]:443",
        ]);
        assert_eq!(checked_addrs(found.clone(), false).unwrap(), found);
        assert_eq!(
            checked_addrs(addrs(&["[::ffff:10.0.0.1]:8080"]), true).unwrap(),
            addrs(&["10.0.0.1:8080"])
        );
        assert_eq!(
            checked_addrs(addrs(&["127.0.0.1:80"]), true).unwrap(),
            addrs(&["127.0.0.1:80"]),
            "allowed for privileged owners"
        );
    }
}
