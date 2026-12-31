//! The relay's HTTP API (protocol `relay/1`): relay keys and the credentials programs
//! call it with. See [`RelayApi`] and "HTTP API" in [the relay's docs](super).

mod adopt;
mod body;
mod checklimit;
mod credentials;
mod keys;
mod lock;
mod pull;
mod state;
mod targets;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, Response, StatusCode, header};
use monobank_core::{Error, InvalidRequest, Result, Secret, ensure_url_as_written};
use serde::Serialize;
use tokio::time::Instant;

pub use self::adopt::{AdoptError, BankAnswer};
pub use self::keys::{IssuedKey, KeyError, KeyId, KeyInfo, KeyRequest, KeyUpdate};
use self::pull::{CURSOR_HEADER, PATH_EVENTS};
pub(crate) use self::targets::Gets;
pub use self::targets::{DEFAULT_FAILURE_TTL, DEFAULT_MAX_TARGETS};
use super::address::check_ingress_url;
use super::mailbox::{DEFAULT_MAILBOX_BYTES, Mailboxes};

/// The keys and targets of a relay, for the delivery tasks.
pub(crate) type Registry = Arc<KeyStore>;

use self::body::{BodyError, read_key_fields};
use self::checklimit::CheckLimiter;
use self::credentials::{
    AccountCheck, Attempt, Credential, FailureLimiter, IpNet, Outcome, can_be_token, client_addr,
    client_key,
};
use self::keys::{Clock, Digest, KeyStore, digests_equal, parse_key, sha256, system_clock};
use self::lock::LockError;
pub(crate) use self::lock::{Patience, StateLock};
use self::targets::{PATH_CLIENT_INFO, PATH_TARGETS, PATH_WEBHOOK, TargetRules};
use super::accounts::OwnerAccounts;
use super::filter::Filter;
use super::{RawEvent, Registration, Relay, Sender, Target, TargetUrl};
use crate::client::Client;
use crate::client_info::ClientId;
use crate::redact::UrlOrigin;

/// The header on every answer of the relay's HTTP API, `X-Mono-Relay`, with the value
/// `1`: the protocol's major version.
pub const PROTOCOL_HEADER: &str = "x-mono-relay";

/// How many keys a relay holds unless [`RelayApi::max_keys`] says otherwise.
pub const DEFAULT_MAX_KEYS: usize = 256;

/// What `GET /relay/v1/info` names.
const PROTOCOL: &str = "relay/1";
/// The shortest admin secret, in characters.
const MIN_ADMIN_SECRET: usize = 32;

/// The relay's HTTP API, switched on with
/// [`ReceiverBuilder::relay_api`](crate::webhook::ReceiverBuilder::relay_api): programs
/// get relay keys over HTTP and call the relay with the same `X-Token` header as the
/// bank, so any monobank SDK talks to it unchanged. Serve it with
/// [`Relay::serve`](super::Relay::serve) (or, with the `axum` feature,
/// `Receiver::relay_api_router`) at the root of a host of its own: monobank SDKs drop a
/// base URL's path.
///
/// ```
/// use monobank_personal::Secret;
/// use monobank_personal::webhook::Receiver;
/// use monobank_personal::webhook::relay::RelayApi;
///
/// # fn run() -> monobank_personal::Result<()> {
/// let receiver = Receiver::builder()
///     .relay_any_account()
///     .relay_api(
///         RelayApi::new("https://relay.example/mono/hook")
///             .admin_secret(Secret::new("an operator secret of 32 characters or more"))
///             .state_file("/var/lib/relay/state.json"),
///     )
///     .build()?;
/// # let _ = receiver;
/// # Ok(())
/// # }
/// ```
///
/// `Debug` shows only the ingress URL's origin and whether the secrets and the state
/// file are set.
#[derive(Clone)]
pub struct RelayApi {
    ingress_url: String,
    admin_secret: Option<Secret>,
    account_check: Option<Client>,
    account_client_id: Option<ClientId>,
    state_file: Option<PathBuf>,
    trusted_proxies: Vec<String>,
    max_keys: usize,
    allow_private_targets: bool,
    max_targets: usize,
    failure_ttl: Duration,
    max_pull_bytes: usize,
}

impl fmt::Debug for RelayApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RelayApi")
            .field("ingress_url", &UrlOrigin(&self.ingress_url))
            .field("admin_secret", &self.admin_secret.is_some())
            .field("account_check", &self.account_check.is_some())
            .field("account_client_id", &self.account_client_id)
            .field("state_file", &self.state_file.is_some())
            .field("trusted_proxies", &self.trusted_proxies.len())
            .field("max_keys", &self.max_keys)
            .field("allow_private_targets", &self.allow_private_targets)
            .field("max_targets", &self.max_targets)
            .field("failure_ttl", &self.failure_ttl)
            .field("max_pull_bytes", &self.max_pull_bytes)
            .finish()
    }
}

impl RelayApi {
    /// The API of a relay whose ingress, the URL the bank posts events to (this
    /// receiver's webhook URL), is `ingress_url`. With nothing else set, only relay
    /// keys are accepted, keys are issued only in code
    /// ([`Relay::issue_key`](super::Relay::issue_key)), and they live in memory.
    ///
    /// The host and the port are written as for targets added over HTTP: an IP address in
    /// canonical form, a name in ASCII (an international one in its `xn--` form), a port
    /// without leading zeros; the receiver's `build` refuses any other. A local address,
    /// any port and plain `http` are allowed.
    pub fn new(ingress_url: impl Into<String>) -> Self {
        Self {
            ingress_url: ingress_url.into(),
            admin_secret: None,
            account_check: None,
            account_client_id: None,
            state_file: None,
            trusted_proxies: Vec::new(),
            max_keys: DEFAULT_MAX_KEYS,
            allow_private_targets: false,
            max_targets: DEFAULT_MAX_TARGETS,
            failure_ttl: DEFAULT_FAILURE_TTL,
            max_pull_bytes: DEFAULT_MAILBOX_BYTES,
        }
    }

    /// The operator's credential: everything over `/relay/v1` without the bank token.
    /// At least 32 characters and not in the form of a relay key, with only what this
    /// SDK's client sends as a token: visible ASCII, and no whitespace at either end (a
    /// line break from a file, say). The receiver's `build` refuses any other, which no
    /// request could match. The relay keeps only its SHA-256. An empty secret is no
    /// secret.
    ///
    /// The admin's targets in the state file belong to the admin, not to one value of
    /// the secret: a new value keeps them working, while options without the secret
    /// load them paused (held back) until it is set again.
    #[must_use]
    pub fn admin_secret(mut self, secret: Secret) -> Self {
        self.admin_secret = Some(secret);
        self
    }

