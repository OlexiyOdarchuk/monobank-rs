//! Filtering redeliveries of the same webhook: a claim with a lease, then confirmed or
//! released.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

use crate::error::{Error, Result};
use crate::limit::BoxFuture;

/// How long a claim holds a webhook unless the receiver is told otherwise: 30 s.
///
/// Long enough for a handler that answers within the bank's 5 s, short enough that a
/// claim left behind (the process crashed, the handler's future was dropped) has run
/// out by the bank's first redelivery, 60 s later. A lease must be within
/// [`MIN_LEASE`]..=[`MAX_LEASE`] (see [`check_lease`]).
pub const DEFAULT_LEASE: Duration = Duration::from_secs(30);

/// The shortest lease a receiver accepts: 1 s. A shorter one runs out before most
/// handlers finish, and rounds to an expiry a store refuses (Redis `PX 0`).
pub const MIN_LEASE: Duration = Duration::from_secs(1);

/// The longest lease a receiver accepts: 59 s. At 60 s or more, a claim left by a
/// crash still holds when the bank delivers again 60 s later, and that redelivery
/// fails too.
pub const MAX_LEASE: Duration = Duration::from_secs(59);

/// Checks that `lease` is within [`MIN_LEASE`]..=[`MAX_LEASE`] (1 to 59 s): what a
/// receiver's builder calls before it accepts a lease.
///
/// ```
/// use std::time::Duration;
///
/// use monobank_core::webhook::check_lease;
///
/// assert!(check_lease(Duration::from_secs(30)).is_ok());
/// assert!(check_lease(Duration::from_millis(500)).is_err());
/// assert!(check_lease(Duration::from_secs(60)).is_err());
/// ```
///
/// # Errors
///
/// [`Error::InvalidRequest`] naming the range and why, if `lease` is outside it.
pub fn check_lease(lease: Duration) -> Result<()> {
    if (MIN_LEASE..=MAX_LEASE).contains(&lease) {
        Ok(())
    } else {
        Err(Error::invalid(
            "the webhook dedup lease must be from 1 to 59 seconds: under 1 s it runs out \
             before a handler finishes and a store's expiry (Redis PX) cannot hold it; at \
             60 s or more a claim left by a crash still blocks the bank's redelivery 60 s \
             later",
        ))
    }
}

/// Names one claim of a key, so that only that claim can be released.
///
/// [`Deduper::claim`] makes one with [`Claim::Claimed`]; [`Deduper::release`] frees the
/// key only if it still holds this token. Without it, a delivery whose lease ran out
/// could free the claim a redelivery made since.
///
/// A deduper in one process can count ([`MemoryDeduper`] uses a `u64` counter,
/// `ClaimToken::from(n)`). A store shared by several instances needs tokens no other
/// instance makes: use [`ClaimToken::random`] (128 random bits), and keep the token as
/// the value of the key while it is in progress.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ClaimToken(Box<str>);

