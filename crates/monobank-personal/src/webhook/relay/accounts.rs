//! Which accounts' events a relay passes on: the owner's, plus those listed.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use monobank_core::RetryClass;
use tokio::runtime::Handle;
use tokio::sync::OwnedMutexGuard;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout, timeout_at};

use super::notice::Untold;
use crate::client::Client;
use crate::client_info::{AccountId, ClientInfo};

/// The bank answers `/personal/client-info` once per 60 s.
const CLIENT_INFO_INTERVAL: Duration = Duration::from_secs(60);
/// How long after a delivery arrived it may still wait for the account list: the bank
/// hangs up after 5 s, and the key may have taken part of that already.
const ACCOUNTS_WAIT: Duration = Duration::from_secs(3);
/// How many ids known not to be the owner's are remembered.
const NOT_OWNER_LIMIT: usize = 1024;
/// How long a read of client-info may take. It does not end with the event or request
/// that asked for it.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// With less time left than this, an event starts no read: the answer would come too
/// late for it, and the next event, which has its 3 s, could not read for a minute.
const MIN_READ_TIME: Duration = Duration::from_millis(100);

/// The accounts whose events a relay passes on (maintainer, 2026-12-17).
pub(crate) enum Accounts {
    /// Every account the token's webhook carries ([`relay_any_account`]).
    ///
    /// [`relay_any_account`]: crate::webhook::ReceiverBuilder::relay_any_account
    Any,
    /// The listed ones, and with a bank source the owner's accounts and jars from
    /// client-info.
    Listed {
        extra: HashSet<String>,
        owner: Option<Arc<OwnerAccounts>>,
    },
}

impl Accounts {
    pub(crate) fn listed(extra: &[AccountId], owner: Option<Arc<OwnerAccounts>>) -> Self {
        Self::Listed {
            extra: extra.iter().map(|id| id.as_str().to_owned()).collect(),
            owner,
        }
    }

    /// Whose the event's account is, its `data.account` as the relay's filters read it. An
    /// event without a readable account (a type the SDK does not know yet, an `account`
    /// missing, repeated, not a string or empty) is passed on only with
    /// [`Accounts::Any`]. `arrived`: when the delivery came in.
    pub(crate) async fn whose(&self, account: Option<&str>, arrived: Instant) -> Whose {
        let Self::Listed { extra, owner } = self else {
            return Whose::Relayed;
        };
        let Some(account) = account.filter(|account| !account.is_empty()) else {
            return Whose::Other;
        };
        if extra.contains(account) {
            return Whose::Relayed;
        }
        match owner {
            Some(owner) => owner.whose(account, arrived).await,
            None => Whose::Other,
        }
    }
}

/// Whether the events of an account are passed on.
#[derive(Debug)]
pub(crate) enum Whose {
    /// The owner's, or listed.
    Relayed,
    /// Someone else's, or there is no account to tell.
    Other,
    /// It could not be told in time: not passed on, and the relay says so.
    Untold(Untold),
}

/// The owner's account and jar ids from client-info, fetched when an event names an
/// account not in the list and the bank's limit allows a call; and the owner's
/// `clientId`, which the HTTP API's account check compares tokens with. Both come from
/// the same reads, under the same limit of one a minute.
pub(crate) struct OwnerAccounts {
    client: Client,
    /// Never locked while a read runs, so what is known can be asked at any time.
    known: Arc<Mutex<Known>>,
    /// When the last read started. Locked while one runs: one at a time.
    last_read: Arc<tokio::sync::Mutex<Option<Instant>>>,
}

/// What the reads of client-info have told.
#[derive(Default)]
struct Known {
    ids: HashSet<String>,
    /// The owner's `clientId`, once a read has succeeded.
    client_id: Option<String>,
    /// Ids a read did not list although it started after their event arrived: an id
    /// never changes owner, so they are not read for again.
    not_owner: Recent,
    /// When the last read that told about accounts started.
    read_at: Option<Instant>,
}

impl OwnerAccounts {
    pub(crate) fn new(client: Client) -> Self {
        Self {
            client,
            known: Arc::default(),
            last_read: Arc::default(),
        }
    }

    /// The owner's `clientId`, read from client-info when no read has succeeded yet,
    /// under the same limit of one read a minute as the account rule; `None` when it
    /// could not be read.
    pub(crate) async fn client_id(&self) -> Option<String> {
        let known = || lock(&self.known).client_id.clone();
        if let Some(id) = known() {
            return Some(id);
        }
        let last = Arc::clone(&self.last_read).lock_owned().await;
        if let Some(id) = known() {
            return Some(id);
        }
        if too_soon(*last, Instant::now()) {
            return None;
        }
        let runtime = Handle::try_current().ok()?;
        let read = self.read(&runtime, last, || {
            tracing::warn!(
                "monobank relay: the owner's clientId could not be read from client-info; \
                 account tokens cannot be checked until a later read"
            );
        });
        // Also when it told nothing about accounts.
        let _ = read.await;
        known()
    }