    /// Accepts the account's own monobank token, checked with the bank (off by
    /// default). The relay calls `GET /personal/client-info` with the token it got,
    /// through `client`'s base URL and HTTP client (never with `client`'s own token),
    /// once, without retries, and accepts the token when the answer's `clientId` is the
    /// account's: [`account_client_id`](Self::account_client_id), or else the
    /// `clientId` of the receiver's [`Source::Bank`](super::Source::Bank) client.
    ///
    /// The token is never stored or logged. The answer is kept by the token's SHA-256:
    /// 10 minutes for a token accepted, 1 minute for one refused. A value that cannot be
    /// a monobank token (longer than 128 bytes, or with a byte outside
    /// `A-Z a-z 0-9 - _ . ~ + / =`) is refused without asking the bank, as one failed
    /// credential; the rule is shared with go-monobank-sdk. The relay asks the
    /// bank at most once per 5 s; a token the bank accepted in the last 24 hours
    /// (remembered in memory, at most 1024) does not wait for that, until the bank
    /// refuses it. Only the bank's 401 and its own 403 refuse a token: when the relay
    /// may not ask yet, or the bank gives another answer or none (also the HTML 403 of
    /// monobank's edge blocking the relay's IP), the request gets 503
    /// `BANK_UNAVAILABLE` with `Retry-After`, and the relay does not ask about that
    /// token again for as long as the bank's `Retry-After` says, from 5 s to 5 minutes.
    /// After the edge's block the relay asks about no token at all for that long, since
    /// every call from the blocked IP may lengthen the block: meanwhile every account
    /// token whose check would call the bank, one accepted earlier too, gets 503 at
    /// once; a kept answer still holds.
    ///
    /// A client that goes away while the bank is being asked does not end the call,
    /// which takes at most 5 s: its answer counts for the next checks as if the client
    /// had stayed.
    ///
    /// These calls skip `client`'s [rate limiter](crate::ClientBuilder::rate_limiter):
    /// the relay limits them itself, so they neither spend your app's budget nor wait in
    /// its queue.
    ///
    /// The once-per-5-s limit has a price, by design: a few addresses that each stay
    /// under the limit of failed credentials can keep taking that turn, so new account
    /// tokens get 503 meanwhile. Tokens accepted within a day, the admin secret and
    /// relay keys still work.
    #[must_use]
    pub fn account_token_check(mut self, client: Client) -> Self {
        self.account_check = Some(client);
        self
    }

    /// The `clientId` of the relay's own account, for
    /// [`account_token_check`](Self::account_token_check). Without it the relay reads
    /// the `clientId` of the [`Source::Bank`](super::Source::Bank) client at the first
    /// check. With both, the two must agree: while they differ, every account token
    /// gets 503 (and a `warn` event says why), because a relay must not accept the
    /// token of an account it does not serve.
    #[must_use]
    pub fn account_client_id(mut self, client_id: ClientId) -> Self {
        self.account_client_id = Some(client_id);
        self
    }