impl ClaimToken {
    /// A token with this text, such as one read back from a store.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into().into_boxed_str())
    }

    /// A token of 128 random bits from the operating system, as 32 hex digits: unique
    /// across processes and machines, for a deduper shared by several instances.
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`] if the operating system's random number generator fails
    /// (the receiver then answers 503).
    pub fn random() -> Result<Self> {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes)
            .map_err(|_| Error::Deduper("the system random number generator failed".into()))?;
        let mut hex = String::with_capacity(32);
        for b in bytes {
            for nibble in [b >> 4, b & 0x0f] {
                // A nibble is always a hex digit; the fallback is never taken.
                hex.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
            }
        }
        Ok(Self::new(hex))
    }

    /// The token as text, to store or compare.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<u64> for ClaimToken {
    fn from(n: u64) -> Self {
        Self::new(n.to_string())
    }
}

impl fmt::Debug for ClaimToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("ClaimToken").field(&&*self.0).finish()
    }
}

impl fmt::Display for ClaimToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// What [`Deduper::claim`] found for a key.
///
/// | Variant | The key was | A receiver answers |
/// |---|---|---|
/// | [`Claimed`](Self::Claimed) | free: never seen, released, or its lease ran out | runs the handler, then confirms or releases |
/// | [`InProgress`](Self::InProgress) | claimed by another delivery whose lease has not run out | 503 ([`WebhookError::InProgress`](super::WebhookError::InProgress)); a later delivery finds the key done or free |
/// | [`Done`](Self::Done) | confirmed | 200 ([`Delivery::Duplicate`](super::Delivery::Duplicate)), the handler does not run |
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Claim {
    /// The key was free and is now in progress, held by the caller until the lease
    /// runs out. The token is what [`Deduper::release`] needs.
    Claimed(ClaimToken),
    /// Another delivery holds the key and its lease has not run out: its handler may
    /// still be running.
    InProgress,
    /// The key was confirmed: the webhook has been processed.
    Done,
}

/// Remembers which webhooks are being processed and which are done, so a redelivery is
/// not processed twice and an unfinished one is not lost.
///
/// Most programs only pick one: [`MemoryDeduper`], or their own over a shared store,
/// given to a receiver. The receiver calls the methods.
///
/// The bank delivers a webhook again when no answer came in time (personal: after 60 and
/// 600 seconds), also when your handler did the work but answered too late. What follows
/// an answer other than 200 depends on the API (see
/// [`WebhookError`](super::WebhookError)). A receiver asks the deduper about each
/// verified webhook, by a key the API crate documents (personal: `account|id` of the
/// transaction; acquiring: `invoiceId`, `modifiedDate` and the state), never by the
/// signature header: one webhook can arrive with different valid signatures.
///
/// A key is in one of three states:
///
/// | State | [`claim`](Self::claim) answers | Leaves it by |
/// |---|---|---|
/// | free (absent) | [`Claim::Claimed`] with a new token; the key is now in progress until now + `lease` | `claim` |
/// | in progress, lease not run out | [`Claim::InProgress`] | [`confirm`](Self::confirm), [`release`](Self::release) with its token, or the lease running out (then it counts as free) |
/// | done | [`Claim::Done`] | the deduper forgetting it (its window: a count, a time) |
///
/// 1. [`claim`](Self::claim) checks the key and takes it **in one step**, so two
///    deliveries arriving together are not both processed. In one process the second
///    waits for the first and gets its result; in another one it gets `InProgress` and
///    is answered 503.
/// 2. When the handler succeeds, [`confirm`](Self::confirm) marks the key done; a
///    later delivery is a duplicate, answered 200.
/// 3. When the handler fails, [`release`](Self::release) frees the key, if it still
///    holds the claim's token, and the answer is 500; the next delivery, if one
///    comes, is processed.
///
/// If neither comes (the process crashed, the bank hung up and the framework dropped
/// the handler's future), the lease runs out and the next delivery is processed. So the
/// lease must be shorter than the bank's first redelivery (60 s) and longer than your
/// handler takes: receivers accept [`MIN_LEASE`]..=[`MAX_LEASE`] (1 to 59 s) and
/// default to [`DEFAULT_LEASE`] (30 s). A receiver holds the event in its process for as
/// long as the handler runs, so a handler that outlives its lease (a `warn` says so) can
/// run at the same time as the redelivery's only in another process; the token keeps its
/// late release from freeing the redelivery's claim.
///
/// **Each call has 2 s.** A store that has not answered by then has failed: a `claim` is
/// answered 503 (if the store did set the key, until the lease runs out), a `confirm` or
/// `release` is given up. An event that was handled but not confirmed is remembered by
/// the receiver, the last 1024 of them, so its repeat to the same process is a duplicate.
/// The limit is a tokio timer: a receiver needs a runtime with time enabled.
///
/// Keys reach the deduper only after the signature verified, so a stranger cannot fill
/// it.
///
/// The SDK has [`MemoryDeduper`], which forgets everything when the process restarts.
/// In production, and with more than one instance of the service, implement this
/// trait over a store they share, with an expiry. How long a done key is kept (the
/// dedup window) is the deduper's choice: at least the bank's redelivery span (about
/// 11 minutes for personal), and at least `max_event_age` (24 h) for the planned
/// webhook relay. The value of a key in progress is its token, made with
/// [`ClaimToken::random`] (a counter is not unique across instances):
///
/// With Redis:
///
/// - `claim`: `SET key <token> NX PX <lease ms>`. If it was not set, `GET key`: `done`
///   is [`Claim::Done`], anything else (another token, or nothing because the record
///   expired just now) is [`Claim::InProgress`].
/// - `confirm`: `SET key done PX <window ms>`.
/// - `release`: a compare-and-delete script, so another claim's token is never
///   deleted: `if redis.call('GET', KEYS[1]) == ARGV[1] then return
///   redis.call('DEL', KEYS[1]) end`.
///
/// With SQL, a table with `key` (unique), `token`, `state` and `expires_at`:
///
/// - `claim`: first `DELETE ... WHERE key = ? AND expires_at <= now()`, whatever the
///   state, so an expired claim is free and an expired done row does not stay
///   forever. Then `INSERT ... VALUES (key, token, 'in-progress', now + lease) ON
///   CONFLICT (key) DO NOTHING` (a plain `INSERT` that hits the unique key aborts the
///   transaction in PostgreSQL). If a row was inserted, [`Claim::Claimed`]. If not,
///   read the row: `done` is [`Claim::Done`]; in progress, or gone again, is
///   [`Claim::InProgress`].
/// - `confirm`: upsert `state = 'done'`, `expires_at = now + window`.
/// - `release`: `DELETE ... WHERE key = ? AND token = ? AND state = 'in-progress'`.
///
/// Done keys that are never asked about again are removed only by a later `claim` of
/// the same key, so also delete expired rows from time to time (a scheduled
/// `DELETE ... WHERE expires_at <= now()`), or let the store expire them (Redis does).
///
/// If the store fails, return [`Error::Deduper`](crate::Error::Deduper): a failed
/// `claim` is answered 503, and a later delivery is claimed anew.
///
/// Over a store with expiring records, as in the Redis column:
///
/// ```
/// use std::time::Duration;
///
/// use monobank_core::{BoxFuture, Error};
/// use monobank_core::webhook::{Claim, ClaimToken, Deduper};
///
/// /// A key-value store whose records can expire.
/// trait Store: Send + Sync {
///     /// Sets `key` if it is absent; `false` if it was there. Redis: `SET key value NX PX ttl`.
///     fn set_if_absent<'a>(&'a self, key: &'a str, value: &'a str, ttl: Duration)
///         -> BoxFuture<'a, std::io::Result<bool>>;
///     /// Redis: `GET key`; an expired record is absent.
///     fn get<'a>(&'a self, key: &'a str) -> BoxFuture<'a, std::io::Result<Option<String>>>;
///     /// Redis: `SET key value PX ttl`.
///     fn set<'a>(&'a self, key: &'a str, value: &'a str, ttl: Duration)
///         -> BoxFuture<'a, std::io::Result<()>>;
///     /// Deletes `key` only if it holds `value`. Redis: the Lua script above.
///     fn delete_if<'a>(&'a self, key: &'a str, value: &'a str)
///         -> BoxFuture<'a, std::io::Result<()>>;
/// }
///
/// struct StoreDeduper<S> {
///     store: S,
///     /// How long a done key is kept: 24 h covers the relay's `max_event_age`.
///     window: Duration,
/// }
///
/// fn failed(e: std::io::Error) -> Error {
///     Error::Deduper(Box::new(e))
/// }
///
/// impl<S: Store> Deduper for StoreDeduper<S> {
///     fn claim<'a>(&'a self, key: &'a str, lease: Duration)
///         -> BoxFuture<'a, monobank_core::Result<Claim>>
///     {
///         Box::pin(async move {
///             // 32 hex digits never read "done".
///             let token = ClaimToken::random()?;
///             // The lease is the record's lifetime: when it runs out, the key is free.
///             let set = self.store.set_if_absent(key, token.as_str(), lease).await;
///             if set.map_err(failed)? {
///                 return Ok(Claim::Claimed(token));
///             }
///             Ok(match self.store.get(key).await.map_err(failed)?.as_deref() {
///                 Some("done") => Claim::Done,
///                 // Still held, or freed just now: answered 503 either way.
///                 _ => Claim::InProgress,
///             })
///         })
///     }
///
///     fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank_core::Result<()>> {
///         Box::pin(async move { self.store.set(key, "done", self.window).await.map_err(failed) })
///     }
///
///     fn release<'a>(&'a self, key: &'a str, token: &'a ClaimToken)
///         -> BoxFuture<'a, monobank_core::Result<()>>
///     {
///         // Only this claim: a later claim, or a done key, stays.
///         Box::pin(async move { self.store.delete_if(key, token.as_str()).await.map_err(failed) })
///     }
/// }
/// ```
pub trait Deduper: Send + Sync {
    /// Takes `key` for `lease` if it is free, and says what it found: [`Claim`]. Free
    /// means never seen, released, or claimed with a lease that has run out. Two
    /// concurrent calls with the same free key must not both return
    /// [`Claim::Claimed`], and each `Claimed` has a token no other claim of the key
    /// had.
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`](crate::Error::Deduper) if the store cannot answer.
    fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>>;

    /// Marks `key` done: the webhook was processed, and its deliveries from now on are
    /// [`Claim::Done`] for as long as the deduper keeps it. Called when the handler
    /// succeeded. It takes no token: a key whose claim ran out, or whose record was
    /// evicted, is recorded as done all the same, since the webhook was processed.
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`](crate::Error::Deduper) if the store cannot answer.
    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>>;

    /// Frees `key` if it is still in progress under `token`, so its next delivery is
    /// processed. Called when the handler failed. Anything else is left as it is: a
    /// later claim (the lease ran out and a redelivery claimed the key), a done key,
    /// an absent key. None of that is an error.
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`](crate::Error::Deduper) if the store cannot answer.
    fn release<'a>(&'a self, key: &'a str, token: &'a ClaimToken) -> BoxFuture<'a, Result<()>>;
}

impl<T: Deduper + ?Sized> Deduper for Arc<T> {
    fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>> {
        (**self).claim(key, lease)
    }

    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        (**self).confirm(key)
    }

    fn release<'a>(&'a self, key: &'a str, token: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
        (**self).release(key, token)
    }
}

impl<T: Deduper + ?Sized> Deduper for &T {
    fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>> {
        (**self).claim(key, lease)
    }

    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        (**self).confirm(key)
    }

    fn release<'a>(&'a self, key: &'a str, token: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
        (**self).release(key, token)
    }
}

/// A [`Deduper`] in memory: `capacity` keys, the one least recently asked about forgotten
/// first.
///
/// **It loses everything when the process restarts**, and instances of a service do
/// not share it. After a restart:
///
/// - a webhook the bank delivers again (because the old process answered too late or
///   not at all) is processed a second time;
/// - a webhook someone captured can be sent again and is accepted, since its signature
///   is still valid: the personal and acquiring webhooks carry no one-time token.
///
/// So it suits development, tests and a single instance that can live with that. In
/// production use a persistent one (see [`Deduper`] for an example).
///
/// The capacity bounds the memory: about 200 bytes per entry plus the key (stored once),
/// so 20 to 25 MB when the default 100 000 entries with keys of a few dozen bytes are
/// all in use. Keys in progress and done keys count alike.
///
/// **A claim in force is never pushed out**: its handler is running, and without the claim
/// a repeat would run it again. If more events than `capacity` are being handled at once,
/// it holds more keys until their leases run out.
///
/// The banks redeliver one event for up to about 20 minutes (business: five attempts,
/// about five minutes apart; personal: after 60 and 600 s), so a key should stay that
/// long: the capacity divided by 1200 s is the rate of new events it keeps up with, about
/// 80 per second at the default. Above that, a redelivery can come after its key was
/// pushed out and is processed again; a `warn` event says how many keys were pushed out
/// younger than that, once a minute at most. It keeps no time bound: a done key stays
/// until newer ones push it out. The empty key is never recorded: an
/// event without an id cannot be told apart from another one, so it is always
/// claimed.
///
/// Claim tokens are a counter. Leases are measured with tokio's clock
/// (`tokio::time::Instant`), so a test with `#[tokio::test(start_paused = true)]` and
/// `tokio::time::advance` can run them out without waiting. Expired leases are found when
/// the key is asked about or room is needed: nothing runs in the background.
///
/// Safe for concurrent use; share it with an [`Arc`] or give it to a receiver.
///
/// ```
/// use std::time::Duration;
///
/// use monobank_core::webhook::{Claim, Deduper, MemoryDeduper};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> monobank_core::Result<()> {
/// let lease = Duration::from_secs(30);
/// let seen = MemoryDeduper::with_capacity(2);
/// let Claim::Claimed(token) = seen.claim("a", lease).await? else { unreachable!() };
/// assert_eq!(seen.claim("a", lease).await?, Claim::InProgress); // the handler runs
/// seen.release("a", &token).await?; // it failed: free again
/// assert!(matches!(seen.claim("a", lease).await?, Claim::Claimed(_)));
/// seen.confirm("a").await?; // processed
/// assert_eq!(seen.claim("a", lease).await?, Claim::Done); // a redelivery
/// seen.claim("b", lease).await?;
/// seen.claim("c", lease).await?; // full: the done "a" is forgotten
/// assert!(matches!(seen.claim("a", lease).await?, Claim::Claimed(_)));
/// # Ok(())
/// # }
/// ```
pub struct MemoryDeduper {
    capacity: usize,
    state: Mutex<Entries>,
}

