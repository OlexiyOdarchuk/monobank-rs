//! Credentials of the HTTP API: who sent a request (a relay key, the admin secret, the
//! account's own token checked with the bank), the client address, and the limit on
//! failed credentials.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use http::{HeaderMap, HeaderValue, StatusCode};
use monobank_core::{
    ApiRequest, Authorizer, Error, RetryClass, SignableRequest, TokenAuth, Transport,
};
use tokio::time::Instant;
use tracing::Instrument as _;

use super::super::accounts::OwnerAccounts;
use super::keys::{Digest, KeyInfo, sha256};
use crate::client::Client;
use crate::client_info::ClientId;

/// Failed credentials per [`FAILURE_WINDOW`] from one client address; past it the
/// address gets 429.
pub(super) const FAILURE_LIMIT: usize = 10;
pub(super) const FAILURE_WINDOW: Duration = Duration::from_secs(60);
/// The addresses the limiter remembers. When it is full, the one whose last failure is
/// oldest is forgotten.
pub(super) const MAX_FAILURE_CLIENTS: usize = 10_000;
/// How many clients with an attempt in progress a full table steps over to find one to
/// forget.
const EVICT_SCAN: usize = 16;

/// The relay's own limit on asking the bank about account tokens: one call per 5 s for
/// the whole relay, so tokens nobody holds cannot make it call the bank often. A token
/// the bank accepted lately does not wait for it.
pub(super) const BANK_CHECK_INTERVAL: Duration = Duration::from_secs(5);
/// One bank call, and the read of the owner's `clientId`.
pub(super) const BANK_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an answer about a token is kept, by the token's SHA-256.
pub(super) const ACCEPTED_FOR: Duration = Duration::from_secs(10 * 60);
pub(super) const REFUSED_FOR: Duration = Duration::from_secs(60);
/// How long the bank's client-info of an accepted token is kept, for the account's
/// `GET /personal/client-info`: personal data, so shorter than the answer.
pub(super) const PROFILE_FOR: Duration = Duration::from_secs(60);
/// The longest the relay waits before asking the bank about a token again after an
/// answer the bank could not give, whatever `Retry-After` it sent.
pub(super) const MAX_BANK_WAIT: Duration = Duration::from_secs(5 * 60);
/// The longest value that can be a monobank token, in bytes.
const MAX_TOKEN_LEN: usize = 128;
/// The answers kept.
pub(super) const MAX_CHECK_CACHE: usize = 1024;
/// How long a token the bank accepted is remembered (in memory only), and how many are.
pub(super) const KNOWN_FOR: Duration = Duration::from_secs(24 * 60 * 60);
pub(super) const MAX_KNOWN_TOKENS: usize = 1024;

/// An accepted `X-Token`.
#[derive(Debug, Clone)]
pub(super) enum Credential {
    /// A relay key, as it was when it was checked.
    Key(Box<KeyInfo>),
    Admin,
    /// The account's token, with the bank's client-info when it was asked for and is
    /// there.
    Account(Option<Profile>),
}

impl Credential {
    /// Whether it may manage keys: the account and the admin.
    pub(super) fn manages(&self) -> bool {
        matches!(self, Self::Admin | Self::Account(_))
    }
}

/// The bank's client-info of the account, as the bank sent it. `Debug` hides it: it is
/// personal data.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Profile(Arc<[u8]>);