    /// Where keys are kept between restarts (a relative path is that of the working
    /// directory when the receiver is built): JSON with their SHA-256 (never the keys),
    /// replaced atomically (a temporary file, fsync, rename) with mode 0600. Without
    /// it, keys live in memory only.
    ///
    /// The receiver's `build` reads it, makes it 0600 if others may read or write it,
    /// removes the temporary files an interrupted write left next to it, and drops the
    /// keys that have expired by the system clock. Each write replaces the file by
    /// rename, so a symlink at this path becomes a regular file.
    ///
    /// **One process per file.** Each process saves its own copy, so with two at once the
    /// changes made in one are lost. The relay therefore holds the system's lock on a file
    /// next to it, `<state file>.lock`, from before it reads the state file until
    /// [`Relay::shutdown`](super::Relay::shutdown) returns, or, without `shutdown`, until
    /// the receiver's clones are dropped and what it had queued is done, waiting retries
    /// included: with a target that is down, longer than the 30 seconds below. Another
    /// relay on the same path, in another process or in this one, cannot start meanwhile:
    ///
    /// - [`build_async`](crate::webhook::ReceiverBuilder::build_async) waits for it up to
    ///   30 seconds, then returns
    ///   [`Error::StateFileInUse`](monobank_core::Error::StateFileInUse). Use it when a
    ///   restart may start the new process while the old one is still stopping, and give
    ///   the old one less than these 30 seconds to stop, `shutdown`'s `timeout` included;
    /// - [`build`](crate::webhook::ReceiverBuilder::build) returns that error at once.
    ///
    /// An update that stops the old process only once the new one is ready cannot work
    /// with a state file: stop the old one first (in Kubernetes, the `Recreate` strategy).
    /// `shutdown` releases the state file before the old process frees its port, so on the
    /// same machine a new one that waited may fail to bind it at first: try again until the
    /// old one has ended, usually within a few seconds.
    ///
    /// The lock ends with the process, even a killed one, so a `.lock` file left behind
    /// blocks nobody; it is created with mode 0600 and never deleted: do not delete it while
    /// a relay runs. The lock goes by the path: a symlink or a hard link to the state file is
    /// another file for it, so give every process the same path. Keep the state file on a
    /// local disk: locks on network file systems differ, and some have none. Where there are
    /// none, or the lock file may not be created (a read-only directory), the relay logs one
    /// `warn` and starts without the lock. A lock file that is there and cannot be opened or
    /// locked is an error, and so is a directory that does not exist.
    #[must_use]
    pub fn state_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.state_file = Some(path.into());
        self
    }

    /// The reverse proxies in front of the API, as addresses or networks
    /// (`"10.0.0.0/8"`, `"fd00::/8"`, `"192.0.2.1"`; an IPv4-mapped network such as
    /// `"::ffff:10.0.0.0/104"` is the IPv4 network `/n` of its `/96 + n`). An IPv6
    /// network that covers IPv4-mapped addresses (`::ffff:0:0/96`), such as `"::/0"` or
    /// a mapped network shorter than `/96`, is refused: write IPv4 proxies as IPv4
    /// networks. Only when a request comes from
    /// one of them is `X-Forwarded-For` read, for the client address the limit on
    /// failed credentials counts by: the right-most address in it that is not a trusted
    /// proxy. A hop may carry a port; a hop that is not an address (such as `unknown`)
    /// is counted per proxy that sent it. Without this option every client behind a
    /// proxy shares the proxy's counter.
    #[must_use]
    pub fn trusted_proxies<I>(mut self, proxies: I) -> Self
    where
        I: IntoIterator,
        I::Item: AsRef<str>,
    {
        self.trusted_proxies = proxies.into_iter().map(|p| p.as_ref().to_owned()).collect();
        self
    }

    /// How many keys the relay holds at most: [`DEFAULT_MAX_KEYS`] (256) unless set.
    #[must_use]
    pub fn max_keys(mut self, max_keys: usize) -> Self {
        self.max_keys = max_keys;
        self
    }

    /// Lets the account and the admin register targets at addresses that are not
    /// globally reachable (off by default). Relay keys never may, nor
    /// [`adopt_existing`](super::Relay::adopt_existing).
    #[must_use]
    pub fn allow_private_targets(mut self, allow: bool) -> Self {
        self.allow_private_targets = allow;
        self
    }

    /// How many targets the relay holds at most, the static ones included:
    /// [`DEFAULT_MAX_TARGETS`] (256) unless set. Of more in the state file, the last
    /// are paused.
    #[must_use]
    pub fn max_targets(mut self, max_targets: usize) -> Self {
        self.max_targets = max_targets;
        self
    }

    /// How long a target registered over HTTP, or adopted, may keep failing. It is
    /// removed once no attempt has succeeded for longer than this since the first failed
    /// one, and at least three different events were given up for it in that time (all
    /// three attempts failed, or the answer was one that is not tried again). So a target
    /// that gets few events is not removed for one or two of them.
    ///
    /// A success, the end of a pause and a new check of its URL start both the time and
    /// the count again. After a restart the time goes on (with a
    /// [`state_file`](Self::state_file)) and the count starts again.
    ///
    /// [`DEFAULT_FAILURE_TTL`] (24 hours) unless set. Static targets are never removed.
    #[must_use]
    pub fn failure_ttl(mut self, ttl: Duration) -> Self {
        self.failure_ttl = ttl;
        self
    }

    /// How many bytes of event bodies the mailboxes of devices that pull
    /// (`GET /relay/v1/events/next`) hold together, each body counted once however many
    /// mailboxes hold it; past that the mailbox holding the most loses its oldest
    /// events first. 64 MiB unless set; the receiver's `build` refuses a value below
    /// its [`max_body_bytes`](crate::webhook::ReceiverBuilder::max_body_bytes) (1 MiB
    /// by default), since a cap smaller than one event drops events of that size as
    /// they come. The count is bounded too: 1024 events per key.
    #[must_use]
    pub fn max_pull_bytes(mut self, bytes: usize) -> Self {
        self.max_pull_bytes = bytes;
        self
    }

    /// The byte cap of the mailboxes, which the receiver compares with its body limit.
    pub(crate) fn pull_bytes(&self) -> usize {
        self.max_pull_bytes
    }

    #[cfg(test)]
    fn build_with(self, owner: Option<Arc<OwnerAccounts>>, clock: Clock) -> Result<Api> {
        self.build_full(owner, &[], clock)
    }

    #[cfg(test)]
    fn build_full(
        self,
        owner: Option<Arc<OwnerAccounts>>,
        statics: &[Registration],
        clock: Clock,
    ) -> Result<Api> {
        let mut checked = self.check(owner, statics.len())?;
        checked.clock = clock;
        let lock = checked.take_state_file()?;
        checked.finish(statics, lock)
    }

    /// Checks the options, `statics` the number of static targets. Touches no file: the
    /// state file is another relay's until its lock is held.
    pub(crate) fn check(
        self,
        owner: Option<Arc<OwnerAccounts>>,
        statics: usize,
    ) -> Result<CheckedApi> {
        check_ingress_url(&self.ingress_url)
            .map_err(|rule| invalid(format!("relay_api: the ingress URL: {rule}")))?;
        ensure_url_as_written(&self.ingress_url, "relay_api: the ingress URL")?;
        TargetUrl::parse(&self.ingress_url, true)
            .map_err(|_| invalid("relay_api: the ingress URL must be an http or https URL"))?;
        if self.max_keys == 0 {
            return Err(invalid("relay_api: max_keys must be at least 1"));
        }
        if self.max_targets == 0 {
            return Err(invalid("relay_api: max_targets must be at least 1"));
        }
        if statics > self.max_targets {
            return Err(invalid(
                "relay_api: max_targets is less than the static relay targets",
            ));
        }
        if self.failure_ttl.is_zero() {
            return Err(invalid("relay_api: failure_ttl must be more than zero"));
        }
        if self.max_pull_bytes == 0 {
            return Err(invalid("relay_api: max_pull_bytes must be at least 1"));
        }
        let admin = match self.admin_secret {
            Some(secret) if !secret.is_empty() => {
                let value = secret.expose_secret();
                if value.chars().count() < MIN_ADMIN_SECRET {
                    return Err(invalid(
                        "relay_api: the admin secret is shorter than 32 characters",
                    ));
                }
                if parse_key(value.as_bytes()).is_some() {
                    return Err(invalid(
                        "relay_api: the admin secret has the form of a relay key",
                    ));
                }
                // What `TokenAuth` refuses to send, so it could never arrive.
                if value.trim().len() != value.len() {
                    return Err(invalid(
                        "relay_api: the admin secret has whitespace at its start or end (a \
                         line break from a file, say): remove it",
                    ));
                }
                // By the bytes, not by `HeaderValue::from_str`: which values that takes
                // depends on the version of `http`. A space or a tab inside is sent.
                let sent = |b: u8| b == b'\t' || (b' '..=b'~').contains(&b);
                if !value.bytes().all(sent) {
                    return Err(invalid(
                        "relay_api: the admin secret has characters other than visible \
                         ASCII, which no client sends as X-Token",
                    ));
                }
                Some(sha256(value.as_bytes()))
            }
            _ => None,
        };
        let check = match self.account_check {
            Some(client) => {
                if self.account_client_id.is_none() && owner.is_none() {
                    return Err(invalid(
                        "relay_api: account_token_check needs the account's clientId: \
                         account_client_id, or a Source::Bank client to read it with",
                    ));
                }
                Some(Arc::new(AccountCheck::new(
                    &client,
                    self.account_client_id,
                    owner,
                )))
            }
            None => None,
        };
        let mut proxies = Vec::with_capacity(self.trusted_proxies.len());
        for (n, proxy) in self.trusted_proxies.iter().enumerate() {
            proxies.push(
                IpNet::parse(proxy)
                    .map_err(|why| invalid(format!("relay_api: trusted proxy {n} {why}")))?,
            );
        }
        let rules = TargetRules {
            ingress: self.ingress_url,
            allow_private: self.allow_private_targets,
            max_targets: self.max_targets,
            failure_ttl: self.failure_ttl,
            max_pull_bytes: self.max_pull_bytes,
            has_admin: admin.is_some(),
            has_check: check.is_some(),
        };
        // Once, so that a change of the working directory does not part the file from its
        // lock.
        let state_file = self
            .state_file
            .map(std::path::absolute)
            .transpose()
            .map_err(|error| {
                invalid(format!(
                    "relay_api: the state file: its path cannot be made absolute: {}",
                    error.kind()
                ))
            })?;
        Ok(CheckedApi {
            admin,
            check,
            proxies,
            strict: Sender::checked(false)?,
            privileged: Sender::checked(self.allow_private_targets)?,
            state_file,
            max_keys: self.max_keys,
            clock: system_clock(),
            rules,
        })
    }
}