#[derive(Default)]
struct Entries {
    keys: HashMap<Arc<str>, Entry>,
    /// The keys in progress, by [`Entry::turn`]: the oldest claim first.
    claims: BTreeMap<u64, Arc<str>>,
    /// The done keys, by [`Entry::turn`]: the least recently asked about first.
    done: BTreeMap<u64, Arc<str>>,
    /// Counts claims and turns: unique for this deduper's lifetime, since a `u64` does
    /// not wrap in practice.
    next: u64,
    /// Keys pushed out too early since the last report of them, and when it was.
    early: u64,
    reported: Option<Instant>,
}

struct Entry {
    state: State,
    /// Its place in `claims` or `done`.
    turn: u64,
    /// When it was first claimed (or recorded): the bank's redeliveries follow this.
    first_seen: Instant,
}

#[derive(Debug)]
enum State {
    InProgress {
        since: Instant,
        lease: Duration,
        token: ClaimToken,
    },
    Done,
}

impl State {
    /// Whether it is a claim whose lease has not run out.
    ///
    /// A lease runs out after exactly `lease`; measured as a duration, so no `Instant`
    /// arithmetic can overflow, whatever lease the caller gives.
    fn in_force(&self, now: Instant) -> bool {
        matches!(self, Self::InProgress { since, lease, .. } if now.duration_since(*since) < *lease)
    }
}