    /// Whose `account` is. What is known is asked first, whatever the time and whether or
    /// not a read is running; for an account not known yet, client-info is read, or the
    /// read in progress waited for, until [`ACCOUNTS_WAIT`] after the event arrived.
    async fn whose(&self, account: &str, arrived: Instant) -> Whose {
        let known = || lock(&self.known).whose(account, arrived);
        if let Some(whose) = known() {
            return whose;
        }
        let Ok(runtime) = Handle::try_current() else {
            return Whose::Untold(Untold::ReadFailed(None));
        };
        let deadline = arrived + ACCOUNTS_WAIT;
        // One read at a time; the others wait for its list.
        let last = Arc::clone(&self.last_read).lock_owned();
        let last = timeout_at(deadline, last).await;
        // What a read just told counts, also when the time is over.
        if let Some(whose) = known() {
            return whose;
        }
        let Ok(last) = last else {
            return Whose::Untold(Untold::TimeOver);
        };
        let now = Instant::now();
        if too_soon(*last, now) {
            return Whose::Untold(Untold::JustRead);
        }
        if deadline.saturating_duration_since(now) < MIN_READ_TIME {
            return Whose::Untold(Untold::TimeOver);
        }
        // The warning about the event says why the read failed. When the event stopped
        // waiting before that, its warning says so.
        let read = self.read(&runtime, last, || {});
        let read = timeout_at(deadline, read).await;
        if let Some(whose) = known() {
            return whose;
        }
        Whose::Untold(match read {
            Err(_elapsed) => Untold::TimeOver,
            Ok(Ok(Ok(()))) => Untold::JustRead,
            Ok(Ok(Err(why))) => why,
            Ok(Err(_ended)) => Untold::ReadFailed(None),
        })
    }

    /// Reads client-info in a task of its own, which gives up after [`READ_TIMEOUT`]: a
    /// caller that stops waiting does not stop it, because the next read is a minute away
    /// and its answer decides about the events and tokens that come until then. `last` is
    /// free again once what it told is known. `failed` runs in the task when there was no
    /// answer to read. One request, never repeated: the bank allows one a minute.
    fn read(
        &self,
        runtime: &Handle,
        mut last: OwnedMutexGuard<Option<Instant>>,
        failed: impl FnOnce() + Send + 'static,
    ) -> JoinHandle<Result<(), Untold>> {
        let started = Instant::now();
        *last = Some(started);
        let client = self.client.clone();
        let known = Arc::clone(&self.known);
        runtime.spawn(async move {
            let _one_at_a_time = last;
            let failure = match timeout(READ_TIMEOUT, client_info(&client)).await {
                Ok(Ok(info)) => {
                    let told = lock(&known).remember(&info, started);
                    return if told {
                        Ok(())
                    } else {
                        Err(Untold::NoAccounts)
                    };
                }
                Ok(Err(error)) => Some(error),
                Err(_elapsed) => None,
            };
            failed();
            Err(Untold::ReadFailed(failure))
        })
    }
}

/// Client-info in one request, whatever the client's retry policy.
async fn client_info(client: &Client) -> monobank_core::Result<ClientInfo> {
    let call = crate::calls::client_info()?.map_request(|request| {
        // A call that is never repeated counts as one that changes something: its error
        // would say that the action may have been done.
        request
            .retry(RetryClass::Never)
            .changes_state("the call only reads")
    });
    client.send(call).await
}

/// Whether a read at `now` would come within the bank's minute after the `last` one.
fn too_soon(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|last| now.saturating_duration_since(last) < CLIENT_INFO_INTERVAL)
}