/// A [`RelayApi`] whose options are right: what is left is its state file.
pub(crate) struct CheckedApi {
    admin: Option<Digest>,
    check: Option<Arc<AccountCheck>>,
    proxies: Vec<IpNet>,
    strict: Sender,
    privileged: Sender,
    state_file: Option<PathBuf>,
    max_keys: usize,
    clock: Clock,
    rules: TargetRules,
}

impl CheckedApi {
    pub(crate) fn state_file(&self) -> Option<&Path> {
        self.state_file.as_deref()
    }

    /// Takes the state file's lock if it is free; `None` without a state file.
    pub(crate) fn take_state_file(&self) -> Result<Option<StateLock>> {
        Ok(self.state_file().map(lock::take).transpose()?)
    }

    /// Takes the lock of the state file at `path`, waiting for the relay that has it.
    pub(crate) async fn wait_for(path: &Path, patience: Patience) -> Result<StateLock> {
        Ok(lock::wait(path, patience).await?)
    }

    /// Reads the state file, whose lock is `lock`; `statics` are the static targets,
    /// which the API lists, and may pause or remove until the process ends.
    pub(crate) fn finish(self, statics: &[Registration], lock: Option<StateLock>) -> Result<Api> {
        let (keys, stored) = match &self.state_file {
            Some(path) => state::load(path, (self.clock)())
                .map_err(|why| invalid(format!("relay_api: the state file: {}", why.0)))?,
            None => (std::collections::HashMap::new(), Vec::new()),
        };
        let store = Arc::new(KeyStore::new(
            keys,
            self.state_file,
            lock,
            self.max_keys,
            self.clock,
            self.rules,
        ));
        let api = Api {
            admin: self.admin,
            check: self.check,
            proxies: self.proxies,
            failures: Arc::new(Mutex::new(FailureLimiter::default())),
            keys: store,
            no_address_reported: AtomicBool::new(false),
            strict: self.strict,
            privileged: self.privileged,
            checks: Arc::new(Mutex::new(CheckLimiter::default())),
            adopting: tokio::sync::Mutex::new(()),
        };
        api.keys
            .restore(statics, stored, |owner| api.sender_for(owner))
            .map_err(|why| invalid(format!("relay_api: the state file: {why}")))?;
        Ok(api)
    }
}

impl From<LockError> for Error {
    fn from(error: LockError) -> Self {
        match error {
            LockError::InUse => Self::StateFileInUse,
            LockError::Failed(why) => {
                invalid(format!("relay_api: the state file's lock file: {}", why.0))
            }
        }
    }
}

fn invalid(message: impl Into<Cow<'static, str>>) -> Error {
    Error::InvalidRequest(InvalidRequest::new(message))
}

/// The state of the HTTP API.
pub(crate) struct Api {
    admin: Option<Digest>,
    check: Option<Arc<AccountCheck>>,
    proxies: Vec<IpNet>,
    /// Shared with the account check's bank calls, which end their attempt themselves.
    failures: Arc<Mutex<FailureLimiter>>,
    keys: Arc<KeyStore>,
    /// Set once a request without the client's address has been reported.
    no_address_reported: AtomicBool,
    /// The client of the targets of keys and adopted ones, and that of the targets of
    /// the account and the admin, which may have private addresses with
    /// `allow_private_targets`. They share no connections.
    strict: Sender,
    privileged: Sender,
    /// The limits on validation `GET`s.
    checks: Arc<Mutex<CheckLimiter>>,
    /// One `adopt_existing` at a time: the bank has one webhook.
    adopting: tokio::sync::Mutex<()>,
}

impl Api {
    pub(crate) fn registry(&self) -> Registry {
        Arc::clone(&self.keys)
    }

    pub(crate) fn registrations(&self, live: bool) -> Vec<Registration> {
        self.keys.registrations(live)
    }

    /// See [`KeyStore::with_wanted`](keys::KeyStore::with_wanted).
    pub(crate) fn with_wanted<T>(
        &self,
        raw: &RawEvent<'_>,
        then: impl FnOnce(Vec<&Arc<Target>>, &Mailboxes, &[KeyId]) -> T,
    ) -> T {
        self.keys.with_wanted(raw, then)
    }

    pub(crate) fn stop_changes(&self) {
        self.keys.stop_changes();
        let lost = self.keys.mailboxes().stop();
        if lost > 0 {
            tracing::warn!(
                lost,
                "monobank relay: events waiting in the mailboxes of devices that pull were \
                 lost at shutdown"
            );
        }
    }

    pub(crate) async fn close(&self) {
        self.keys.close().await;
    }
}

impl fmt::Debug for Api {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Api")
            .field("admin_secret", &self.admin.is_some())
            .field("account_check", &self.check)
            .field("trusted_proxies", &self.proxies.len())
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

/// An answer other than 2xx: the bank's `{"errCode", "errText"}`.
#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    code: &'static str,
    text: Cow<'static, str>,
    retry_after: Option<Duration>,
    /// `Allow`, for 405.
    allow: Option<&'static str>,
}

impl Refusal {
    fn new(status: StatusCode, code: &'static str, text: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status,
            code,
            text: text.into(),
            retry_after: None,
            allow: None,
        }
    }

    fn no_endpoint() -> Self {
        Self::new(StatusCode::NOT_FOUND, "NOT_FOUND", "no such endpoint")
    }

    fn bad_request(text: impl Into<Cow<'static, str>>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "BAD_REQUEST", text)
    }

    fn forbidden() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "the credential is not accepted",
        )
    }

    fn not_allowed() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "FORBIDDEN",
            "the credential may not do this",
        )
    }

    fn waiting(mut self, wait: Duration) -> Self {
        self.retry_after = Some(wait);
        self
    }
}

/// `GET /relay/v1/events/next`'s query for the fuzz targets: the cursor (as it writes
/// back) and the wait, or the text of the refusal.
#[cfg(fuzzing)]
pub(crate) fn fuzz_read_pull_query(
    query: Option<&str>,
) -> std::result::Result<(Option<String>, u64), String> {
    pull::read_pull_query(query)
        .map(|query| (query.after.map(|cursor| cursor.to_string()), query.wait))
        .map_err(|refusal| refusal.text.into_owned())
}