impl Profile {
    pub(super) fn new(body: Vec<u8>) -> Self {
        Self(body.into())
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl std::fmt::Debug for Profile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Profile(***)")
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing panics while these locks are held; if something ever did, the tables are
    // still usable: at worst a counter is off by one.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A network of trusted proxies: an address and how many leading bits count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct IpNet {
    addr: IpAddr,
    len: u8,
}

impl IpNet {
    /// Reads `"10.0.0.0/8"`, `"fd00::/8"` or a bare address. An IPv4-mapped network
    /// (`"::ffff:10.0.0.0/104"`) is its IPv4 network (`/96 + n` is `/n`), since peers
    /// are compared in their IPv4 form; the error says what is wrong.
    pub(super) fn parse(text: &str) -> Result<Self, &'static str> {
        const NOT_AN_ADDRESS: &str = "is not an IP address or network";
        const OVER_MAPPED: &str = "covers IPv4-mapped addresses (::ffff:0:0/96) as an IPv6 \
             network, which is refused: write IPv4 proxies as IPv4 networks such as \
             10.0.0.0/8 (a mapped network such as ::ffff:10.0.0.0/104 needs a prefix of at \
             least /96)";
        const MAPPED: IpAddr = IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0, 0));
        let (addr, len) = match text.split_once('/') {
            Some((addr, len)) => (addr, Some(len)),
            None => (text, None),
        };
        let written = addr.parse::<IpAddr>().map_err(|_| NOT_AN_ADDRESS)?;
        let addr = written.to_canonical();
        let mapped = written.is_ipv6() && addr.is_ipv4();
        let max: u8 = if written.is_ipv4() { 32 } else { 128 };
        let len = match len {
            None => max,
            Some(len) if !len.is_empty() && len.bytes().all(|b| b.is_ascii_digit()) => len
                .parse::<u8>()
                .ok()
                .filter(|&len| len <= max)
                .ok_or(NOT_AN_ADDRESS)?,
            Some(_) => return Err(NOT_AN_ADDRESS),
        };
        let len = if mapped {
            len.checked_sub(96).ok_or(OVER_MAPPED)?
        } else {
            len
        };
        // An IPv6 network over the whole mapped range would seem to trust IPv4 peers,
        // but peers are compared in their IPv4 form, so it would never match them.
        if written.is_ipv6() && !mapped && len <= 96 && mask(MAPPED, len) == mask(addr, len) {
            return Err(OVER_MAPPED);
        }
        Ok(Self {
            addr: mask(addr, len),
            len,
        })
    }

    fn contains(&self, addr: IpAddr) -> bool {
        addr.is_ipv4() == self.addr.is_ipv4() && mask(addr, self.len) == self.addr
    }
}

/// `addr` with only its first `len` bits.
fn mask(addr: IpAddr, len: u8) -> IpAddr {
    match addr {
        IpAddr::V4(v4) => {
            let bits = u32::from(v4);
            let keep = u32::MAX
                .checked_shl(32 - u32::from(len.min(32)))
                .unwrap_or(0);
            IpAddr::V4(Ipv4Addr::from(bits & keep))
        }
        IpAddr::V6(v6) => {
            let bits = u128::from(v6);
            let keep = u128::MAX
                .checked_shl(128 - u32::from(len.min(128)))
                .unwrap_or(0);
            IpAddr::V6(Ipv6Addr::from(bits & keep))
        }
    }
}

/// Who the client of a request is, for the limit on failed credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClientAddr {
    Known(IpAddr),
    /// A trusted proxy (this one) named the client in a form that is not an address.
    UnknownVia(IpAddr),
    /// The program did not pass an address.
    Unknown,
}

/// The address of the client: the direct peer, or, when the peer is a trusted proxy, the
/// right-most address in `X-Forwarded-For` that is not a trusted proxy (every hop
/// trusted: the left-most one).
pub(super) fn client_addr(
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    proxies: &[IpNet],
) -> ClientAddr {
    let Some(peer) = peer.map(|peer| peer.to_canonical()) else {
        return ClientAddr::Unknown;
    };
    let trusted = |addr: IpAddr| proxies.iter().any(|net| net.contains(addr));
    if !trusted(peer) {
        return ClientAddr::Known(peer);
    }
    let hops: Vec<Option<&str>> = headers
        .get_all("x-forwarded-for")
        .iter()
        // Each hop by itself: bytes a client put in front leave the proxies' own readable.
        .flat_map(|value| value.as_bytes().split(|&b| b == b','))
        .map(|hop| std::str::from_utf8(hop).ok())
        .collect();
    let mut last = peer;
    for hop in hops.iter().rev() {
        let Some(addr) = hop.and_then(parse_hop) else {
            return ClientAddr::UnknownVia(last);
        };
        if !trusted(addr) {
            return ClientAddr::Known(addr);
        }
        last = addr;
    }
    ClientAddr::Known(last)
}

/// An address with or without a port: `1.2.3.4`, `1.2.3.4:80`, `2001:db8::1`,
/// `[2001:db8::1]:443`; a zone is dropped.
fn parse_hop(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    let unzoned = match text.find('%') {
        Some(at) if text.starts_with('[') => {
            let end = text.get(at..)?.find(']')? + at;
            format!("{}{}", text.get(..at)?, text.get(end..)?)
        }
        Some(at) => text.get(..at)?.to_owned(),
        None => text.to_owned(),
    };
    unzoned
        .parse::<SocketAddr>()
        .map(|socket| socket.ip())
        .or_else(|_| unzoned.parse::<IpAddr>())
        .ok()
        .map(|addr| addr.to_canonical())
}