impl Entries {
    fn next(&mut self) -> u64 {
        let next = self.next;
        self.next = self.next.wrapping_add(1);
        next
    }

    /// Puts `key` in `state` at the back of its order.
    fn put(&mut self, key: Arc<str>, state: State, first_seen: Instant) {
        let turn = self.next();
        let order = match state {
            State::InProgress { .. } => &mut self.claims,
            State::Done => &mut self.done,
        };
        order.insert(turn, Arc::clone(&key));
        self.keys.insert(
            key,
            Entry {
                state,
                turn,
                first_seen,
            },
        );
    }

    fn take_out(&mut self, key: &str) -> Option<(Arc<str>, Entry)> {
        let (key, entry) = self.keys.remove_entry(key)?;
        self.claims.remove(&entry.turn);
        self.done.remove(&entry.turn);
        Some((key, entry))
    }

    /// Makes room for one more key. A claim in force stays, whatever the capacity: the
    /// event's handler runs, and without the claim a repeat would run it again.
    /// How many keys to report as pushed out too early, now and then.
    fn make_room(&mut self, capacity: usize, now: Instant) -> Option<u64> {
        while self.keys.len() >= capacity {
            let claim = self
                .claims
                .first_key_value()
                .filter(|(_, key)| {
                    self.keys
                        .get(&***key)
                        .is_some_and(|entry| !entry.state.in_force(now))
                })
                .map(|(turn, key)| (*turn, Arc::clone(key)));
            let done = self
                .done
                .first_key_value()
                .map(|(turn, key)| (*turn, Arc::clone(key)));
            let Some((_, oldest)) = claim.into_iter().chain(done).min_by_key(|(turn, _)| *turn)
            else {
                break;
            };
            if let Some((_, entry)) = self.take_out(&oldest)
                && now.duration_since(entry.first_seen) < REDELIVERY_WINDOW
            {
                self.early += 1;
            }
        }
        let due = self
            .reported
            .is_none_or(|at| now.duration_since(at) >= REPORT_EVERY);
        if self.early == 0 || !due {
            return None;
        }
        self.reported = Some(now);
        Some(std::mem::take(&mut self.early))
    }
}