/// The relay's request-body readers for the fuzz targets (`fuzz/`, plans/fuzz.md): for
/// each reader (`POST`/`PATCH /relay/v1/keys`, then the target bodies of
/// `POST /personal/webhook`, `POST /relay/v1/targets` and `PATCH /relay/v1/targets/<id>`),
/// the text a refusal of `body` would carry, or `None` if the body is taken.
#[cfg(fuzzing)]
pub(crate) fn fuzz_read_bodies(body: &[u8]) -> [Option<String>; 4] {
    fn text(error: BodyError) -> String {
        match error {
            BodyError::Request(text) => text.into_owned(),
            BodyError::Filter(error) => error.to_string(),
        }
    }
    [
        read_key_fields(body).err().map(text),
        body::read_target_fields(body, &["webHookUrl", "filter"])
            .err()
            .map(text),
        body::read_target_fields(body, &["url", "filter"])
            .err()
            .map(text),
        body::read_target_fields(body, &["filter", "paused"])
            .err()
            .map(text),
    ]
}

impl From<BodyError> for Refusal {
    fn from(error: BodyError) -> Self {
        match error {
            BodyError::Request(text) => Self::bad_request(text),
            BodyError::Filter(error) => {
                Self::new(StatusCode::BAD_REQUEST, "BAD_FILTER", error.to_string())
            }
        }
    }
}

impl From<KeyError> for Refusal {
    fn from(error: KeyError) -> Self {
        match error {
            KeyError::Invalid(text) => Self::bad_request(text),
            KeyError::Scope(error) => {
                Self::new(StatusCode::BAD_REQUEST, "BAD_FILTER", error.to_string())
            }
            KeyError::NotFound => Self::new(StatusCode::NOT_FOUND, "NOT_FOUND", "no such key"),
            KeyError::TooManyKeys => Self::new(
                StatusCode::CONFLICT,
                "TOO_MANY_KEYS",
                "the relay holds as many keys as it may",
            ),
            KeyError::ShuttingDown => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "SHUTTING_DOWN",
                "the relay is stopping",
            ),
            error @ (KeyError::NoApi | KeyError::State(_)) => {
                let cause = std::error::Error::source(&error).map(ToString::to_string);
                tracing::warn!(
                    error = cause.as_deref().unwrap_or("none"),
                    "monobank relay: a key change could not be saved in the state file; \
                     it was undone"
                );
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "the change could not be saved",
                )
            }
        }
    }
}

/// What an answer of the API is.
enum Answer {
    Json(Vec<u8>),
    /// A pulled event: the bank's body and signature, and its cursor.
    Event {
        body: Vec<u8>,
        x_sign: HeaderValue,
        x_key_id: Option<HeaderValue>,
        cursor: String,
    },
    /// No event within the pull's wait, with the cursor for the next one.
    NoEvent(String),
    /// `200` with no body, as the bank answers `POST /personal/webhook`.
    Empty,
    NoContent,
    Refused(Refusal),
}

// No body and no signature in `Debug`: a pulled event is the account's personal data.
impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json(body) => f.debug_tuple("Json").field(&body.len()).finish(),
            Self::Event { cursor, .. } => f
                .debug_struct("Event")
                .field("cursor", cursor)
                .finish_non_exhaustive(),
            Self::NoEvent(cursor) => f.debug_tuple("NoEvent").field(cursor).finish(),
            Self::Empty => f.write_str("Empty"),
            Self::NoContent => f.write_str("NoContent"),
            Self::Refused(refusal) => f.debug_tuple("Refused").field(refusal).finish(),
        }
    }
}

impl Answer {
    fn json(value: &impl Serialize) -> Self {
        match serde_json::to_vec(value) {
            Ok(body) => Self::Json(body),
            Err(_) => Self::Refused(Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "the answer could not be written",
            )),
        }
    }

    fn into_response(self) -> Response<Bytes> {
        let mut extra: Vec<(HeaderName, HeaderValue)> = Vec::new();
        let (status, body, refusal) = match self {
            Self::Event {
                body,
                x_sign,
                x_key_id,
                cursor,
            } => {
                extra.push((HeaderName::from_static("x-sign"), x_sign));
                if let Some(x_key_id) = x_key_id {
                    extra.push((HeaderName::from_static("x-key-id"), x_key_id));
                }
                if let Ok(cursor) = HeaderValue::from_str(&cursor) {
                    extra.push((HeaderName::from_static(CURSOR_HEADER), cursor));
                }
                (StatusCode::OK, Some(body), None)
            }
            Self::NoEvent(cursor) => {
                if let Ok(cursor) = HeaderValue::from_str(&cursor) {
                    extra.push((HeaderName::from_static(CURSOR_HEADER), cursor));
                }
                (StatusCode::NO_CONTENT, None, None)
            }
            Self::Json(body) => (StatusCode::OK, Some(body), None),
            Self::Empty => (StatusCode::OK, None, None),
            Self::NoContent => (StatusCode::NO_CONTENT, None, None),
            Self::Refused(refusal) => {
                #[derive(Serialize)]
                #[serde(rename_all = "camelCase")]
                struct ErrorBody<'a> {
                    err_code: &'a str,
                    err_text: &'a str,
                }
                let body = serde_json::to_vec(&ErrorBody {
                    err_code: refusal.code,
                    err_text: &refusal.text,
                })
                .unwrap_or_default();
                (refusal.status, Some(body), Some(refusal))
            }
        };
        let has_body = body.is_some();
        let mut response = Response::new(Bytes::from(body.unwrap_or_default()));
        *response.status_mut() = status;
        let headers = response.headers_mut();
        headers.insert(PROTOCOL_HEADER, HeaderValue::from_static("1"));
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if has_body {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        for (name, value) in extra {
            headers.insert(name, value);
        }
        if let Some(refusal) = refusal {
            if let Some(wait) = refusal.retry_after {
                let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
                headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds.max(1)));
            }
            if let Some(allow) = refusal.allow {
                headers.insert(header::ALLOW, HeaderValue::from_static(allow));
            }
        }
        response
    }
}