/// The counter of a client in the failure limiter: its address, an IPv6 address by its
/// /64, `unknown@<proxy>` for a client a trusted proxy named in another form, or `""`
/// for every request without an address.
pub(super) fn client_key(addr: ClientAddr) -> String {
    match addr {
        ClientAddr::Unknown => String::new(),
        ClientAddr::UnknownVia(proxy) => format!("unknown@{proxy}"),
        ClientAddr::Known(IpAddr::V4(v4)) => v4.to_string(),
        ClientAddr::Known(v6 @ IpAddr::V6(_)) => format!("{}/64", mask(v6, 64)),
    }
}

/// Counts failed credentials per client. An attempt counts while it is checked, so
/// parallel attempts cannot pass the limit together; one that succeeds is taken back.
///
/// It holds only clients with an attempt in progress or a failure in the last minute,
/// so a client whose attempts succeed takes no room. Clients with failures are kept in
/// the order of their last failure: a full table forgets the one whose last failure is
/// oldest, without a scan of the table.
#[derive(Debug, Default)]
pub(super) struct FailureLimiter {
    clients: HashMap<String, Failures>,
    /// The clients with failures, by the number of their last failure.
    by_last_failure: BTreeMap<u64, String>,
    next: u64,
}

#[derive(Debug, Default)]
struct Failures {
    /// Within the window, oldest first.
    times: VecDeque<Instant>,
    pending: usize,
    /// The client's place in `by_last_failure`; `None` without failures.
    order: Option<u64>,
}

impl FailureLimiter {
    /// Starts an attempt of `client`, or says how long it has to wait.
    pub(super) fn begin(&mut self, client: &str, now: Instant) -> Result<(), Duration> {
        if !self.clients.contains_key(client) {
            if self.clients.len() >= MAX_FAILURE_CLIENTS {
                self.evict();
            }
            // When every client in the table has an attempt in progress, the table
            // grows past its bound by those attempts, which end soon.
            self.clients.insert(client.to_owned(), Failures::default());
        }
        let Self {
            clients,
            by_last_failure,
            ..
        } = self;
        let Some(failures) = clients.get_mut(client) else {
            return Ok(());
        };
        expire(failures, now, by_last_failure);
        if failures.times.len() + failures.pending >= FAILURE_LIMIT {
            let wait = failures
                .times
                .front()
                .map_or(Duration::from_secs(1), |first| {
                    (*first + FAILURE_WINDOW)
                        .saturating_duration_since(now)
                        .max(Duration::from_secs(1))
                });
            return Err(wait);
        }
        failures.pending += 1;
        Ok(())
    }

    /// Ends an attempt `begin` let through.
    pub(super) fn end(&mut self, client: &str, failed: bool, now: Instant) {
        let Self {
            clients,
            by_last_failure,
            next,
        } = self;
        let Some(failures) = clients.get_mut(client) else {
            return;
        };
        if failures.pending == 0 {
            return;
        }
        failures.pending -= 1;
        if failed {
            failures.times.push_back(now);
            if let Some(old) = failures.order.take() {
                by_last_failure.remove(&old);
            }
            by_last_failure.insert(*next, client.to_owned());
            failures.order = Some(*next);
            *next += 1;
        }
        expire(failures, now, by_last_failure);
        if failures.times.is_empty() && failures.pending == 0 {
            clients.remove(client);
        }
    }

    /// Forgets the client whose last failure is oldest and that has no attempt in
    /// progress, looking at no more than [`EVICT_SCAN`] clients.
    fn evict(&mut self) {
        let victim = self
            .by_last_failure
            .iter()
            .take(EVICT_SCAN)
            .find(|(_, client)| self.clients.get(*client).is_some_and(|f| f.pending == 0))
            .map(|(order, client)| (*order, client.clone()));
        if let Some((order, client)) = victim {
            self.by_last_failure.remove(&order);
            self.clients.remove(&client);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.clients.len()
    }

    #[cfg(test)]
    pub(super) fn holds(&self, client: &str) -> bool {
        self.clients.contains_key(client)
    }

    /// How many failures of `client` are counted now.
    #[cfg(test)]
    pub(super) fn failures_of(&self, client: &str) -> usize {
        self.clients.get(client).map_or(0, |f| f.times.len())
    }
}

/// Forgets the failures older than the window.
fn expire(failures: &mut Failures, now: Instant, by_last_failure: &mut BTreeMap<u64, String>) {
    while failures
        .times
        .front()
        .is_some_and(|&first| now >= first + FAILURE_WINDOW)
    {
        failures.times.pop_front();
    }
    if failures.times.is_empty()
        && let Some(order) = failures.order.take()
    {
        by_last_failure.remove(&order);
    }
}

/// An attempt in the failure limiter. Dropped without [`finish`](Self::finish) (the
/// request was cancelled before the bank was asked), it ends as not failed, so a
/// cancelled check never holds a place in the limit. Once the bank is asked, the
/// account check's own task holds it and ends it with the bank's answer.
pub(super) struct Attempt {
    limiter: Arc<Mutex<FailureLimiter>>,
    client: String,
    done: bool,
}

impl Attempt {
    pub(super) fn begin(
        limiter: &Arc<Mutex<FailureLimiter>>,
        client: String,
        now: Instant,
    ) -> Result<Self, Duration> {
        lock(limiter).begin(&client, now)?;
        Ok(Self {
            limiter: Arc::clone(limiter),
            client,
            done: false,
        })
    }