/// How long the banks' redeliveries of one event can last: the business API's five
/// attempts, about five minutes apart; the personal API's end after 11 minutes.
const REDELIVERY_WINDOW: Duration = Duration::from_secs(20 * 60);

/// The shortest time between two reports of keys pushed out too early: a full deduper
/// pushes one out with every event.
const REPORT_EVERY: Duration = Duration::from_secs(60);

fn report_early(keys: Option<u64>) {
    if let Some(keys) = keys {
        tracing::warn!(
            keys,
            "monobank: the webhook deduper is full and forgot events the bank may still \
             redeliver, which would then be processed again; give MemoryDeduper a larger \
             capacity or use a deduper over a store"
        );
    }
}

impl MemoryDeduper {
    /// The capacity of [`MemoryDeduper::new`].
    pub const DEFAULT_CAPACITY: usize = 100_000;

    /// A deduper of the last [`DEFAULT_CAPACITY`](Self::DEFAULT_CAPACITY) keys.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }

    /// A deduper of `capacity` keys (at least one).
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            state: Mutex::default(),
        }
    }

    /// The most keys it holds, claims in force aside.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// How many keys it holds now, in progress (expired leases included) and done.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().keys.len()
    }

    /// Whether it holds no keys.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> MutexGuard<'_, Entries> {
        // Every change below leaves `keys` and the two orders consistent before anything
        // that could panic, so a poisoned lock holds valid data.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn take(&self, key: &str, lease: Duration) -> Claim {
        if key.is_empty() {
            // Never recorded, so there is nothing a token could release.
            return Claim::Claimed(ClaimToken::new(""));
        }
        let now = Instant::now();
        let mut entries = self.lock();
        let mut early = None;
        let (key, first_seen) = match entries.keys.get(key).map(|entry| &entry.state) {
            Some(State::Done) => {
                // Asked about again: the bank still redelivers it, so it stays longest.
                if let Some((key, entry)) = entries.take_out(key) {
                    entries.put(key, State::Done, entry.first_seen);
                }
                return Claim::Done;
            }
            Some(state) if state.in_force(now) => return Claim::InProgress,
            _ => match entries.take_out(key) {
                // An expired lease: the key is free, and taken anew.
                Some((key, entry)) => (key, entry.first_seen),
                None => {
                    early = entries.make_room(self.capacity, now);
                    (Arc::from(key), now)
                }
            },
        };
        let token = ClaimToken::from(entries.next());
        let claimed = State::InProgress {
            since: now,
            lease,
            token: token.clone(),
        };
        entries.put(key, claimed, first_seen);
        drop(entries);
        report_early(early);
        Claim::Claimed(token)
    }

    fn mark_done(&self, key: &str) {
        if key.is_empty() {
            return;
        }
        let now = Instant::now();
        let mut entries = self.lock();
        let mut early = None;
        let (key, first_seen) = match entries.take_out(key) {
            Some((key, entry)) => (key, entry.first_seen),
            None => {
                early = entries.make_room(self.capacity, now);
                (Arc::from(key), now)
            }
        };
        entries.put(key, State::Done, first_seen);
        drop(entries);
        report_early(early);
    }

    fn free(&self, key: &str, token: &ClaimToken) {
        let mut entries = self.lock();
        let held = matches!(
            entries.keys.get(key).map(|entry| &entry.state),
            Some(State::InProgress { token: held, .. }) if held == token
        );
        if held {
            entries.take_out(key);
        }
    }
}