fn lock(known: &Mutex<Known>) -> MutexGuard<'_, Known> {
    // Nothing panics while it is held.
    known.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Known {
    /// Whose `account` is, of an event that came at `arrived`; `None` when no read has
    /// told it.
    fn whose(&mut self, account: &str, arrived: Instant) -> Option<Whose> {
        if self.ids.contains(account) {
            return Some(Whose::Relayed);
        }
        if self.not_owner.contains(account) {
            return Some(Whose::Other);
        }
        // A read that started before the event arrived may predate a jar made just now;
        // only a later one tells the id is someone else's.
        if self.read_at.is_some_and(|read_at| read_at >= arrived) {
            self.not_owner.insert(account);
            return Some(Whose::Other);
        }
        None
    }

    /// Keeps what a read of client-info that started at `started` told. Ids are only
    /// added: one that an answer leaves out (it was incomplete, a jar was closed) is
    /// still the owner's, and its events must not stop without a word.
    ///
    /// Returns whether it told about accounts. An answer without any (each client has
    /// one) proves of no id that it is someone else's.
    fn remember(&mut self, info: &ClientInfo, started: Instant) -> bool {
        let accounts = info.accounts.iter().map(|a| a.id.as_str());
        let jars = info.jars.iter().map(|j| j.id.as_str());
        self.ids.extend(accounts.chain(jars).map(str::to_owned));
        self.client_id = Some(info.client_id.as_str().to_owned());
        let told = !info.accounts.is_empty();
        if told {
            self.read_at = Some(started);
        }
        told
    }
}

/// A set of at most [`NOT_OWNER_LIMIT`] ids; the oldest goes first.
#[derive(Default)]
pub(super) struct Recent {
    ids: HashSet<String>,
    order: VecDeque<String>,
}

impl Recent {
    pub(super) fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    pub(super) fn insert(&mut self, id: &str) {
        if !self.ids.insert(id.to_owned()) {
            return;
        }
        self.order.push_back(id.to_owned());
        if self.order.len() > NOT_OWNER_LIMIT
            && let Some(oldest) = self.order.pop_front()
        {
            self.ids.remove(&oldest);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::{NOT_OWNER_LIMIT, OwnerAccounts, Recent, Untold, Whose};
    use crate::client::Client;

    #[test]
    fn the_set_keeps_the_newest_ids() {
        let mut recent = Recent::default();
        for n in 0..=NOT_OWNER_LIMIT {
            recent.insert(&format!("id{n}"));
        }
        recent.insert("id5");
        assert!(!recent.contains("id0"));
        assert!(recent.contains("id1"));
        assert!(recent.contains(&format!("id{NOT_OWNER_LIMIT}")));
        assert_eq!(recent.order.len(), NOT_OWNER_LIMIT);
        assert_eq!(recent.ids.len(), NOT_OWNER_LIMIT);
    }

    async fn bank() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/personal/client-info"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "clientId": "c1", "name": "N", "permissions": "psfj",
                "accounts": [{
                    "id": "mine", "sendId": "s", "balance": 0, "creditLimit": 0,
                    "type": "black", "currencyCode": 980, "cashbackType": "UAH",
                    "maskedPan": [], "iban": "UA733220010000026201234567890"
                }],
                "jars": []
            })))
            .mount(&server)
            .await;
        server
    }

    fn owner(server: &MockServer) -> OwnerAccounts {
        OwnerAccounts::new(
            Client::builder("token")
                .base_url(server.uri())
                .retry(monobank_core::RetryPolicy::none())
                .build()
                .unwrap(),
        )
    }

    async fn reads(server: &MockServer) -> usize {
        server.received_requests().await.unwrap().len()
    }

    #[tokio::test]
    async fn an_id_a_later_read_did_not_list_is_not_read_for_again() {
        let server = bank().await;
        let owner = owner(&server);
        assert!(matches!(
            owner.whose("someone", Instant::now()).await,
            Whose::Other
        ));
        assert_eq!(reads(&server).await, 1);
        // Remembered: no read, even once the bank's minute has passed.
        *owner.last_read.lock().await = None;
        assert!(matches!(
            owner.whose("someone", Instant::now()).await,
            Whose::Other
        ));
        assert_eq!(reads(&server).await, 1);
        assert!(matches!(
            owner.whose("mine", Instant::now()).await,
            Whose::Relayed
        ));
        assert_eq!(reads(&server).await, 1);
    }

    #[tokio::test]
    async fn an_id_a_read_from_before_its_event_did_not_list_is_not_remembered() {
        let server = bank().await;
        let owner = owner(&server);
        // The event "arrived" after the read started: the jar may be newer than it.
        let later = Instant::now() + Duration::from_secs(1);
        assert!(matches!(
            owner.whose("new-jar", later).await,
            Whose::Untold(Untold::JustRead)
        ));
        assert!(!super::lock(&owner.known).not_owner.contains("new-jar"));
        *owner.last_read.lock().await = None;
        assert!(matches!(
            owner.whose("new-jar", Instant::now()).await,
            Whose::Other
        ));
        assert_eq!(reads(&server).await, 2);
    }
}