    pub(super) fn finish(mut self, failed: bool) {
        self.done = true;
        lock(&self.limiter).end(&self.client, failed, Instant::now());
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.done {
            lock(&self.limiter).end(&self.client, false, Instant::now());
        }
    }
}

/// What the bank says about a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Outcome {
    Accepted,
    Refused,
    /// The bank could not be asked, or could not answer: 503 `BANK_UNAVAILABLE`.
    Unavailable,
}

/// The tokens the bank accepted lately, by their SHA-256, in memory only.
#[derive(Debug, Default)]
#[cfg_attr(test, derive(Clone, PartialEq))]
pub(super) struct KnownTokens {
    by_digest: HashMap<Digest, (Instant, u64)>,
    /// Oldest first.
    by_age: BTreeMap<u64, Digest>,
    next: u64,
}

impl KnownTokens {
    /// Remembers `digest` for [`KNOWN_FOR`], as the newest; the oldest goes when full.
    pub(super) fn add(&mut self, digest: Digest, now: Instant) {
        self.remove(&digest);
        if self.by_digest.len() >= MAX_KNOWN_TOKENS
            && let Some((_, oldest)) = self.by_age.pop_first()
        {
            self.by_digest.remove(&oldest);
        }
        self.by_digest.insert(digest, (now + KNOWN_FOR, self.next));
        self.by_age.insert(self.next, digest);
        self.next += 1;
    }

    pub(super) fn remove(&mut self, digest: &Digest) {
        if let Some((_, age)) = self.by_digest.remove(digest) {
            self.by_age.remove(&age);
        }
    }

    /// Whether `digest` is remembered; forgets it once its time is over.
    pub(super) fn has(&mut self, digest: &Digest, now: Instant) -> bool {
        match self.by_digest.get(digest) {
            Some(&(until, _)) if now < until => true,
            Some(_) => {
                self.remove(digest);
                false
            }
            None => false,
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.by_digest.len()
    }
}

#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq))]
struct Cached {
    outcome: Outcome,
    until: Instant,
    /// The bank's client-info of an accepted token, until `profile_until`.
    profile: Option<(Profile, Instant)>,
    /// When the bank may be asked again for the profile of a token still accepted,
    /// after an answer it could not give.
    profile_after: Option<Instant>,
}

/// What the account check remembers between requests.
#[derive(Debug, Default)]
#[cfg_attr(test, derive(Clone, PartialEq))]
pub(super) struct CheckState {
    cache: HashMap<Digest, Cached>,
    last_call: Option<Instant>,
    known: KnownTokens,
    /// Until when no token may be checked with the bank: its edge is blocking the
    /// relay's IP, and every call from there may lengthen the block (maintainer,
    /// 2026-12-23).
    paused_until: Option<Instant>,
}

impl CheckState {
    /// The answer kept about a token, and for [`Outcome::Unavailable`] how long until
    /// the bank may be asked again.
    #[cfg(test)]
    pub(super) fn cached(&mut self, digest: &Digest, now: Instant) -> Option<(Outcome, Duration)> {
        self.cached_with(digest, now, false)
            .map(|(outcome, wait, _)| (outcome, wait))
    }

