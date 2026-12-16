//! Filtering redeliveries of the same webhook.

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use crate::error::Result;
use crate::limit::BoxFuture;

/// Remembers which webhooks were already received, so a redelivery is not processed
/// twice.
///
/// The bank delivers a webhook again when it got no HTTP 200 in time (personal: after
/// 60 and 600 seconds), also when your handler did the work but answered too late. A
/// receiver asks the deduper about each verified webhook, by a key the API crate
/// documents (personal: `account|id` of the transaction; acquiring: `invoiceId` with
/// `modifiedDate`), never by the signature header: one webhook can arrive with
/// different valid signatures.
///
/// 1. [`first_seen`](Self::first_seen) says whether the key is new **and records it**,
///    in one step, so two deliveries arriving together are not both processed.
/// 2. If your handler then fails, [`forget`](Self::forget) removes the key and the
///    answer is HTTP 500, so the bank's next delivery is processed instead of being
///    taken for a duplicate. Only the receivers' closure form (`handle`, built on
///    [`handle_with`](super::handle_with)) calls `forget` by itself; with `receive`, a
///    failed processing must call the receiver's `forget(&event)`.
///
/// A redelivery that arrives while the handler of the first delivery is still running
/// is a `Duplicate` (answered 200); if that handler then fails and `forget`s the key,
/// the event is lost, since the bank already got its 200. This happens only with
/// handlers that run longer than the bank's retry interval (about 60 seconds), so
/// answer quickly and put long work on a queue.
///
/// Keys reach the deduper only after the signature verified, so a stranger cannot fill
/// it.
///
/// The SDK has [`MemoryDeduper`], which forgets everything when the process restarts.
/// In production, and with more than one instance of the service, implement this
/// trait over a store they share (a database table with a unique key, Redis
/// `SET NX`). If the process dies between `first_seen` and the end of your handler,
/// the key stays recorded and the bank's redelivery is skipped; a store that lets
/// records expire (Redis `EX`, a timestamp column) can give such claims a lifetime of a
/// few minutes, after which a redelivery is processed again.
///
/// If the store fails, return [`Error::Deduper`](crate::Error::Deduper): the receiver
/// answers HTTP 503 and the bank delivers the webhook again later.
///
/// ```
/// use monobank_core::{BoxFuture, Error};
/// use monobank_core::webhook::Deduper;
///
/// /// A table with a unique `key` column, or anything else that can insert a row only
/// /// if it is absent.
/// trait Table: Send + Sync {
///     /// Inserts `key`; `false` if it was already there.
///     fn insert_if_absent<'a>(&'a self, key: &'a str) -> BoxFuture<'a, std::io::Result<bool>>;
///     fn delete<'a>(&'a self, key: &'a str) -> BoxFuture<'a, std::io::Result<()>>;
/// }
///
/// struct TableDeduper<T> {
///     table: T,
/// }
///
/// impl<T: Table> Deduper for TableDeduper<T> {
///     fn first_seen<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank_core::Result<bool>> {
///         Box::pin(async move {
///             self.table
///                 .insert_if_absent(key)
///                 .await
///                 .map_err(|e| Error::Deduper(Box::new(e)))
///         })
///     }
///
///     fn forget<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank_core::Result<()>> {
///         Box::pin(async move {
///             self.table
///                 .delete(key)
///                 .await
///                 .map_err(|e| Error::Deduper(Box::new(e)))
///         })
///     }
/// }
/// ```
pub trait Deduper: Send + Sync {
    /// Whether `key` is seen for the first time; records it if so. Two concurrent
    /// calls with the same new key must not both return `true`.
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`](crate::Error::Deduper) if the store cannot answer.
    fn first_seen<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<bool>>;

    /// Removes `key`, so its next delivery counts as new. Called when the handler of
    /// the webhook failed. Removing an absent key is not an error.
    ///
    /// # Errors
    ///
    /// [`Error::Deduper`](crate::Error::Deduper) if the store cannot answer.
    fn forget<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>>;
}

impl<T: Deduper + ?Sized> Deduper for Arc<T> {
    fn first_seen<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<bool>> {
        (**self).first_seen(key)
    }

    fn forget<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        (**self).forget(key)
    }
}

/// A [`Deduper`] in memory: the last `capacity` keys, the oldest forgotten first.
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
/// The capacity bounds the memory: about two pointers and the key per entry. The bank
/// redelivers within minutes, so it needs to hold the webhooks of the last quarter of
/// an hour or so; the default, 10 000, is plenty for most accounts. The empty key is
/// never recorded: an event without an id cannot be told apart from another one, so
/// it is always new.
///
/// Safe for concurrent use; share it with an [`Arc`] or give it to a receiver.
///
/// ```
/// use monobank_core::webhook::{Deduper, MemoryDeduper};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> monobank_core::Result<()> {
/// let seen = MemoryDeduper::with_capacity(2);
/// assert!(seen.first_seen("a").await?);
/// assert!(!seen.first_seen("a").await?); // a redelivery
/// seen.first_seen("b").await?;
/// seen.first_seen("c").await?; // "a" is the oldest: forgotten
/// assert!(seen.first_seen("a").await?);
/// # Ok(())
/// # }
/// ```
pub struct MemoryDeduper {
    capacity: usize,
    state: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    keys: HashSet<Arc<str>>,
    /// The same keys, oldest first; the next to evict is at the front.
    order: VecDeque<Arc<str>>,
}

impl MemoryDeduper {
    /// The capacity of [`MemoryDeduper::new`].
    pub const DEFAULT_CAPACITY: usize = 10_000;