impl Default for MemoryDeduper {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for MemoryDeduper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The keys are transaction and invoice ids: count them, do not print them.
        f.debug_struct("MemoryDeduper")
            .field("capacity", &self.capacity)
            .field("len", &self.len())
            .finish()
    }
}

impl Deduper for MemoryDeduper {
    /// Never fails.
    fn claim<'a>(&'a self, key: &'a str, lease: Duration) -> BoxFuture<'a, Result<Claim>> {
        // Inside the future: a future that is never polled must not record anything.
        Box::pin(async move { Ok(self.take(key, lease)) })
    }

    /// Never fails.
    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.mark_done(key);
            Ok(())
        })
    }

    /// Never fails.
    fn release<'a>(&'a self, key: &'a str, token: &'a ClaimToken) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.free(key, token);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEASE: Duration = DEFAULT_LEASE;

    async fn claim(d: &MemoryDeduper, key: &str) -> Claim {
        d.claim(key, LEASE).await.unwrap()
    }

    /// Claims `key`, which must be free, and returns the token.
    async fn take(d: &MemoryDeduper, key: &str) -> ClaimToken {
        match claim(d, key).await {
            Claim::Claimed(token) => token,
            other => panic!("{key}: {other:?}"),
        }
    }

    fn claimed(c: &Claim) -> bool {
        matches!(c, Claim::Claimed(_))
    }

    /// Claims and confirms: a webhook processed. Whether it was free.
    async fn process(d: &MemoryDeduper, key: &str) -> bool {
        let free = claimed(&claim(d, key).await);
        if free {
            d.confirm(key).await.unwrap();
        }
        free
    }

    #[tokio::test(start_paused = true)]
    async fn claim_confirm_and_duplicates() {
        let d = MemoryDeduper::with_capacity(10);
        take(&d, "tx-1").await;
        assert_eq!(claim(&d, "tx-1").await, Claim::InProgress);
        d.confirm("tx-1").await.unwrap();
        assert_eq!(claim(&d, "tx-1").await, Claim::Done);
        // Done does not expire with the lease.
        tokio::time::advance(LEASE * 100).await;
        assert_eq!(claim(&d, "tx-1").await, Claim::Done);
        take(&d, "tx-2").await;
        assert_eq!(d.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn each_claim_has_its_own_token() {
        let d = MemoryDeduper::with_capacity(10);
        let a = take(&d, "a").await;
        let b = take(&d, "b").await;
        tokio::time::advance(LEASE).await;
        let a2 = take(&d, "a").await;
        assert_ne!(a, b);
        assert_ne!(a, a2);
        assert_ne!(b, a2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_lease_runs_out_after_exactly_its_length() {
        let d = MemoryDeduper::with_capacity(10);
        take(&d, "a").await;
        tokio::time::advance(LEASE - Duration::from_millis(1)).await;
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
        tokio::time::advance(Duration::from_millis(1)).await;
        // Free again, and taken by this call: the next one is in progress.
        take(&d, "a").await;
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
        assert_eq!(d.len(), 1);
        // Each claim has its own lease.
        assert!(claimed(&d.claim("b", Duration::ZERO).await.unwrap()));
        assert!(claimed(&d.claim("b", Duration::MAX).await.unwrap()));
        tokio::time::advance(LEASE * 1000).await;
        assert_eq!(claim(&d, "b").await, Claim::InProgress);
    }

    #[tokio::test(start_paused = true)]
    async fn release_frees_only_its_own_claim() {
        let d = MemoryDeduper::with_capacity(10);
        let first = take(&d, "a").await;
        d.release("a", &first).await.unwrap();
        d.release("never-seen", &first).await.unwrap();
        assert!(d.is_empty());

        // A late release by a holder whose lease ran out leaves the new claim alone.
        let second = take(&d, "a").await;
        tokio::time::advance(LEASE).await;
        let third = take(&d, "a").await;
        d.release("a", &second).await.unwrap();
        d.release("a", &first).await.unwrap();
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
        d.release("a", &third).await.unwrap();
        let fourth = take(&d, "a").await;

        // Never a done key, whoever releases.
        d.confirm("a").await.unwrap();
        d.release("a", &fourth).await.unwrap();
        assert_eq!(claim(&d, "a").await, Claim::Done);
        // Confirming a key that is not there records it as done.
        d.confirm("evicted").await.unwrap();
        assert_eq!(claim(&d, "evicted").await, Claim::Done);
    }

    #[tokio::test(start_paused = true)]
    async fn when_full_the_key_least_recently_asked_about_goes_first() {
        let d = MemoryDeduper::with_capacity(3);
        for k in ["a", "b", "c"] {
            assert!(process(&d, k).await);
        }
        // A redelivery of "a" makes "b" the least recently asked about.
        assert_eq!(claim(&d, "a").await, Claim::Done);
        assert!(process(&d, "d").await);
        assert_eq!(d.len(), 3);
        for k in ["c", "a", "d"] {
            assert_eq!(claim(&d, k).await, Claim::Done, "{k}");
        }
        // Seeing "b" again pushes out "c", now the first.
        assert!(process(&d, "b").await);
        assert!(process(&d, "c").await);
        assert_eq!(d.len(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_claim_in_force_is_never_pushed_out() {
        let d = MemoryDeduper::with_capacity(2);
        let a = take(&d, "a").await;
        take(&d, "b").await;
        // Full of claims in force: it grows rather than let a handler run twice.
        take(&d, "c").await;
        assert_eq!(d.len(), 3);
        for k in ["a", "b", "c"] {
            assert_eq!(claim(&d, k).await, Claim::InProgress, "{k}");
        }
        d.confirm("c").await.unwrap();
        // Room comes from the done key, though it is the newest.
        take(&d, "d").await;
        for k in ["a", "b", "d"] {
            assert_eq!(claim(&d, k).await, Claim::InProgress, "{k}");
        }
        // Once the leases ran out, they go first, down to the capacity again.
        tokio::time::advance(LEASE).await;
        take(&d, "e").await;
        assert_eq!(d.len(), 2);
        assert_eq!(claim(&d, "e").await, Claim::InProgress);
        d.release("a", &a).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_reclaimed_key_is_a_new_claim() {
        let d = MemoryDeduper::with_capacity(2);
        take(&d, "a").await;
        assert!(process(&d, "b").await);
        tokio::time::advance(LEASE).await;
        take(&d, "a").await;
        assert!(process(&d, "c").await);
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
        assert!(claimed(&claim(&d, "b").await), "b was pushed out");
    }

    #[tokio::test(start_paused = true)]
    async fn keys_pushed_out_inside_the_redelivery_window_are_counted_once_a_minute() {
        let mut entries = Entries::default();
        let add = |entries: &mut Entries, key: &str| {
            let now = Instant::now();
            let early = entries.make_room(1, now);
            entries.put(Arc::from(key), State::Done, now);
            early
        };
        assert_eq!(add(&mut entries, "a"), None, "there was room");
        assert_eq!(add(&mut entries, "b"), Some(1));
        assert_eq!(add(&mut entries, "c"), None, "reported just now");
        assert_eq!(add(&mut entries, "d"), None);
        tokio::time::advance(REPORT_EVERY).await;
        assert_eq!(add(&mut entries, "e"), Some(3));
        // Older than any redelivery: nothing is lost.
        tokio::time::advance(REDELIVERY_WINDOW).await;
        assert_eq!(add(&mut entries, "f"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_released_key_leaves_the_order_too() {
        let d = MemoryDeduper::with_capacity(3);
        let token = take(&d, "a").await;
        d.release("a", &token).await.unwrap();
        assert!(process(&d, "a").await);
        assert!(process(&d, "b").await);
        // Room for "c" without evicting: the released entry of "a" left the order,
        // so it cannot count against the capacity or evict the new "a".
        assert!(process(&d, "c").await);
        assert_eq!(claim(&d, "a").await, Claim::Done);
        assert_eq!(d.len(), 3);
    }

    #[tokio::test]
    async fn an_unpolled_call_changes_nothing() {
        let d = MemoryDeduper::with_capacity(2);
        drop(d.claim("a", LEASE));
        assert!(d.is_empty());
        let token = take(&d, "a").await;
        drop(d.release("a", &token));
        drop(d.confirm("a"));
        assert_eq!(claim(&d, "a").await, Claim::InProgress);
    }

    #[tokio::test]
    async fn empty_key_is_always_claimed_and_never_recorded() {
        let d = MemoryDeduper::with_capacity(2);
        let token = take(&d, "").await;
        take(&d, "").await;
        d.confirm("").await.unwrap();
        d.release("", &token).await.unwrap();
        take(&d, "").await;
        assert!(d.is_empty());
    }

    #[test]
    fn zero_capacity_means_one() {
        assert_eq!(MemoryDeduper::with_capacity(0).capacity(), 1);
        assert_eq!(
            MemoryDeduper::default().capacity(),
            MemoryDeduper::DEFAULT_CAPACITY
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_use_claims_each_key_once() {
        let d = Arc::new(MemoryDeduper::with_capacity(1_000));
        let tasks: Vec<_> = (0..16)
            .map(|_| {
                let d = Arc::clone(&d);
                tokio::spawn(async move {
                    let mut tokens = Vec::new();
                    for i in 0..500 {
                        if let Claim::Claimed(token) = d.claim(&i.to_string(), LEASE).await.unwrap()
                        {
                            tokens.push(token);
                        }
                    }
                    tokens
                })
            })
            .collect();
        let mut tokens = std::collections::HashSet::new();
        for t in tasks {
            for token in t.await.unwrap() {
                assert!(tokens.insert(token), "a token was given twice");
            }
        }
        assert_eq!(tokens.len(), 500);
        assert_eq!(d.len(), 500);
    }

    #[tokio::test]
    async fn debug_does_not_show_keys() {
        let d = MemoryDeduper::with_capacity(5);
        claim(&d, "UA213223130000026007233566001").await;
        let debug = format!("{d:?}");
        assert!(!debug.contains("UA2132"), "{debug}");
        assert!(debug.contains("len: 1"), "{debug}");
    }

    #[test]
    fn usable_as_shared_trait_object_and_by_reference() {
        fn check<T: Deduper + 'static>(_: &T) {}
        fn borrowed<T: Deduper>(_: T) {}
        let shared: Arc<dyn Deduper> = Arc::new(MemoryDeduper::new());
        check(&shared);
        borrowed(&*shared);
        let local = MemoryDeduper::new();
        let by_reference: &MemoryDeduper = &local;
        borrowed(by_reference);
    }

    #[test]
    fn a_poisoned_lock_is_still_usable() {
        let d = Arc::new(MemoryDeduper::with_capacity(5));
        let poisoner = Arc::clone(&d);
        let panicked = std::thread::spawn(move || {
            let _guard = poisoner.state.lock().unwrap();
            panic!("poison the lock");
        })
        .join();
        assert!(panicked.is_err());
        assert!(d.state.is_poisoned());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            take(&d, "a").await;
            assert_eq!(claim(&d, "a").await, Claim::InProgress);
        });
    }

    #[test]
    fn random_tokens_are_128_bits_of_hex_and_differ() {
        let a = ClaimToken::random().unwrap();
        let b = ClaimToken::random().unwrap();
        assert_ne!(a, b);
        assert_eq!(a.as_str().len(), 32);
        assert!(a.as_str().bytes().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(ClaimToken::from(7).as_str(), "7");
        assert_eq!(ClaimToken::new("t").to_string(), "t");
        assert_eq!(format!("{:?}", ClaimToken::new("t")), "ClaimToken(\"t\")");
    }

    #[test]
    fn lease_bounds() {
        for ok in [MIN_LEASE, DEFAULT_LEASE, MAX_LEASE] {
            assert!(check_lease(ok).is_ok(), "{ok:?}");
        }
        for bad in [
            Duration::ZERO,
            MIN_LEASE - Duration::from_nanos(1),
            MAX_LEASE + Duration::from_nanos(1),
            Duration::from_secs(60),
        ] {
            let err = check_lease(bad).unwrap_err();
            assert!(matches!(err, Error::InvalidRequest(_)), "{bad:?}");
            assert!(err.to_string().contains("1 to 59 seconds"), "{err}");
        }
    }
}