    /// [`cached`](Self::cached), with the profile of an accepted token. With `profile`,
    /// an accepted token whose profile is gone is asked about again (`None`), or waits
    /// as long as the bank said after it could not give one.
    pub(super) fn cached_with(
        &mut self,
        digest: &Digest,
        now: Instant,
        profile: bool,
    ) -> Option<(Outcome, Duration, Option<Profile>)> {
        let cached = self.cache.get(digest)?.clone();
        if now >= cached.until {
            self.cache.remove(digest);
            return None;
        }
        let kept = cached
            .profile
            .filter(|(_, until)| now < *until)
            .map(|(profile, _)| profile);
        match cached.outcome {
            Outcome::Unavailable => Some((
                cached.outcome,
                cached.until.saturating_duration_since(now),
                None,
            )),
            Outcome::Accepted if profile && kept.is_none() => {
                let wait = cached
                    .profile_after
                    .map_or(Duration::ZERO, |after| after.saturating_duration_since(now));
                (!wait.is_zero()).then_some((Outcome::Unavailable, wait, None))
            }
            outcome => Some((outcome, Duration::ZERO, kept)),
        }
    }

    /// Forgets the profile kept with `digest` until `until`, unless a later answer took
    /// its place: it is personal data, cleared also when nobody asks again.
    pub(super) fn clear_profile(&mut self, digest: &Digest, until: Instant) {
        if let Some(cached) = self.cache.get_mut(digest)
            && cached.profile.as_ref().is_some_and(|(_, at)| *at == until)
        {
            cached.profile = None;
        }
    }

    /// How long the relay-wide pause after an edge block has left, if one is on.
    pub(super) fn paused(&mut self, now: Instant) -> Option<Duration> {
        let until = self.paused_until?;
        if now >= until {
            self.paused_until = None;
            return None;
        }
        Some(until.saturating_duration_since(now))
    }

    /// Stops every bank call for `wait`. When blocks overlap (a call already in flight
    /// meets one too) the later end wins: a block never shortens the pause.
    pub(super) fn pause(&mut self, wait: Duration, now: Instant) {
        // The wait is at most 5 minutes already; never overflow all the same.
        let until = now.checked_add(wait.min(MAX_BANK_WAIT)).unwrap_or(now);
        self.paused_until = Some(self.paused_until.map_or(until, |was| was.max(until)));
    }

    /// Takes the relay's next bank call, or says how long until it may. A token the
    /// bank accepted lately needs no turn, so tokens nobody holds do not keep the owner
    /// waiting; how often the bank is asked about it is bounded by the answer kept.
    /// During a pause nobody gets one.
    pub(super) fn reserve(&mut self, digest: &Digest, now: Instant) -> Duration {
        if let Some(left) = self.paused(now) {
            return left;
        }
        if self.known.has(digest, now) {
            return Duration::ZERO;
        }
        if let Some(last) = self.last_call {
            let wait = (last + BANK_CHECK_INTERVAL).saturating_duration_since(now);
            if !wait.is_zero() {
                return wait;
            }
        }
        self.last_call = Some(now);
        Duration::ZERO
    }

    /// Keeps an answer about a token. One the bank could not give is kept for `wait`
    /// only, and changes nothing in what is known about the token.
    #[cfg(test)]
    pub(super) fn store(&mut self, digest: Digest, outcome: Outcome, wait: Duration, now: Instant) {
        self.store_with(digest, outcome, wait, now, None);
    }

    /// [`store`](Self::store) with the bank's client-info of an accepted token, kept for
    /// [`PROFILE_FOR`]. An answer the bank could not give leaves one accepted before as
    /// it is, and holds back asking for its profile for `wait`.
    pub(super) fn store_with(
        &mut self,
        digest: Digest,
        outcome: Outcome,
        wait: Duration,
        now: Instant,
        profile: Option<Profile>,
    ) {
        if outcome == Outcome::Unavailable
            && let Some(old) = self.cache.get_mut(&digest)
            && old.outcome == Outcome::Accepted
            && now < old.until
        {
            old.profile_after = Some(now + wait);
            return;
        }
        if self.cache.len() >= MAX_CHECK_CACHE {
            self.cache.retain(|_, cached| now < cached.until);
        }
        if self.cache.len() >= MAX_CHECK_CACHE {
            // Still full of live answers: drop any one. Each took a bank call, at most
            // one per 5 s, so this is rare.
            if let Some(any) = self.cache.keys().next().copied() {
                self.cache.remove(&any);
            }
        }
        let keep = match outcome {
            Outcome::Accepted => {
                self.known.add(digest, now);
                ACCEPTED_FOR
            }
            Outcome::Refused => {
                self.known.remove(&digest);
                REFUSED_FOR
            }
            Outcome::Unavailable => wait,
        };
        let profile = profile
            .filter(|_| outcome == Outcome::Accepted)
            .map(|profile| (profile, now + PROFILE_FOR));
        self.cache.insert(
            digest,
            Cached {
                outcome,
                until: now + keep,
                profile,
                profile_after: None,
            },
        );
    }