/// The endpoints of the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Route<'a> {
    Info,
    Whoami,
    Webhook,
    ClientInfo,
    Keys,
    /// `/relay/v1/keys/<id>`, with any id that is not empty and has no `/`.
    Key(&'a str),
    Targets,
    /// `/relay/v1/targets/<id>`, with any id that is not empty and has no `/`.
    Target(&'a str),
    /// `/relay/v1/events/next`.
    Events,
}

impl Route<'_> {
    fn read(path: &str) -> Option<Route<'_>> {
        let id = |prefix: &str| {
            path.strip_prefix(prefix)
                .filter(|id| !id.is_empty() && !id.contains('/'))
        };
        match path {
            "/relay/v1/info" => Some(Route::Info),
            "/relay/v1/whoami" => Some(Route::Whoami),
            PATH_WEBHOOK => Some(Route::Webhook),
            PATH_CLIENT_INFO => Some(Route::ClientInfo),
            "/relay/v1/keys" => Some(Route::Keys),
            PATH_TARGETS => Some(Route::Targets),
            PATH_EVENTS => Some(Route::Events),
            _ => id("/relay/v1/keys/")
                .map(Route::Key)
                .or_else(|| id("/relay/v1/targets/").map(Route::Target)),
        }
    }

    /// The methods it takes, as `Allow` lists them.
    fn allow(self) -> &'static str {
        match self {
            Self::Info | Self::Whoami | Self::ClientInfo | Self::Events => "GET",
            Self::Webhook => "POST",
            Self::Keys | Self::Targets => "GET, POST",
            Self::Key(_) | Self::Target(_) => "PATCH, DELETE",
        }
    }

    /// Whether only the account and the admin may call it: keys, and targets that take
    /// no slot. Any credential may read about itself and manage its own targets.
    fn manages(self, method: &Method) -> bool {
        match self {
            Self::Keys | Self::Key(_) => true,
            Self::Targets => *method == Method::POST,
            _ => false,
        }
    }

    /// Whether the answer depends on the request's body; any other body is not read.
    fn reads_body(self, method: &Method) -> bool {
        match self {
            Self::Webhook => true,
            Self::Targets | Self::Keys => *method == Method::POST,
            Self::Target(_) | Self::Key(_) => *method == Method::PATCH,
            Self::Info | Self::Whoami | Self::ClientInfo | Self::Events => false,
        }
    }

    fn takes(self, method: &Method) -> bool {
        self.allow().split(", ").any(|m| m == method.as_str())
    }
}

/// The path of a request target, without the query, percent-decoded as an HTTP server
/// decodes it; `None` for a `%` not followed by two hex digits.
fn decode_path(path_and_query: &str) -> Option<String> {
    let raw = path_and_query
        .split_once('?')
        .map_or(path_and_query, |(path, _)| path);
    if !raw.contains('%') {
        return Some(raw.to_owned());
    }
    let mut out = Vec::with_capacity(raw.len());
    let mut bytes = raw.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let pair = [bytes.next()?, bytes.next()?];
            if !pair.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let text = std::str::from_utf8(&pair).ok()?;
            out.push(u8::from_str_radix(text, 16).ok()?);
        } else {
            out.push(byte);
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// The answer of `GET /relay/v1/whoami`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WhoamiAnswer<'a> {
    kind: &'static str,
    id: &'a str,
    name: &'a str,
    scope: &'a Filter,
    /// `null` for the admin, who has no limit.
    max_targets: Option<u32>,
    expires_at: Option<i64>,
}

/// A key in the answers of `GET` and `PATCH /relay/v1/keys`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KeyAnswer<'a> {
    id: &'a str,
    name: &'a str,
    scope: &'a Filter,
    max_targets: u32,
    expires_at: Option<i64>,
    created_at: i64,
    last_used_at: Option<i64>,
}

impl<'a> From<&'a KeyInfo> for KeyAnswer<'a> {
    fn from(key: &'a KeyInfo) -> Self {
        Self {
            id: key.id.as_str(),
            name: &key.name,
            scope: &key.scope,
            max_targets: key.max_targets,
            expires_at: key.expires_at.map(jiff::Timestamp::as_second),
            created_at: key.created_at.as_second(),
            last_used_at: key.last_used_at.map(jiff::Timestamp::as_second),
        }
    }
}

fn whoami(credential: &Credential) -> Answer {
    let everything = Filter::default();
    let answer = match credential {
        Credential::Key(key) => WhoamiAnswer {
            kind: "key",
            id: key.id.as_str(),
            name: &key.name,
            scope: &key.scope,
            max_targets: Some(key.max_targets),
            expires_at: key.expires_at.map(jiff::Timestamp::as_second),
        },
        // The account token has one slot, shared by every program using it.
        Credential::Account(_) => WhoamiAnswer {
            kind: "account",
            id: "account",
            name: "account",
            scope: &everything,
            max_targets: Some(1),
            expires_at: None,
        },
        Credential::Admin => WhoamiAnswer {
            kind: "admin",
            id: "admin",
            name: "admin",
            scope: &everything,
            max_targets: None,
            expires_at: None,
        },
    };
    Answer::json(&answer)
}

