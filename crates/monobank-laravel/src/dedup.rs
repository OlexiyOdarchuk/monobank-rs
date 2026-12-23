//! A webhook deduper on Laravel's cache, shared by every instance of the app.

use std::fmt::Write as _;
use std::pin::Pin;
use std::time::Duration;

use laravel::cache::Repository;
use laravel::config::cache::{Cache, StoreConfig};
use monobank::webhook::{Claim, ClaimToken, Deduper};
use sha2::{Digest, Sha256};

/// What the trait's methods return (`monobank_core::BoxFuture`, which the facade does not
/// re-export).
type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A [`Deduper`] that remembers processed webhooks in a Laravel cache store, so that every
/// instance of the app, and the app after a restart, skips what another one has processed.
///
/// The webhook routes use it on the default store whenever that store is shared (any but
/// `memory` and `discard`); build one yourself to use another store or window:
///
/// ```no_run
/// use std::time::Duration;
///
/// use monobank_laravel::CacheDeduper;
///
/// # fn example() -> laravel::Result<()> {
/// let week = Duration::from_secs(7 * 24 * 60 * 60);
/// let deduper = CacheDeduper::new(laravel::cache::manager().store("redis")?).window(week)?;
/// # Ok(())
/// # }
/// ```
///
/// A claim is an atomic lock of the store, held for the receiver's lease; its owner is the
/// [`ClaimToken`]. A processed webhook is a value kept for [`window`](Self::window). Both
/// are cache entries named by a hash of the webhook's key, which may hold account ids.
///
/// # Errors
///
/// [`Error::Deduper`](monobank::Error::Deduper) when the store cannot be read or written:
/// the receiver answers 503 and the bank delivers the webhook again.
///
/// # Panics
///
/// Its methods panic outside the application's context, as Laravel's locks do. Requests,
/// jobs, commands and `laravel::task::spawn` have it.
#[derive(Debug, Clone)]
pub struct CacheDeduper {
    store: Repository,
    window: Duration,
}

impl CacheDeduper {
    /// How long a processed webhook is remembered unless [`window`](Self::window) says
    /// otherwise: a day.
    pub const DEFAULT_WINDOW: Duration = Duration::from_secs(24 * 60 * 60);

    /// The shortest [`window`](Self::window): 12 minutes. The personal API's bank delivers
    /// an event at about 0, 60 and 600 s, waiting 5 s for each answer, so its last try can
    /// come a little after 11 minutes. Use a day with a receiver that accepts relayed
    /// events.
    pub const MIN_WINDOW: Duration = Duration::from_secs(12 * 60);

    /// A deduper in `store`, which has to support locks.
    ///
    /// Do not pass a `failover` store: it keeps locks in its first store only, while values
    /// fall over to the next, so a redelivery could miss the done key. Pass the store that
    /// should hold both.
    #[must_use]
    pub fn new(store: Repository) -> Self {
        Self {
            store,
            window: Self::DEFAULT_WINDOW,
        }
    }

    /// Remember a processed webhook for `window`.
    ///
    /// # Errors
    ///
    /// A window shorter than [`MIN_WINDOW`](Self::MIN_WINDOW): a redelivery after it would
    /// run the listeners again.
    pub fn window(mut self, window: Duration) -> laravel::Result<Self> {
        if window < Self::MIN_WINDOW {
            return Err(laravel::Error::msg(format!(
                "a webhook deduper's window of {window:?} is shorter than the bank's \
                 redeliveries: use at least {:?}",
                Self::MIN_WINDOW
            )));
        }
        self.window = window;
        Ok(self)
    }

    fn failed(&self, error: laravel::Error) -> monobank::Error {
        let error = error.context(format!("cache store `{}`", self.store.name()));
        monobank::Error::Deduper(error.into())
    }
}

impl Deduper for CacheDeduper {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> BoxFuture<'a, monobank::Result<Claim>> {
        Box::pin(async move {
            if key.is_empty() {
                return Ok(Claim::Claimed(ClaimToken::random()?));
            }
            let names = Names::of(key);
            let lock = self.store.lock(&names.claim, lease);
            // The lock first, so that of two deliveries only one reads "not done" and
            // goes on.
            let taken = lock.acquire().await.map_err(|error| self.failed(error))?;
            let done = self.store.has(&names.done).await;
            if taken && !matches!(done, Ok(false)) {
                // Nothing will be processed under this claim. A failed release leaves it
                // to the lease.
                let _ = lock.release().await;
            }
            Ok(match (done.map_err(|error| self.failed(error))?, taken) {
                (true, _) => Claim::Done,
                (false, true) => Claim::Claimed(ClaimToken::new(lock.owner())),
                (false, false) => Claim::InProgress,
            })
        })
    }

    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank::Result<()>> {
        Box::pin(async move {
            if key.is_empty() {
                return Ok(());
            }
            self.store
                .put(&Names::of(key).done, true, self.window)
                .await
                .map_err(|error| self.failed(error))
        })
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a ClaimToken,
    ) -> BoxFuture<'a, monobank::Result<()>> {
        Box::pin(async move {
            if key.is_empty() {
                return Ok(());
            }
            let lock = self
                .store
                .restore_lock(&Names::of(key).claim, token.as_str());
            lock.release()
                .await
                .map(drop)
                .map_err(|error| self.failed(error))
        })
    }
}