    #[cfg(test)]
    pub(super) fn cache_len(&self) -> usize {
        self.cache.len()
    }

    #[cfg(test)]
    pub(super) fn known(&mut self) -> &mut KnownTokens {
        &mut self.known
    }
}

/// Whether a value can be a monobank token: at most 128 bytes, each from
/// `A-Z a-z 0-9 - _ . ~ + / =`. For any other value the answer is known without the
/// bank; the rule is shared with go-monobank-sdk.
pub(super) fn can_be_token(value: &[u8]) -> bool {
    // An empty value never comes here: it is answered 401 first.
    !value.is_empty()
        && value.len() <= MAX_TOKEN_LEN
        && value
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.~+/=".contains(b))
}

/// What a bank status other than 200 says about a token: only 401 and the bank's own
/// 403 (JSON or blank) refuse it. Anything else (a 404 from a wrong base URL, a 400, a
/// redirect, 429, 5xx, and the page 403 of monobank's edge blocking the relay's IP,
/// [`ApiError::is_edge_block`](monobank_core::ApiError::is_edge_block): maintainer,
/// 2026-12-23) tells nothing about the token: wait for `Retry-After`, from 5 s to 5
/// minutes.
pub(super) fn status_outcome(
    status: StatusCode,
    edge_block: bool,
    retry_after: Option<Duration>,
) -> (Outcome, Duration) {
    let refused =
        status == StatusCode::UNAUTHORIZED || (status == StatusCode::FORBIDDEN && !edge_block);
    if refused {
        return (Outcome::Refused, Duration::ZERO);
    }
    let wait = retry_after
        .unwrap_or(Duration::ZERO)
        .clamp(BANK_CHECK_INTERVAL, MAX_BANK_WAIT);
    (Outcome::Unavailable, wait)
}

/// The `clientId` of a client-info answer: a string member of the top-level object, not
/// repeated.
pub(super) fn client_id_of(body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?;
    let members: super::body::RawMembers<'_> = serde_json::from_str(text).ok()?;
    let mut found = members.0.iter().filter(|(key, _)| key == "clientId");
    let (_, value) = found.next()?;
    if found.next().is_some() {
        return None;
    }
    serde_json::from_str::<String>(value.get()).ok()
}

/// One check per token at a time; the others then find its answer kept.
#[derive(Debug, Default)]
struct TokenLocks {
    locks: Mutex<HashMap<Digest, Arc<tokio::sync::Mutex<()>>>>,
}

/// A token's turn: frees the lock's entry when no one else waits for it. Owned, so the
/// bank call's task can hold it after the request is gone.
struct TokenTurn {
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    lock: Arc<tokio::sync::Mutex<()>>,
    digest: Digest,
    locks: Arc<TokenLocks>,
}

impl TokenLocks {
    async fn turn(self: &Arc<Self>, digest: Digest) -> TokenTurn {
        let lock = Arc::clone(lock(&self.locks).entry(digest).or_default());
        let guard = Arc::clone(&lock).lock_owned().await;
        TokenTurn {
            guard: Some(guard),
            lock,
            digest,
            locks: Arc::clone(self),
        }
    }
}

impl Drop for TokenTurn {
    fn drop(&mut self) {
        drop(self.guard.take());
        let mut locks = lock(&self.locks.locks);
        // The table's Arc and ours: nobody else waits.
        if Arc::strong_count(&self.lock) <= 2 {
            locks.remove(&self.digest);
        }
    }
}

/// Sends the value checked as it came, as `X-Token`.
struct RawToken(HeaderValue);

impl Authorizer for RawToken {
    fn authorize(&self, request: &mut SignableRequest<'_>) -> monobank_core::Result<()> {
        let mut value = self.0.clone();
        value.set_sensitive(true);
        request.headers_mut().insert(TokenAuth::HEADER, value);
        Ok(())
    }
}

/// The check of the account's own token with the bank.
pub(super) struct AccountCheck {
    /// The given client's transport without its rate limiter (maintainer, 2026-12-23):
    /// the relay limits these calls itself, and they must neither spend the app's budget
    /// nor wait in its queue past their 5 s. Its token is never sent.
    transport: Transport,
    client_id: Option<ClientId>,
    owner: Option<Arc<OwnerAccounts>>,
    /// Set once a `client_id` that is not the owner's has been reported.
    mismatch_reported: AtomicBool,
    locks: Arc<TokenLocks>,
    state: Mutex<CheckState>,
    /// One bank call, and the wait for the owner's `clientId`.
    timeout: Duration,
    /// How far the tests moved the check's clock.
    #[cfg(test)]
    skew: Mutex<Duration>,
}

impl std::fmt::Debug for AccountCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountCheck")
            .field("client_id", &self.client_id)
            .field("owner", &self.owner.is_some())
            .finish_non_exhaustive()
    }
}