impl Api {
    /// Answers one request to a path that is not `/bank/*`. `read_body` is called only
    /// once the route, the method and the credential are accepted, and only when the
    /// answer needs the body; its `None` is a body that did not arrive whole.
    async fn answer<B: AsRef<[u8]>, Fut: Future<Output = Option<B>>>(
        &self,
        method: &Method,
        path: &str,
        query: Option<&str>,
        headers: &HeaderMap,
        read_body: impl FnOnce() -> Fut,
        peer: Option<IpAddr>,
    ) -> Answer {
        let Some(route) = Route::read(path) else {
            return Answer::Refused(Refusal::no_endpoint());
        };
        // Before the credential is looked at.
        if !route.takes(method) {
            let mut refusal = Refusal::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "METHOD_NOT_ALLOWED",
                "the endpoint does not take this method",
            );
            refusal.allow = Some(route.allow());
            return Answer::Refused(refusal);
        }
        if route == Route::Info {
            return Answer::json(
                &serde_json::json!({ "protocol": PROTOCOL, "features": ["pull"] }),
            );
        }
        // The account's client-info is the bank's, read with its token.
        let profile = route == Route::ClientInfo;
        let credential = match self.authenticate(headers, peer, profile).await {
            Ok(credential) => credential,
            Err(refusal) => return Answer::Refused(refusal),
        };
        if route.manages(method) && !credential.manages() {
            return Answer::Refused(Refusal::not_allowed());
        }
        // The body is read only now: its error texts, which may quote a field's name,
        // go only to a credential that is accepted. A key revoked while it arrives is
        // refused by the change itself, which looks at the key again.
        let body = if route.reads_body(method) {
            let Some(body) = read_body().await else {
                return Answer::Refused(Refusal::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "BAD_REQUEST",
                    "the body did not arrive whole",
                ));
            };
            Some(body)
        } else {
            None
        };
        let body = body.as_ref().map(AsRef::as_ref).unwrap_or_default();
        let done = match (route, method) {
            (Route::Whoami | Route::Info, _) => return whoami(&credential),
            (Route::Webhook, _) => return self.set_webhook(&credential, body).await,
            (Route::ClientInfo, _) => return self.client_info(&credential),
            (Route::Events, _) => return self.pull(&credential, query).await,
            (Route::Targets, &Method::GET) => return self.list_targets(&credential),
            (Route::Targets, _) => return self.post_target(&credential, body).await,
            (Route::Target(id), &Method::PATCH) => {
                return self.patch_target(&credential, id, body).await;
            }
            (Route::Target(id), _) => return self.delete_target(&credential, id).await,
            (Route::Keys, &Method::GET) => {
                let keys = self.keys.list();
                let keys: Vec<KeyAnswer<'_>> = keys.iter().map(KeyAnswer::from).collect();
                return Answer::json(&serde_json::json!({ "keys": keys }));
            }
            (Route::Keys, _) => match read_key_fields(body) {
                Ok(fields) => self.keys.issue(fields).await.map(|issued| {
                    #[derive(Serialize)]
                    struct Issued<'a> {
                        id: &'a str,
                        key: &'a str,
                    }
                    Answer::json(&Issued {
                        id: issued.info.id.as_str(),
                        key: issued.key.expose_secret(),
                    })
                }),
                Err(error) => return Answer::Refused(error.into()),
            },
            (Route::Key(id), &Method::PATCH) => match read_key_fields(body) {
                Ok(fields) => match KeyId::parse(id) {
                    Some(id) => self
                        .keys
                        .update(id, fields)
                        .await
                        .map(|key| Answer::json(&KeyAnswer::from(&key))),
                    None => Err(KeyError::NotFound),
                },
                Err(error) => return Answer::Refused(error.into()),
            },
            (Route::Key(id), _) => match KeyId::parse(id) {
                Some(id) => self.keys.revoke(id).await.map(|()| Answer::NoContent),
                None => Err(KeyError::NotFound),
            },
        };
        done.unwrap_or_else(|error| Answer::Refused(error.into()))
    }

    /// Recognizes the `X-Token` of a request, in the order of `relay/1`: a relay key,
    /// the admin secret, the account's token. A credential not accepted counts toward
    /// the client address's limit. An address over it still gets in with a valid relay
    /// key, checked in memory as always, so a program does not lose its relay because
    /// others share its address; anything else from it gets 429 before it is looked at,
    /// without a bank call and without counting.
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        peer: Option<IpAddr>,
        profile: bool,
    ) -> std::result::Result<Credential, Refusal> {
        let values: Vec<&HeaderValue> = headers.get_all("x-token").iter().collect();
        match values.as_slice() {
            [] => return Err(unauthorized()),
            [only] if only.is_empty() => return Err(unauthorized()),
            _ => {}
        }
        // Relaxed: the flag publishes nothing else, and `swap` is atomic, so exactly one
        // request sees `false` and logs.
        if peer.is_none() && !self.no_address_reported.swap(true, Ordering::Relaxed) {
            // Once: it is a setup mistake, not something a client does.
            tracing::warn!(
                "monobank relay: a request to the relay API came without the client's \
                 address, so all such requests share one counter of failed credentials \
                 and a few wrong tokens lock out the admin and the account too; serve \
                 `relay_api_router` with `into_make_service_with_connect_info`, or pass the \
                 peer to `Relay::serve`"
            );
        }
        let client = client_key(client_addr(peer, headers, &self.proxies));
        let attempt = match Attempt::begin(&self.failures, client, Instant::now()) {
            Ok(attempt) => attempt,
            Err(wait) => {
                if let [only] = values.as_slice()
                    && let Some(id) = parse_key(only.as_bytes())
                    && let Some(key) = self.keys.check(&id, only.as_bytes(), self.keys.now())
                {
                    return Ok(Credential::Key(Box::new(key)));
                }
                return Err(Refusal::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "RATE_LIMITED",
                    "too many failed credentials; try again later",
                )
                .waiting(wait));
            }
        };
        // The account check's bank call takes the attempt and ends it itself.
        let mut attempt = Some(attempt);
        let recognized = self.recognize(&values, &mut attempt, profile).await;
        if let Some(attempt) = attempt {
            let failed = recognized
                .as_ref()
                .is_err_and(|refusal| refusal.code == "FORBIDDEN");
            attempt.finish(failed);
        }
        recognized
    }

    async fn recognize(
        &self,
        values: &[&HeaderValue],
        attempt: &mut Option<Attempt>,
        profile: bool,
    ) -> std::result::Result<Credential, Refusal> {
        let [value] = values else {
            return Err(Refusal::forbidden());
        };
        let bytes = value.as_bytes();
        if let Some(id) = parse_key(bytes) {
            return self
                .keys
                .check(&id, bytes, self.keys.now())
                .map(|key| Credential::Key(Box::new(key)))
                .ok_or_else(Refusal::forbidden);
        }
        // Digests of equal length: the comparison tells nothing about the secret's
        // length either.
        if let Some(admin) = &self.admin
            && digests_equal(&sha256(bytes), admin)
        {
            return Ok(Credential::Admin);
        }
        if let Some(check) = &self.check {
            // A value that cannot be a monobank token is refused without asking the bank.
            if !can_be_token(bytes) {
                return Err(Refusal::forbidden());
            }
            match check.check(value, attempt, profile).await {
                (Outcome::Accepted, _, found) => return Ok(Credential::Account(found)),
                (Outcome::Unavailable, wait, _) => {
                    return Err(Refusal::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "BANK_UNAVAILABLE",
                        "the bank could not check the token now; try again later",
                    )
                    .waiting(wait));
                }
                (Outcome::Refused, ..) => {}
            }
        }
        Err(Refusal::forbidden())
    }
}

fn unauthorized() -> Refusal {
    Refusal::new(
        StatusCode::UNAUTHORIZED,
        "UNAUTHORIZED",
        "X-Token is missing",
    )
}

/// Answers a request to the API: what [`Relay::serve`] does. For `read_body` see
/// [`Api::answer`].
async fn serve<B: AsRef<[u8]>, Fut: Future<Output = Option<B>>>(
    api: Option<&Api>,
    stopping: bool,
    method: &Method,
    path_and_query: &str,
    headers: &HeaderMap,
    read_body: impl FnOnce() -> Fut,
    peer: Option<IpAddr>,
) -> Answer {
    let Some(path) = decode_path(path_and_query) else {
        return Answer::Refused(Refusal::bad_request("the path has a malformed escape"));
    };
    // A relay never serves the bank's key: targets fetch it from the bank.
    if path == "/bank" || path.starts_with("/bank/") {
        return Answer::Refused(Refusal::no_endpoint());
    }
    let Some(api) = api else {
        return Answer::Refused(Refusal::no_endpoint());
    };
    if stopping {
        return Answer::Refused(Refusal::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "SHUTTING_DOWN",
            "the relay is stopping",
        ));
    }
    let query = path_and_query.split_once('?').map(|(_, query)| query);
    api.answer(method, &path, query, headers, read_body, peer)
        .await
}

impl Relay {
    /// [`serve`](Self::serve) for the ready routes, whose body has not arrived yet:
    /// `read_body` reads it, once the route and the credential are accepted (see
    /// [`Api::answer`]). `None`, a body that is too slow or breaks, is answered 408.
    #[cfg(any(feature = "axum", feature = "actix-web"))]
    pub(crate) async fn serve_reading<B: AsRef<[u8]>, Fut: Future<Output = Option<B>>>(
        &self,
        method: &Method,
        path_and_query: &str,
        headers: &HeaderMap,
        read_body: impl FnOnce() -> Fut,
        client_addr: Option<IpAddr>,
    ) -> Response<Bytes> {
        serve(
            self.api.as_ref(),
            self.is_shutting_down(),
            method,
            path_and_query,
            headers,
            read_body,
            client_addr,
        )
        .await
        .into_response()
    }

