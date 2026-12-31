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
/// the receiver answers 503 (whether the bank delivers again depends on the API). Each failure also
/// logs one warning with the operation (`claim`, `confirm` or `release`), the store's
/// name and the class of the error (its type and, when an I/O error is anywhere in the
/// chain, its kind, such as `ConnectionRefused`), never the error's text, which may name a
/// host or hold a password. A receiver logs its own line beside it when confirming or
/// releasing fails, saying what happens to a redelivery. The error itself keeps its source, for a receiver's `on_rejected` hook.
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

    fn failed(&self, operation: Operation, error: laravel::Error) -> monobank::Error {
        let store = self.store.name();
        // The provider's receivers have no `on_rejected` hook and the routes keep the
        // error's source out of the Laravel log (#226), so this line is what an operator
        // sees of a failing store. Not the text: it may name a host or hold a password.
        tracing::warn!(
            operation = operation.as_str(),
            store,
            error_class = %error_class(&error),
            "the webhook deduper's cache store failed"
        );
        let error = error.context(format!("cache store `{store}`"));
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
            let taken = lock
                .acquire()
                .await
                .map_err(|error| self.failed(Operation::Claim, error))?;
            let done = self.store.has(&names.done).await;
            if taken && !matches!(done, Ok(false)) {
                // Nothing will be processed under this claim. A failed release leaves it
                // to the lease.
                let _ = lock.release().await;
            }
            let done = done.map_err(|error| self.failed(Operation::Claim, error))?;
            Ok(match (done, taken) {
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
                .map_err(|error| self.failed(Operation::Confirm, error))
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
                .map_err(|error| self.failed(Operation::Release, error))
        })
    }
}

/// Which call of the [`Deduper`] failed, as the log names it.
#[derive(Clone, Copy)]
enum Operation {
    Claim,
    Confirm,
    Release,
}

impl Operation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Claim => "claim",
            Self::Confirm => "confirm",
            Self::Release => "release",
        }
    }
}

/// What kind of failure a store's error is, for the log: the error's type and, when an I/O
/// error is anywhere in the chain, that error's kind. Never its text, which may name a host or hold a
/// password.
fn error_class(error: &laravel::Error) -> String {
    let kind = error
        .downcast_ref::<std::io::Error>()
        .or_else(|| {
            error
                .chain()
                .find_map(|cause| cause.downcast_ref::<std::io::Error>())
        })
        .map(std::io::Error::kind);
    match kind {
        Some(kind) => format!("{} ({kind:?})", error.type_name()),
        None => error.type_name().to_owned(),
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

    use super::{CacheDeduper, error_class, shared_store};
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

    /// Stands for a host and a password in a store's error.
    const SOURCE: &str = "cache.internal:6379 password=hunter2";

    fn io(kind: std::io::ErrorKind) -> std::io::Error {
        std::io::Error::new(kind, SOURCE)
    }

    /// An error of another type that an I/O error caused, as a database driver's.
    #[derive(Debug)]
    struct Driver(std::io::Error);

    impl std::fmt::Display for Driver {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "driver failed at {SOURCE}")
        }
    }

    impl std::error::Error for Driver {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    /// The type and the kind of an I/O error, and none of its text.
    #[test]
    fn the_class_of_an_io_error_is_its_type_and_kind() {
        let class = error_class(&laravel::Error::from(io(
            std::io::ErrorKind::ConnectionRefused,
        )));
        assert!(class.contains("io::error::Error"), "{class}");
        assert!(class.contains("ConnectionRefused"), "{class}");
        assert!(!class.contains(SOURCE), "{class}");
    }

    /// An I/O error deeper in the chain still gives its kind; the outer error gives the type.
    #[test]
    fn an_io_error_that_caused_another_gives_its_kind() {
        let error = laravel::Error::from(Driver(io(std::io::ErrorKind::TimedOut)))
            .context(format!("cache store at {SOURCE}"));
        let class = error_class(&error);
        assert!(class.contains("Driver"), "{class}");
        assert!(class.contains("TimedOut"), "{class}");
        assert!(!class.contains(SOURCE), "{class}");
    }

    /// An error with no I/O cause: its type only, never the message.
    #[test]
    fn a_message_gives_its_type_only() {
        let error = laravel::Error::msg(format!("could not reach {SOURCE}"));
        let class = error_class(&error);
        assert!(!class.is_empty());
        assert!(!class.contains(SOURCE), "{class}");
        assert!(!class.contains("could not reach"), "{class}");
        assert!(
            !class.contains('('),
            "no kind without an I/O error: {class}"
        );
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

    /// The cache keeps the app's time, which the test stops and moves.
    #[laravel::test]
    async fn a_done_key_is_forgotten_after_the_window() {
        const SECOND: Duration = Duration::from_secs(1);
        let app = memory().await;
        app.freeze_time();
        app.scope(async || {
            let window = CacheDeduper::MIN_WINDOW;
            let deduper = deduper().window(window).unwrap();
            deduper.confirm("tx").await.unwrap();
            app.travel(window - SECOND);
            let claim = deduper.claim("tx", DEFAULT_LEASE).await.unwrap();
            assert_eq!(claim, Claim::Done);
            app.travel(SECOND);
            let claim = deduper.claim("tx", DEFAULT_LEASE).await.unwrap();
            assert!(matches!(claim, Claim::Claimed(_)), "{claim:?}");
        })
        .await;
    }
}