impl AccountCheck {
    pub(super) fn new(
        client: &Client,
        client_id: Option<ClientId>,
        owner: Option<Arc<OwnerAccounts>>,
    ) -> Self {
        Self {
            transport: client.transport().without_rate_limiter(),
            client_id,
            owner,
            mismatch_reported: AtomicBool::new(false),
            locks: Arc::default(),
            state: Mutex::new(CheckState::default()),
            timeout: BANK_CHECK_TIMEOUT,
            #[cfg(test)]
            skew: Mutex::new(Duration::ZERO),
        }
    }

    fn now(&self) -> Instant {
        let now = Instant::now();
        #[cfg(test)]
        let now = now + *lock(&self.skew);
        now
    }

    /// Whether `token` is the account's, and for [`Outcome::Unavailable`] how long to
    /// wait.
    ///
    /// The bank call runs on a task of its own, as the owner's read does: a server
    /// drops the request's future when its client goes away, and the call's answer
    /// (kept, the token's wait, the relay-wide pause) must count for the next checks
    /// all the same (#223; go-monobank-sdk #365). That task takes `attempt` and ends it
    /// with the bank's answer, so a refusal counts as a failed credential of the
    /// client's address whether or not the client stayed. A request that goes away
    /// before the call starts none and takes no turn: nothing runs for it any more.
    pub(super) async fn check(
        self: &Arc<Self>,
        token: &HeaderValue,
        attempt: &mut Option<Attempt>,
        profile: bool,
    ) -> (Outcome, Duration, Option<Profile>) {
        let digest = sha256(token.as_bytes());
        if let Some(answer) = self.paused_or_cached(&digest, profile) {
            return answer;
        }
        let turn = self.locks.turn(digest).await;
        if let Some(answer) = self.paused_or_cached(&digest, profile) {
            return answer;
        }
        let Some(want) = self.account_id().await else {
            // The owner's read may have met a pause that began meanwhile.
            let left = lock(&self.state).paused(self.now()).unwrap_or_default();
            return (Outcome::Unavailable, BANK_CHECK_INTERVAL.max(left), None);
        };
        let wait = lock(&self.state).reserve(&digest, self.now());
        if !wait.is_zero() {
            return (Outcome::Unavailable, wait, None);
        }
        let call = Arc::clone(self).call(token.clone(), want, digest, turn, attempt.take());
        // No fallback that runs the call in this future: a dropped request would cancel
        // it again. Without a runtime the bank cannot be asked at all (`ask` needs one).
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return (Outcome::Unavailable, BANK_CHECK_INTERVAL, None);
        };
        // The request's span goes with the call, for the warnings it logs.
        runtime
            .spawn(call.instrument(tracing::Span::current()))
            .await
            // A task that panicked has kept nothing; the next check asks again.
            .unwrap_or((Outcome::Unavailable, BANK_CHECK_INTERVAL, None))
    }

    /// Asks the bank and keeps its answer, holding the token's turn until it is kept,
    /// so a check waiting behind this one finds it.
    async fn call(
        self: Arc<Self>,
        token: HeaderValue,
        want: String,
        digest: Digest,
        turn: TokenTurn,
        attempt: Option<Attempt>,
    ) -> (Outcome, Duration, Option<Profile>) {
        let (outcome, mut wait, profile) = self.ask(&token, &want).await;
        if let Some(attempt) = attempt {
            attempt.finish(outcome == Outcome::Refused);
        }
        let now = self.now();
        {
            let mut state = lock(&self.state);
            if outcome == Outcome::Unavailable {
                // A block met by this call, or by another meanwhile, may hold longer.
                wait = wait.max(state.paused(now).unwrap_or_default());
            }
            state.store_with(digest, outcome, wait, now, profile.clone());
        }
        drop(turn);
        if profile.is_some()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            // Cleared also when nobody asks again: it is personal data.
            let check = Arc::clone(&self);
            let until = now + PROFILE_FOR;
            runtime.spawn(async move {
                tokio::time::sleep(PROFILE_FOR).await;
                lock(&check.state).clear_profile(&digest, until);
            });
        }
        (outcome, wait, profile)
    }

    /// The kept answer, if any: it needs no bank call, so it holds during an
    /// edge-block pause too. Otherwise, during a pause, 503 for the time left, before
    /// anything (the owner's `clientId` included) is read from the bank. A 503 waits
    /// for the longer of the token's own hold and the pause.
    fn paused_or_cached(
        &self,
        digest: &Digest,
        profile: bool,
    ) -> Option<(Outcome, Duration, Option<Profile>)> {
        let now = self.now();
        let mut state = lock(&self.state);
        let paused = state.paused(now);
        match (state.cached_with(digest, now, profile), paused) {
            (Some((Outcome::Unavailable, hold, _)), Some(left)) => {
                Some((Outcome::Unavailable, hold.max(left), None))
            }
            (Some(cached), _) => Some(cached),
            (None, paused) => paused.map(|left| (Outcome::Unavailable, left, None)),
        }
    }

    /// The `clientId` a token must have: the configured one, or the owner's. `None` when
    /// the owner's cannot be read now, or differs from the configured one.
    async fn account_id(&self) -> Option<String> {
        let Some(owner) = &self.owner else {
            return self.client_id.as_ref().map(|id| id.as_str().to_owned());
        };
        let owners = tokio::time::timeout(self.timeout, owner.client_id())
            .await
            .ok()
            .flatten()?;
        if let Some(configured) = &self.client_id
            && !ids_equal(configured.as_str(), &owners)
        {
            // SeqCst: a plain once-flag; it guards nothing else.
            if !self.mismatch_reported.swap(true, Ordering::SeqCst) {
                tracing::warn!(
                    "monobank relay: the configured account client id is not the client id \
                     of the Source::Bank client; account tokens are refused"
                );
            }
            return None;
        }
        Some(owners)
    }

    /// Calls the bank's client-info with `token` and accepts it when the answer's
    /// `clientId` is `want`.
    async fn ask(&self, token: &HeaderValue, want: &str) -> (Outcome, Duration, Option<Profile>) {
        let request = ApiRequest::get("/personal/client-info")
            .retry(RetryClass::Never)
            .only_reads();
        let auth = RawToken(token.clone());
        let answer =
            tokio::time::timeout(self.timeout, self.transport.execute_bytes(request, &auth)).await;
        match answer {
            Ok(Ok(response)) => {
                let body = monobank_core::without_bom(&response.body);
                match client_id_of(body) {
                    Some(id) if ids_equal(&id, want) => (
                        Outcome::Accepted,
                        Duration::ZERO,
                        Some(Profile::new(body.to_vec())),
                    ),
                    Some(_) => (Outcome::Refused, Duration::ZERO, None),
                    None => {
                        tracing::warn!(
                            "monobank relay: the bank's client-info answer has no clientId; \
                             account tokens cannot be checked now"
                        );
                        (Outcome::Unavailable, BANK_CHECK_INTERVAL, None)
                    }
                }
            }
            Ok(Err(Error::Api(error))) => {
                let (outcome, wait) = status_outcome(
                    error.status().into(),
                    error.is_edge_block(),
                    error.retry_after(),
                );
                if error.is_edge_block() {
                    lock(&self.state).pause(wait, self.now());
                }
                if outcome == Outcome::Unavailable {
                    tracing::warn!(
                        status = error.status().as_u16(),
                        "monobank relay: the bank could not check an account token"
                    );
                }
                (outcome, wait, None)
            }
            // Not logged as it is: the error may hold the request.
            Ok(Err(_)) | Err(_) => {
                tracing::warn!(
                    "monobank relay: the bank could not be reached to check an account token"
                );
                (Outcome::Unavailable, BANK_CHECK_INTERVAL, None)
            }
        }
    }

    #[cfg(test)]
    pub(super) fn state(&self) -> MutexGuard<'_, CheckState> {
        lock(&self.state)
    }

    /// Moves the check's clock forward, so tests need not wait for its intervals.
    #[cfg(test)]
    pub(super) fn skip(&self, by: Duration) {
        *lock(&self.skew) += by;
    }

    #[cfg(test)]
    pub(super) fn now_for_tests(&self) -> Instant {
        self.now()
    }

    /// The tokens whose check is in progress.
    #[cfg(test)]
    pub(super) fn tokens_in_check(&self) -> usize {
        lock(&self.locks.locks).len()
    }

    #[cfg(test)]
    pub(super) fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }
}

fn ids_equal(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq as _;
    a.as_bytes().ct_eq(b.as_bytes()).into()
}