/// The cache entries of one webhook. Two names: in Redis a value and a lock of one name
/// can be the same key.
struct Names {
    claim: String,
    done: String,
}

impl Names {
    fn of(key: &str) -> Self {
        let mut hash = String::with_capacity(64);
        for byte in Sha256::digest(key.as_bytes()) {
            // Writing to a `String` cannot fail.
            let _ = write!(hash, "{byte:02x}");
        }
        Self {
            claim: format!("monobank:webhook:claim:{hash}"),
            done: format!("monobank:webhook:done:{hash}"),
        }
    }
}

/// The store the provider's receivers deduplicate in, when the default cache store is one
/// that instances of the app can share: not the process's memory, and not `discard`, which
/// keeps nothing and takes no locks.
///
/// A `failover` store is resolved to its first store. It keeps locks there, but lets values
/// fall over to the next one, so a done key would not be where its claim is.
pub(crate) fn shared_store(cache: &Cache) -> Option<&str> {
    let mut name = &cache.default;
    // As many steps as there are stores, so that one that names itself ends too.
    for _ in 0..cache.stores.len() {
        match cache.stores.get(name) {
            Some(StoreConfig::Failover(failover)) => name = failover.stores.first()?,
            Some(StoreConfig::Memory | StoreConfig::Discard) | None => return None,
            Some(_) => return Some(name),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use laravel::config::cache::{Cache, StoreConfig};

    use std::time::Duration;

    use super::{CacheDeduper, shared_store};
    use monobank::webhook::{Claim, DEFAULT_LEASE, Deduper as _};

    fn cache(default: &str) -> Cache {
        let mut cache = Cache {
            default: default.into(),
            ..Cache::default()
        };
        cache
            .add_store("nothing", StoreConfig::Discard)
            .add_store("own", StoreConfig::custom("own"))
            .add_store("db-first", StoreConfig::failover(["database", "memory"]))
            .add_store(
                "memory-first",
                StoreConfig::failover(["memory", "database"]),
            )
            .add_store("nested", StoreConfig::failover(["db-first"]))
            .add_store("loop", StoreConfig::failover(["loop"]))
            .add_store("empty", StoreConfig::failover(Vec::<String>::new()));
        cache
    }

    /// The name of the store that holds both the locks and the done keys: a failover
    /// store's first, since only that one holds its locks.
    #[test]
    fn shared_stores() {
        for (name, store) in [
            ("database", "database"),
            ("redis", "redis"),
            ("own", "own"),
            ("db-first", "database"),
            ("nested", "database"),
        ] {
            assert_eq!(shared_store(&cache(name)), Some(store), "{name}");
        }
    }

    #[test]
    fn stores_of_one_process_or_of_none() {
        for name in [
            "memory",
            "nothing",
            "memory-first",
            "loop",
            "empty",
            "unset",
        ] {
            assert_eq!(shared_store(&cache(name)), None, "{name}");
        }
    }

    /// A booted app and its default store, in the process's memory.
    async fn memory() -> laravel::Application {
        let app = laravel::Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("CACHE_STORE", "memory")
            .create();
        app.boot().await.unwrap();
        app
    }

    fn deduper() -> CacheDeduper {
        CacheDeduper::new(laravel::cache::manager().default_store().unwrap())
    }

    /// The bank redelivers for about 11 minutes, so a shorter memory would run a
    /// redelivery again; zero would record nothing.
    #[laravel::test]
    async fn a_window_shorter_than_the_redeliveries_is_refused() {
        memory()
            .await
            .scope(async || {
                for window in [Duration::ZERO, Duration::from_secs(12 * 60 - 1)] {
                    assert!(deduper().window(window).is_err(), "{window:?}");
                }
                assert!(deduper().window(Duration::from_secs(12 * 60)).is_ok());
            })
            .await;
    }

    #[laravel::test]
    async fn a_done_key_is_forgotten_after_the_window() {
        memory()
            .await
            .scope(async || {
                let mut deduper = deduper();
                deduper.window = Duration::from_millis(100);
                deduper.confirm("tx").await.unwrap();
                let claim = deduper.claim("tx", DEFAULT_LEASE).await.unwrap();
                assert_eq!(claim, Claim::Done);
                laravel::task::sleep(Duration::from_millis(300)).await;
                let claim = deduper.claim("tx", DEFAULT_LEASE).await.unwrap();
                assert!(matches!(claim, Claim::Claimed(_)), "{claim:?}");
            })
            .await;
    }
}