    /// A deduper of the last [`DEFAULT_CAPACITY`](Self::DEFAULT_CAPACITY) keys.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }

    /// A deduper of the last `capacity` keys (at least one).
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            state: Mutex::default(),
        }
    }

    /// The most keys it holds.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// How many keys it holds now.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().keys.len()
    }

    /// Whether it holds no keys.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Seen> {
        // Every change below leaves `keys` and `order` consistent before anything that
        // could panic, so a poisoned lock holds valid data.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn insert(&self, key: &str) -> bool {
        if key.is_empty() {
            return true;
        }
        let mut seen = self.lock();
        if seen.keys.contains(key) {
            return false;
        }
        while seen.order.len() >= self.capacity {
            match seen.order.pop_front() {
                Some(oldest) => {
                    seen.keys.remove(&oldest);
                }
                None => break,
            }
        }
        let key: Arc<str> = Arc::from(key);
        seen.keys.insert(Arc::clone(&key));
        seen.order.push_back(key);
        true
    }

    fn remove(&self, key: &str) {
        let mut seen = self.lock();
        if seen.keys.remove(key) {
            // A forgotten key is usually a recent one: search from the back.
            if let Some(at) = seen.order.iter().rposition(|k| &**k == key) {
                seen.order.remove(at);
            }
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
    fn first_seen<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<bool>> {
        // Inside the future: a future that is never polled must not record anything.
        Box::pin(async move { Ok(self.insert(key)) })
    }

    /// Never fails.
    fn forget<'a>(&'a self, key: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.remove(key);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn remembers_and_reports_duplicates() {
        let d = MemoryDeduper::with_capacity(10);
        assert!(d.first_seen("tx-1").await.unwrap());
        assert!(!d.first_seen("tx-1").await.unwrap());
        assert!(d.first_seen("tx-2").await.unwrap());
        assert_eq!(d.len(), 2);
    }

    #[tokio::test]
    async fn capacity_is_respected_and_oldest_goes_first() {
        let d = MemoryDeduper::with_capacity(3);
        for k in ["a", "b", "c"] {
            assert!(d.first_seen(k).await.unwrap());
        }
        // A duplicate does not refresh "a": eviction is by age, not by use.
        assert!(!d.first_seen("a").await.unwrap());
        assert!(d.first_seen("d").await.unwrap());
        assert_eq!(d.len(), 3);
        assert!(!d.first_seen("b").await.unwrap());
        assert!(!d.first_seen("c").await.unwrap());
        assert!(!d.first_seen("d").await.unwrap());
        // "a" was evicted; seeing it again evicts "b", the oldest now.
        assert!(d.first_seen("a").await.unwrap());
        assert!(d.first_seen("b").await.unwrap());
        assert_eq!(d.len(), 3);
    }

    #[tokio::test]
    async fn forget_makes_a_key_new_again() {
        let d = MemoryDeduper::with_capacity(3);
        assert!(d.first_seen("a").await.unwrap());
        d.forget("a").await.unwrap();
        d.forget("never-seen").await.unwrap();
        assert!(d.is_empty());
        assert!(d.first_seen("a").await.unwrap());
        assert!(d.first_seen("b").await.unwrap());
        // Room for "c" without evicting: the forgotten entry of "a" left the order
        // too, so it cannot count against the capacity or evict the new "a".
        assert!(d.first_seen("c").await.unwrap());
        assert!(!d.first_seen("a").await.unwrap());
        assert_eq!(d.len(), 3);
    }

    #[tokio::test]
    async fn an_unpolled_call_changes_nothing() {
        let d = MemoryDeduper::with_capacity(2);
        drop(d.first_seen("a"));
        assert!(d.is_empty());
        assert!(d.first_seen("a").await.unwrap());
        drop(d.forget("a"));
        assert!(!d.first_seen("a").await.unwrap());
    }

    #[tokio::test]
    async fn empty_key_is_always_new() {
        let d = MemoryDeduper::with_capacity(2);
        assert!(d.first_seen("").await.unwrap());
        assert!(d.first_seen("").await.unwrap());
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
    async fn concurrent_use_reports_each_key_once() {
        let d = Arc::new(MemoryDeduper::with_capacity(1_000));
        let tasks: Vec<_> = (0..16)
            .map(|_| {
                let d = Arc::clone(&d);
                tokio::spawn(async move {
                    let mut firsts = 0;
                    for i in 0..500 {
                        if d.first_seen(&i.to_string()).await.unwrap() {
                            firsts += 1;
                        }
                    }
                    firsts
                })
            })
            .collect();
        let mut total = 0;
        for t in tasks {
            total += t.await.unwrap();
        }
        assert_eq!(total, 500);
        assert_eq!(d.len(), 500);
    }

    #[tokio::test]
    async fn debug_does_not_show_keys() {
        let d = MemoryDeduper::with_capacity(5);
        d.first_seen("UA213223130000026007233566001").await.unwrap();
        let debug = format!("{d:?}");
        assert!(!debug.contains("UA2132"), "{debug}");
        assert!(debug.contains("len: 1"), "{debug}");
    }

    #[test]
    fn usable_as_shared_trait_object() {
        fn check<T: Deduper + 'static>(_: &T) {}
        let shared: Arc<dyn Deduper> = Arc::new(MemoryDeduper::new());
        check(&shared);
    }
}