    /// Answers a request to the relay's HTTP API (protocol `relay/1`), for any HTTP
    /// server: `method`, the request target's path and query (`/relay/v1/keys?x=1`),
    /// its headers and whole body, and the client's address (the direct peer; `None` when
    /// your server does not know it, then all such requests share one counter of failed
    /// credentials). The answer always carries `X-Mono-Relay: 1` and
    /// `Cache-Control: no-store`.
    ///
    /// Check the size limit while you read the body, not after: a body over 64 KiB is
    /// `400 BAD_REQUEST`, so no more than 64 KiB and one byte of it is ever needed.
    ///
    /// Serve it at the root of the API host (monobank SDKs drop a base URL's path); it
    /// may be the ingress's host, with the webhook on its own path. Without
    /// [`relay_api`](crate::webhook::ReceiverBuilder::relay_api) every path is 404;
    /// any `/bank/*` path always is (a relay never serves the bank's key); after
    /// [`shutdown`](Self::shutdown) every other path is 503 `SHUTTING_DOWN`. The
    /// endpoints and their answers are in [the relay's docs](super#http-api).
    ///
    /// ```no_run
    /// use monobank_personal::webhook::{HeaderMap, Receiver};
    /// use monobank_personal::webhook::relay::RelayApi;
    ///
    /// # async fn run() -> monobank_personal::Result<()> {
    /// let receiver = Receiver::builder()
    ///     .relay_any_account()
    ///     .relay_api(RelayApi::new("https://relay.example/mono/hook"))
    ///     .build()?;
    /// // In your server, for every request to the API host:
    /// let answer = receiver
    ///     .relay()
    ///     .serve(http::Method::GET, "/relay/v1/info", &HeaderMap::new(), b"", None)
    ///     .await;
    /// assert_eq!(answer.status(), 200);
    /// # Ok(())
    /// # }
    /// ```
    // The relay's own paths, not calls to the bank: without the leading `/`, so the
    // site's map of the bank's endpoints leaves them out.
    #[doc(alias = "relay/v1/info")]
    #[doc(alias = "relay/v1/whoami")]
    #[doc(alias = "relay/v1/targets")]
    #[doc(alias = "relay/v1/targets/{id}")]
    #[doc(alias = "relay/v1/events/next")]
    pub async fn serve(
        &self,
        method: Method,
        path_and_query: &str,
        headers: &HeaderMap,
        body: &[u8],
        client_addr: Option<IpAddr>,
    ) -> Response<Bytes> {
        serve(
            self.api.as_ref(),
            self.is_shutting_down(),
            &method,
            path_and_query,
            headers,
            || std::future::ready(Some(body)),
            client_addr,
        )
        .await
        .into_response()
    }

    fn api(&self) -> std::result::Result<&Api, KeyError> {
        self.api.as_ref().ok_or(KeyError::NoApi)
    }

    /// Issues a relay key and saves it in the [state file](RelayApi::state_file) when
    /// there is one. The key in the result is shown only here. `POST /relay/v1/keys`
    /// does the same over HTTP.
    ///
    /// ```no_run
    /// use monobank_personal::webhook::Receiver;
    /// use monobank_personal::webhook::relay::{Direction, Filter, KeyRequest, RelayApi};
    ///
    /// # async fn run() -> Result<(), Box<dyn std::error::Error>> {
    /// let receiver = Receiver::builder()
    ///     .relay_any_account()
    ///     .relay_api(RelayApi::new("https://relay.example/mono/hook"))
    ///     .build()?;
    /// let request = KeyRequest::new("family bot")
    ///     .scope(Filter::default().direction(Direction::Credit));
    /// let issued = receiver.relay().issue_key(request).await?;
    /// // Give `issued.key.expose_secret()` to the program; the relay cannot show it again.
    /// println!("issued {}", issued.info.id);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// [`KeyError::NoApi`] without `relay_api`; [`KeyError::Invalid`] or
    /// [`KeyError::Scope`] for a request out of bounds; [`KeyError::TooManyKeys`]
    /// when the relay holds [`max_keys`](RelayApi::max_keys) keys;
    /// [`KeyError::State`] when the state file could not be written (no key is held).
    #[doc(alias = "relay/v1/keys")]
    pub async fn issue_key(&self, request: KeyRequest) -> std::result::Result<IssuedKey, KeyError> {
        self.api()?.keys.issue(request.into()).await
    }

    /// The keys the relay holds, without their secrets, oldest first; expired keys are
    /// left out, as revoked ones are. `GET /relay/v1/keys` does the same over HTTP.
    ///
    /// # Errors
    ///
    /// [`KeyError::NoApi`] without `relay_api`.
    #[doc(alias = "relay/v1/keys")]
    pub fn keys(&self) -> std::result::Result<Vec<KeyInfo>, KeyError> {
        Ok(self.api()?.keys.list())
    }

    /// Changes a key without reissuing it, and saves the change in the state file. The
    /// key keeps working as before. `PATCH /relay/v1/keys/<id>` does the same over
    /// HTTP.
    ///
    /// # Errors
    ///
    /// [`KeyError::NoApi`]; [`KeyError::NotFound`] for a key the relay does not hold
    /// (an expired key is gone, as a revoked one is); [`KeyError::Invalid`] or
    /// [`KeyError::Scope`] for a change out of bounds, fewer targets than the key has
    /// included; [`KeyError::State`] when the state file could not be
    /// written (the key is unchanged).
    #[doc(alias = "relay/v1/keys/{id}")]
    pub async fn update_key(
        &self,
        id: &KeyId,
        update: KeyUpdate,
    ) -> std::result::Result<KeyInfo, KeyError> {
        self.api()?.keys.update(id.clone(), update.into()).await
    }

    /// Revokes a key: from then on it is refused, at once, even while the state file is
    /// being written. The removal is then saved, also when the caller stops waiting.
    /// `DELETE /relay/v1/keys/<id>` does the same over HTTP.
    ///
    /// # Errors
    ///
    /// [`KeyError::NoApi`]; [`KeyError::NotFound`] for a key the relay does not hold;
    /// [`KeyError::State`] when the state file could not be written: the key works
    /// again, as the file still has it.
    #[doc(alias = "relay/v1/keys/{id}")]
    pub async fn revoke_key(&self, id: &KeyId) -> std::result::Result<(), KeyError> {
        self.api()?.keys.revoke(id.clone()).await
    }
}
