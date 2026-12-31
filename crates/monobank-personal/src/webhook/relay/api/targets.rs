//! Targets registered over HTTP: the slot rules of `relay/1`, the validation `GET`, the
//! bank-compatible `POST /personal/webhook` and `GET /personal/client-info`, and
//! `/relay/v1/targets`.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use serde::Serialize;
use serde_json::value::RawValue;
use tokio::time::Instant;

use super::super::address::{UrlRefusal, check_target_url, same_url};
use super::super::deliver::GetFailure;
use super::super::filter::Filter;
use super::super::mailbox::Mailboxes;
use super::super::notice::RefusedBy;
use super::super::{Registration, Target, TargetId, TargetOwner, TargetUrl};
use super::body::{TargetFields, read_target_fields};
use super::checklimit::CheckTurn;
use super::credentials::Credential;
use super::keys::{KeyError, KeyId, KeyMap, KeyStore};
use super::state::StoredTarget;
use super::{Answer, Api, Refusal};

/// Paths of the endpoints for targets. The first two are the bank's own, so a program
/// sets its webhook at a relay as it does at the bank.
pub(super) const PATH_WEBHOOK: &str = "/personal/webhook";
pub(super) const PATH_CLIENT_INFO: &str = "/personal/client-info";
pub(super) const PATH_TARGETS: &str = "/relay/v1/targets";

/// How many targets a relay holds unless [`RelayApi::max_targets`](super::RelayApi::max_targets)
/// says otherwise, the static ones included.
pub const DEFAULT_MAX_TARGETS: usize = 256;
/// How long a target registered over HTTP, or adopted, may go without a success unless
/// [`RelayApi::failure_ttl`](super::RelayApi::failure_ttl) says otherwise.
pub const DEFAULT_FAILURE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// How long `Retry-After` says to wait when the account's client-info is not there.
const PROFILE_RETRY: Duration = Duration::from_secs(5);

/// What the options say about targets.
#[derive(Clone)]
pub(crate) struct TargetRules {
    /// The ingress URL as given: refused as a target.
    pub(super) ingress: String,
    pub(super) allow_private: bool,
    pub(super) max_targets: usize,
    pub(super) failure_ttl: Duration,
    /// The byte cap of the mailboxes of devices that pull.
    pub(super) max_pull_bytes: usize,
    /// Whether the options have the admin secret and the account check: without them
    /// the targets of the admin, or of the account, are held back.
    pub(super) has_admin: bool,
    pub(super) has_check: bool,
}

impl std::fmt::Debug for TargetRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TargetRules")
            .field("ingress", &super::super::masked_url(&self.ingress))
            .field("allow_private", &self.allow_private)
            .field("max_targets", &self.max_targets)
            .field("failure_ttl", &self.failure_ttl)
            .field("has_admin", &self.has_admin)
            .field("has_check", &self.has_check)
            .field("max_pull_bytes", &self.max_pull_bytes)
            .finish()
    }
}

impl TargetRules {
    /// Checks a URL that `owner` registers: sent over HTTP, or the bank's webhook to
    /// adopt.
    pub(super) fn check_url(&self, owner: &TargetOwner, raw: &str) -> Result<(), Refusal> {
        match check_target_url(raw, &self.ingress, owner.privileged() && self.allow_private) {
            Ok(()) => Ok(()),
            Err(UrlRefusal::Bad(why)) => Err(Refusal::bad_request(why)),
            Err(UrlRefusal::Forbidden(why)) => Err(address_forbidden(why)),
        }
    }
}

/// Why a change of targets failed.
#[derive(Debug)]
pub(super) enum TargetError {
    Refused(Refusal),
    Key(KeyError),
    /// The answer of `place` changed since it was asked before the change: the URL has
    /// to be validated after all.
    ValidateFirst,
}

impl From<KeyError> for TargetError {
    fn from(error: KeyError) -> Self {
        Self::Key(error)
    }
}

impl From<Refusal> for TargetError {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}

impl From<TargetError> for Refusal {
    fn from(error: TargetError) -> Self {
        match error {
            TargetError::Refused(refusal) => refusal,
            TargetError::Key(error) => error.into(),
            // Never left to the caller: `add_target` validates and tries again.
            TargetError::ValidateFirst => check_failed(),
        }
    }
}

// The errors about targets. None quotes a URL, nor anything a target answered.

fn no_target() -> Refusal {
    Refusal::new(StatusCode::NOT_FOUND, "NOT_FOUND", "no such target")
}

pub(super) fn key_full() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "KEY_FULL",
        "the key has as many targets as it may",
    )
}

pub(super) fn too_many_targets() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "TOO_MANY_TARGETS",
        "the relay holds as many targets as it may",
    )
}

fn owner_gone() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "FORBIDDEN",
        "the relay's options no longer have the credential of the target's owner",
    )
}

fn out_of_scope() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "OUT_OF_SCOPE",
        "no event can pass both the filter and the key's scope",
    )
}

pub(super) fn check_failed() -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "TARGET_CHECK_FAILED",
        "the target did not answer a GET with 200 within 5 seconds",
    )
}

pub(super) fn address_forbidden(why: &'static str) -> Refusal {
    Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "TARGET_ADDRESS_FORBIDDEN",
        why,
    )
}

/// A URL the address rules take and the HTTP client cannot (a host name it refuses, such
/// as broken punycode): no `GET` could reach it, as in go-monobank-sdk, where the dial
/// fails.
fn unusable_url() -> Refusal {
    check_failed()
}

impl Credential {
    /// The credential as the owner of targets.
    pub(super) fn owner(&self) -> TargetOwner {
        match self {
            Self::Key(key) => TargetOwner::Key(key.id.clone()),
            Self::Account(_) => TargetOwner::Account,
            Self::Admin => TargetOwner::Admin,
        }
    }

    /// Whether it may see and change `registration`.
    fn owns(&self, registration: &Registration) -> bool {
        self.manages() || registration.owner == self.owner()
    }
}

impl KeyStore {
    /// How many slots `owner` has, 0 for no limit.
    fn slot_limit(map: &KeyMap, owner: &TargetOwner) -> usize {
        match owner {
            TargetOwner::Account => 1,
            TargetOwner::Key(id) => map.keys.get(id).map_or(0, |key| {
                usize::try_from(key.meta.max_targets).unwrap_or(usize::MAX)
            }),
            _ => 0,
        }
    }

    /// Why the options, or the slots of its owner, do not allow `targets[i]`; `None`
    /// when they do. The targets before it come first where there are too many.
    pub(super) fn not_allowed(
        &self,
        map: &KeyMap,
        targets: &[Registration],
        i: usize,
    ) -> Option<Refusal> {
        let registration = targets.get(i)?;
        let owner = &registration.owner;
        if (*owner == TargetOwner::Account && !self.rules.has_check)
            || (*owner == TargetOwner::Admin && !self.rules.has_admin)
        {
            return Some(owner_gone());
        }
        if *owner != TargetOwner::Static
            && let Err(refusal) = self.rules.check_url(owner, registration.target.url().raw())
        {
            return Some(refusal);
        }
        // A safeguard: `check_url` above refuses such a URL first.
        if !registration.target.url().is_usable() {
            return Some(Refusal::bad_request("the target's URL cannot be used"));
        }
        let limit = Self::slot_limit(map, owner);
        if registration.slot && limit > 0 {
            let used = targets
                .iter()
                .take(i)
                .filter(|before| before.owner == *owner && before.slot)
                .count();
            if used >= limit {
                return Some(key_full());
            }
        }
        if i >= self.rules.max_targets {
            return Some(too_many_targets());
        }
        None
    }

    /// Checks that `owner` may use `filter` (`None`: none was sent).
    fn check_filter(
        map: &KeyMap,
        owner: &TargetOwner,
        filter: Option<&Filter>,
        now: i64,
    ) -> Result<(), Refusal> {
        let TargetOwner::Key(id) = owner else {
            return Ok(());
        };
        let key = map
            .keys
            .get(id)
            .filter(|key| !key.expired(now))
            .ok_or_else(Refusal::forbidden)?;
        match filter {
            Some(filter) if filter.is_disjoint(&key.meta.scope) => Err(out_of_scope()),
            _ => Ok(()),
        }
    }

    /// Where `registration` goes in `targets`: over the one at the index, or at the end
    /// for `None`; and whether its URL has to be validated first. It follows the slot
    /// rules of `relay/1`.
    fn place(
        &self,
        map: &KeyMap,
        targets: &[Registration],
        registration: &Registration,
        filter: Option<&Filter>,
        now: i64,
    ) -> Result<(Option<usize>, bool), Refusal> {
        Self::check_filter(map, &registration.owner, filter, now)?;
        let raw = registration.target.url().raw();
        let limit = if registration.slot {
            Self::slot_limit(map, &registration.owner)
        } else {
            0
        };
        let mut used = 0;
        let mut single = None;
        for (i, other) in targets.iter().enumerate() {
            if other.owner != registration.owner || other.slot != registration.slot {
                continue;
            }
            used += 1;
            single = single.or(Some(i));
            if same_url(raw, other.target.url().raw()) {
                // One slot is set again as at the bank, with a GET; so is a webhook
                // adopted again. With more slots only the filter changes.
                return Ok((
                    Some(i),
                    limit == 1 || registration.owner == TargetOwner::Adopted,
                ));
            }
        }
        if limit > 0 && used >= limit {
            // A file may hold more slots than its key may have. With one slot the
            // single target is replaced; with more the key is full.
            return match single {
                Some(i) if limit == 1 => Ok((Some(i), true)),
                _ => Err(key_full()),
            };
        }
        let live = targets.iter().filter(|other| map.live(other, now)).count();
        if live >= self.rules.max_targets {
            return Err(too_many_targets());
        }
        Ok((None, true))
    }

    /// Makes one change of the targets somebody asked for: refused once
    /// `Relay::shutdown` was called. `edit` gets a copy of the list and returns it
    /// changed; the change is in memory only once the state file has it, and an error
    /// leaves everything as it was.
    pub(super) async fn change_targets<T, F>(self: &Arc<Self>, edit: F) -> Result<T, TargetError>
    where
        T: Send + 'static,
        F: FnOnce(&Self, &KeyMap, Vec<Registration>) -> Result<(Vec<Registration>, T), TargetError>
            + Send
            + 'static,
    {
        self.change(move |store, warnings| {
            if store.stopping() {
                return Err(TargetError::Key(KeyError::ShuttingDown));
            }
            store.apply_targets(edit, warnings)
        })
        .await
    }

    /// [`change_targets`](Self::change_targets) with the change lock held, for the
    /// relay's own changes too.
    fn apply_targets<T, F>(&self, edit: F, warnings: &mut Vec<io::Error>) -> Result<T, TargetError>
    where
        F: FnOnce(&Self, &KeyMap, Vec<Registration>) -> Result<(Vec<Registration>, T), TargetError>,
    {
        let (next, done, removed) = {
            let mut map = self.write();
            map.drop_expired(self.now());
            let targets = map.targets.clone();
            let (next, done) = edit(self, &map, targets)?;
            // The targets this change removes queue but send nothing until it is saved:
            // then they are closed, and after a failed save they send what came. One
            // that another URL replaces is not held: it sends until the commit, or what
            // comes during a save that succeeds would reach neither URL.
            let removed: Vec<Arc<Target>> = map
                .targets
                .iter()
                .enumerate()
                .filter(|(i, before)| !listed(&next, before) && !replaced(&map.targets, &next, *i))
                .map(|(_, before)| Arc::clone(&before.target))
                .collect();
            (next, done, Held::new(removed))
        };
        // `removed` releases them on every way out but a commit, a panic in the save
        // included.
        self.save(None, Some(&next), warnings)?;
        removed.keep();
        Self::publish(&mut self.write(), next);
        Ok(done)
    }

    /// Puts `next` in place of the targets, and tells the queues.
    fn publish(map: &mut KeyMap, next: Vec<Registration>) {
        let mut next = next;
        // The write that saved `next` saved the revocation of these keys too.
        next.retain(|registration| match &registration.owner {
            TargetOwner::Key(id) => map.keys.contains_key(id) || map.revoked.contains_key(id),
            _ => true,
        });
        for before in &map.targets {
            if !listed(&next, before) {
                map.notices.add(before.target.close(true));
            }
        }
        for registration in &next {
            // A target its key added while the key's revocation waits to be saved: held
            // like the key's others, which the revocation held when it began, so it
            // sends nothing meanwhile and a failed save releases it with them.
            if !listed(&map.targets, registration)
                && let TargetOwner::Key(id) = &registration.owner
                && map.revoked.contains_key(id)
            {
                registration.target.hold();
            }
        }
        for registration in &mut next {
            if registration.recovered {
                registration.recovered = false;
                registration.target.forgive();
            }
            let was_off = map
                .targets
                .iter()
                .find(|before| Arc::ptr_eq(&before.target, &registration.target))
                .map(Registration::off);
            match (registration.off(), was_off) {
                (true, Some(false) | None) => {
                    map.notices.add(registration.target.close(false));
                }
                (false, Some(true)) => registration.target.reopen(),
                _ => {}
            }
        }
        map.targets = next;
    }

    /// The targets there are now; with `live`, without those of a key that has expired
    /// or is being revoked.
    pub(crate) fn registrations(&self, live: bool) -> Vec<Registration> {
        let now = self.now();
        let map = self.read();
        map.targets
            .iter()
            .filter(|registration| !live || map.live(registration, now))
            .cloned()
            .collect()
    }

    /// Whether `registration` gets the event `raw` now.
    fn passes(
        map: &KeyMap,
        registration: &Registration,
        raw: &super::super::RawEvent<'_>,
        now: i64,
    ) -> bool {
        // `queues`, not `live`: a target whose key's revocation is being saved keeps
        // queueing (it is held, and sends nothing).
        !registration.off()
            && map.queues(registration, now)
            && Self::refused(map, registration, raw).is_none()
    }

    /// What does not let the event `raw` through to `registration`: its own filter, then
    /// the scope of its key.
    fn refused(
        map: &KeyMap,
        registration: &Registration,
        raw: &super::super::RawEvent<'_>,
    ) -> Option<RefusedBy> {
        if !registration.filter.matches_raw(raw) {
            return Some(RefusedBy::Filter);
        }
        let key = registration.owner.key();
        key.and_then(|id| map.held_or_revoking(id))
            .is_some_and(|key| !key.meta.scope.matches_raw(raw))
            .then_some(RefusedBy::Key)
    }

    /// Gives `then` the targets that get the event `raw` now, and the mailboxes with the
    /// keys whose mailbox wants it. The keys and targets are locked until it returns: a
    /// change is published before all of it or after.
    pub(crate) fn with_wanted<T>(
        &self,
        raw: &super::super::RawEvent<'_>,
        then: impl FnOnce(Vec<&Arc<Target>>, &Mailboxes, &[KeyId]) -> T,
    ) -> T {
        let now = self.now();
        let map = self.read();
        let targets = map
            .targets
            .iter()
            .filter(|registration| Self::passes(&map, registration, raw, now))
            .map(|registration| &registration.target)
            .collect();
        then(targets, &map.mailboxes, &Self::pull_keys(&map, raw, now))
    }

    /// Whether `target` gets the event in `body` now: asked before each attempt, as a
    /// retry may be due after the key was revoked or the target changed.
    pub(crate) fn still_gets(&self, target: &Arc<Target>, body: &[u8]) -> Gets {
        let raw = super::super::RawEvent::from_body(body);
        let now = self.now();
        let map = self.read();
        let Some(registration) = map
            .targets
            .iter()
            .find(|registration| Arc::ptr_eq(&registration.target, target))
        else {
            return Gets::Gone;
        };
        let key = registration.owner.key();
        if key
            .and_then(|id| map.held_or_revoking(id))
            .is_some_and(|key| key.expired(now))
        {
            Gets::KeyExpired
        } else if registration.off() || !map.queues(registration, now) {
            Gets::Gone
        } else {
            Self::refused(&map, registration, &raw).map_or(Gets::Yes, Gets::No)
        }
    }

    /// Forgets the expired keys and drops the queues of their targets, `target` among
    /// them, as the next change would: nothing runs at the moment a key expires, so the
    /// first delivery due after it asks for this. `target` is held from the call on.
    ///
    /// It waits for the change being saved, so a new expiry on its way to the file wins:
    /// `target` is then released and sends what it queued. Nothing is saved: the file
    /// drops an expired key when it is loaded, or with the next change.
    pub(crate) fn remove_expired(
        self: Arc<Self>,
        target: &Arc<Target>,
    ) -> impl Future<Output = ()> + Send + 'static {
        let held = Held::new(vec![Arc::clone(target)]);
        async move {
            // Released last, also when this task is dropped while it waits.
            let _held = held;
            self.drop_expired_now().await;
        }
    }

    pub(crate) fn failure_ttl(&self) -> Duration {
        self.rules.failure_ttl
    }

    /// Removes `target` if it has had no success for the failure TTL and enough events
    /// failed.
    pub(crate) async fn remove_failing(self: Arc<Self>, target: Arc<Target>) {
        let host = target.url().host().to_owned();
        let removed = self
            .change(move |store, warnings| {
                if store.closed() {
                    return Ok(false);
                }
                let ttl = store.rules.failure_ttl;
                store.apply_targets(
                    move |store, _map, mut targets| {
                        let failing = target.failed_for_good(ttl, store.now());
                        let before = targets.len();
                        targets.retain(|registration| {
                            !(failing && Arc::ptr_eq(&registration.target, &target))
                        });
                        let removed = targets.len() != before;
                        Ok((targets, removed))
                    },
                    warnings,
                )
            })
            .await;
        match removed {
            Ok(true) => tracing::warn!(
                host = host.as_str(),
                ttl_secs = self.rules.failure_ttl.as_secs(),
                "monobank relay: a target was removed: every delivery failed for the failure TTL, \
                 of at least three events"
            ),
            Ok(false) => {}
            Err(error) => warn_unsaved(&error),
        }
    }

    /// Saves when a target began to fail or stopped, so that a restart does not start
    /// the count of the failure TTL again.
    pub(crate) async fn save_health(self: Arc<Self>) {
        if self.file.is_none() {
            return;
        }
        let saved = self
            .change(|store, warnings| {
                if store.closed() {
                    return Ok(());
                }
                store.save(None, None, warnings)
            })
            .await;
        if let Err(error) = saved {
            warn_unsaved(&TargetError::Key(error));
        }
    }

    /// Puts the static targets, then those of the state file, in the list; the keys are
    /// loaded already. A stored target that the options no longer allow, or whose URL no
    /// longer passes the checks, is held back, not dropped, with a warning: a wrong
    /// option or a stricter check must not lose somebody's registration, nor keep the
    /// relay from starting. `sender` gives the client of a
    /// target by its owner.
    pub(super) fn restore(
        &self,
        statics: &[Registration],
        stored: Vec<StoredTarget>,
        sender: impl Fn(&TargetOwner) -> super::super::Sender,
    ) -> Result<(), String> {
        let mut map = self.write();
        map.targets = statics.to_vec();
        for (n, row) in stored.into_iter().enumerate() {
            let invalid = |why: &str| format!("target {n}: {why}");
            let id = TargetId::parse(&row.id)
                .filter(|id| map.targets.iter().all(|other| other.target.id() != id))
                .ok_or_else(|| invalid("the field \"id\" is not a target id, or appears twice"))?;
            let owner = TargetOwner::parse_stored(&row.owner)
                .ok_or_else(|| invalid("the field \"owner\" is not a key in the file"))?;
            match &owner {
                TargetOwner::Adopted if row.slot => {
                    return Err(invalid("an adopted target has no slot"));
                }
                TargetOwner::Key(key) if !map.keys.contains_key(key) || !row.slot => {
                    return Err(invalid("the field \"owner\" is not a key in the file"));
                }
                _ => {}
            }
            if map.targets.iter().any(|other| {
                other.owner == owner
                    && other.slot == row.slot
                    && same_url(&row.url, other.target.url().raw())
            }) {
                return Err(invalid("its owner has the URL twice"));
            }
            let url = TargetUrl::stored(row.url);
            let target = Target::registered(id, url, sender(&owner));
            target.set_health(row.last_success_at, row.failing_since);
            map.targets.push(Registration {
                target: Arc::new(target),
                owner,
                slot: row.slot,
                paused: row.paused,
                held_back: false,
                created: row.created_at,
                filter: row.filter,
                revision: 0,
                recovered: false,
            });
            let last = map.targets.len() - 1;
            if let Some(refusal) = self.not_allowed(&map, &map.targets, last)
                && let Some(registration) = map.targets.get_mut(last)
            {
                registration.held_back = true;
                tracing::warn!(
                    target_id = registration.target.id().as_str(),
                    owner = registration.owner.as_str(),
                    why = &*refusal.text,
                    "monobank relay: a target of the state file is paused: its URL or the \
                     options no longer allow it"
                );
            }
            if let Some(registration) = map.targets.get(last) {
                registration.target.set_paused(registration.off());
            }
        }
        Ok(())
    }
}

/// Whether a target gets an event now: [`KeyStore::still_gets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gets {
    Yes,
    /// Its filter or its key's scope does not let the event through.
    No(RefusedBy),
    /// It was removed or paused.
    Gone,
    /// Its key has expired. The target is there until the next change, or
    /// [`KeyStore::remove_expired`].
    KeyExpired,
}

/// Whether `list` has the target of `registration`.
fn listed(list: &[Registration], registration: &Registration) -> bool {
    list.iter()
        .any(|other| Arc::ptr_eq(&other.target, &registration.target))
}

/// Whether the change from `targets` to `next` puts a new target in the place of
/// `targets[i]`: another URL in the same slot of the same owner. A replacement keeps the
/// place in the list, and a change that removes targets adds none.
fn replaced(targets: &[Registration], next: &[Registration], i: usize) -> bool {
    match (targets.get(i), next.get(i)) {
        (Some(before), Some(after)) => {
            before.owner == after.owner && before.slot == after.slot && !listed(targets, after)
        }
        _ => false,
    }
}

/// Targets held while the change that removes them is saved: released when dropped,
/// unless [`keep`](Self::keep) says the change committed (they are closed then).
struct Held(Vec<Arc<Target>>);

impl Held {
    fn new(targets: Vec<Arc<Target>>) -> Self {
        for target in &targets {
            target.hold();
        }
        Self(targets)
    }

    /// The change committed: the targets stay held until they are closed.
    fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        for target in &self.0 {
            if let Some(notice) = target.release() {
                notice.write();
            }
        }
    }
}

/// Logs a change of the relay's own that could not be saved.
fn warn_unsaved(error: &TargetError) {
    let cause = match error {
        TargetError::Key(error) => std::error::Error::source(error).map(ToString::to_string),
        _ => None,
    };
    tracing::warn!(
        error = cause.as_deref().unwrap_or("none"),
        "monobank relay: a change of the targets could not be saved in the state file"
    );
}

/// A target in the answers of `/relay/v1/targets`.
#[derive(Serialize)]
struct TargetAnswer {
    #[serde(flatten)]
    stored: StoredTarget,
    queued: usize,
    dropped: u64,
}

impl TargetAnswer {
    fn of(registration: &Registration) -> Self {
        let mut stored = StoredTarget::of(registration);
        stored.slot = false;
        stored.paused = registration.off();
        let (queued, _, _, dropped) = registration.target.counters();
        Self {
            stored,
            queued,
            dropped,
        }
    }
}

impl Api {
    /// A target of `owner` for `raw`, which it does not check (see
    /// [`TargetRules::check_url`]). Targets of the account and the admin have a client
    /// of their own, so a connection it opened to a private address is never used for
    /// the target of a key.
    fn new_target(&self, owner: &TargetOwner, raw: &str) -> Result<Arc<Target>, Refusal> {
        let url = TargetUrl::registered(raw).ok_or_else(unusable_url)?;
        let id = TargetId::random().map_err(|error| Refusal::from(KeyError::State(error)))?;
        Ok(Arc::new(Target::registered(
            id,
            url,
            self.sender_for(owner),
        )))
    }

    pub(super) fn sender_for(&self, owner: &TargetOwner) -> super::super::Sender {
        if owner.privileged() {
            self.privileged.clone()
        } else {
            self.strict.clone()
        }
    }

    /// Sends `target` the validation `GET`, within the limits on them.
    async fn validate(&self, owner: &TargetOwner, target: &Target) -> Result<(), Refusal> {
        let _turn =
            CheckTurn::begin(&self.checks, owner.as_str(), Instant::now()).map_err(|wait| {
                Refusal::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "RATE_LIMITED",
                    "too many URLs to validate; try again later",
                )
                .waiting(wait)
            })?;
        let sender = target.sender.as_ref().unwrap_or(&self.strict);
        match sender.validate(target.url()).await {
            Ok(()) => Ok(()),
            Err(GetFailure::Forbidden) => Err(address_forbidden(
                "the target's host has an address that is not globally reachable",
            )),
            Err(GetFailure::Failed) => Err(check_failed()),
        }
    }

    /// Registers `raw` for `owner`, with `filter` when one was sent. Returns the
    /// registration, and what it replaced when that has the same URL.
    pub(super) async fn add_target(
        &self,
        owner: TargetOwner,
        raw: &str,
        slot: bool,
        filter: Option<Filter>,
    ) -> Result<(Registration, Option<Registration>), TargetError> {
        self.keys.rules.check_url(&owner, raw)?;
        let target = self.new_target(&owner, raw)?;
        let registration = Registration {
            target: Arc::clone(&target),
            owner: owner.clone(),
            slot,
            paused: false,
            held_back: false,
            created: self.keys.now(),
            filter: filter.clone().unwrap_or_default(),
            revision: 0,
            recovered: false,
        };
        let mut validate = {
            let map = self.keys.read();
            self.keys
                .place(
                    &map,
                    &map.targets,
                    &registration,
                    filter.as_ref(),
                    self.keys.now(),
                )?
                .1
        };
        let mut validated = false;
        loop {
            if validate && !validated {
                // No lock is held: it takes up to 5 s, and everything it depends on is
                // checked again below.
                self.validate(&owner, &target).await?;
                validated = true;
            }
            let registration = registration.clone();
            let filter = filter.clone();
            let raw = raw.to_owned();
            let done = self
                .keys
                .change_targets(move |store, map, mut targets| {
                    let now = store.now();
                    let (at, needed) =
                        store.place(map, &targets, &registration, filter.as_ref(), now)?;
                    if needed && !validated {
                        return Err(TargetError::ValidateFirst);
                    }
                    let Some(i) = at else {
                        targets.push(registration.clone());
                        return Ok((targets, (registration, None)));
                    };
                    let mut before = None;
                    let mut added = registration.clone();
                    if let Some(old) = targets.get(i)
                        && same_url(&raw, old.target.url().raw())
                    {
                        before = Some(old.clone());
                        added = old.clone().again(filter.as_ref(), validated);
                    }
                    let held_back = targets.get(i).is_some_and(|old| old.held_back);
                    if let Some(slot) = targets.get_mut(i) {
                        *slot = added.clone();
                    }
                    // The place may be one that a target held back at start has. A
                    // program that sets its webhook again must not be told 200 and then
                    // get nothing: it is allowed now, or refused as a new one.
                    if Arc::ptr_eq(&added.target, &registration.target) || held_back {
                        if let Some(refusal) = store.not_allowed(map, &targets, i) {
                            return Err(refusal.into());
                        }
                        if let Some(slot) = targets.get_mut(i) {
                            if slot.held_back {
                                slot.held_back = false;
                                slot.recovered = slot.recovered || !slot.paused;
                            }
                            added = slot.clone();
                        }
                    }
                    Ok((targets, (added, before)))
                })
                .await;
            match done {
                Err(TargetError::ValidateFirst) => validate = true,
                done => return done,
            }
        }
    }

    /// Changes the target with the id `id` that `credential` may see, or removes it.
    async fn edit_target(
        &self,
        credential: &Credential,
        id: &str,
        edit: TargetFields,
        remove: bool,
    ) -> Result<Option<Registration>, TargetError> {
        let credential = credential.clone();
        let id = id.to_owned();
        self.keys
            .change_targets(move |store, map, mut targets| {
                let now = store.now();
                let i = targets
                    .iter()
                    .position(|registration| {
                        registration.target.id().as_str() == id
                            && credential.owns(registration)
                            && map.live(registration, now)
                    })
                    .ok_or_else(no_target)?;
                if remove {
                    targets.remove(i);
                    return Ok((targets, None));
                }
                let owner = targets
                    .get(i)
                    .map(|r| r.owner.clone())
                    .ok_or_else(no_target)?;
                KeyStore::check_filter(map, &owner, edit.filter.as_ref(), now)?;
                let held_back = targets.get(i).is_some_and(|r| r.held_back);
                if edit.paused == Some(false)
                    && held_back
                    && let Some(refusal) = store.not_allowed(map, &targets, i)
                {
                    return Err(refusal.into());
                }
                let registration = targets.get_mut(i).ok_or_else(no_target)?;
                if let Some(filter) = edit.filter {
                    registration.filter = filter;
                }
                if let Some(paused) = edit.paused {
                    registration.recovered = registration.off() && !paused;
                    registration.paused = paused;
                    registration.held_back = registration.held_back && paused;
                }
                registration.revision += 1;
                let edited = registration.clone();
                Ok((targets, Some(edited)))
            })
            .await
    }

    /// `POST /personal/webhook`: fills the credential's slot, or for an empty URL empties
    /// its slots.
    pub(super) async fn set_webhook(&self, credential: &Credential, body: &[u8]) -> Answer {
        let fields = match read_target_fields(body, &["webHookUrl", "filter"]) {
            Ok(fields) => fields,
            Err(error) => return Answer::Refused(error.into()),
        };
        let Some(url) = fields.url else {
            return Answer::Refused(Refusal::bad_request("the field \"webHookUrl\" is missing"));
        };
        let owner = credential.owner();
        let done = if url.is_empty() {
            self.keys
                .change_targets(move |_, _, mut targets| {
                    targets
                        .retain(|registration| !(registration.slot && registration.owner == owner));
                    Ok((targets, ()))
                })
                .await
        } else {
            self.add_target(owner, &url, true, fields.filter)
                .await
                .map(|_| ())
        };
        match done {
            Ok(()) => Answer::Empty,
            Err(error) => Answer::Refused(error.into()),
        }
    }

    /// `GET /personal/client-info`: what a monobank SDK reads to tell where its webhook
    /// points.
    pub(super) fn client_info(&self, credential: &Credential) -> Answer {
        let owner = credential.owner();
        let hook = self
            .keys
            .registrations(true)
            .into_iter()
            .find(|registration| registration.slot && registration.owner == owner)
            .map(|registration| registration.target.url().raw().to_owned())
            .unwrap_or_default();
        match credential {
            Credential::Account(profile) => {
                match profile
                    .as_ref()
                    .and_then(|p| with_webhook(p.bytes(), &hook))
                {
                    Some(body) => Answer::Json(body),
                    None => Answer::Refused(
                        Refusal::new(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "BANK_UNAVAILABLE",
                            "the bank's client-info could not be read; try again later",
                        )
                        .waiting(PROFILE_RETRY),
                    ),
                }
            }
            Credential::Key(key) => synthetic_client_info(key.id.as_str(), &key.name, &hook),
            Credential::Admin => synthetic_client_info("admin", "admin", &hook),
        }
    }

    /// `GET /relay/v1/targets`: the targets `credential` may see.
    pub(super) fn list_targets(&self, credential: &Credential) -> Answer {
        let targets: Vec<TargetAnswer> = self
            .keys
            .registrations(true)
            .iter()
            .filter(|registration| credential.owns(registration))
            .map(TargetAnswer::of)
            .collect();
        Answer::json(&serde_json::json!({ "targets": targets }))
    }

    /// `POST /relay/v1/targets`: a target of the account or the admin that takes no
    /// slot.
    pub(super) async fn post_target(&self, credential: &Credential, body: &[u8]) -> Answer {
        let fields = match read_target_fields(body, &["url", "filter"]) {
            Ok(fields) => fields,
            Err(error) => return Answer::Refused(error.into()),
        };
        let Some(url) = fields.url.filter(|url| !url.is_empty()) else {
            return Answer::Refused(Refusal::bad_request(
                "the field \"url\" is missing or empty",
            ));
        };
        match self
            .add_target(credential.owner(), &url, false, fields.filter)
            .await
        {
            Ok((registration, _)) => Answer::json(&TargetAnswer::of(&registration)),
            Err(error) => Answer::Refused(error.into()),
        }
    }

    /// `PATCH /relay/v1/targets/<id>`.
    pub(super) async fn patch_target(
        &self,
        credential: &Credential,
        id: &str,
        body: &[u8],
    ) -> Answer {
        let fields = match read_target_fields(body, &["filter", "paused"]) {
            Ok(fields) => fields,
            Err(error) => return Answer::Refused(error.into()),
        };
        match self.edit_target(credential, id, fields, false).await {
            Ok(Some(registration)) => Answer::json(&TargetAnswer::of(&registration)),
            Ok(None) => Answer::Refused(no_target()),
            Err(error) => Answer::Refused(error.into()),
        }
    }

    /// `DELETE /relay/v1/targets/<id>`.
    pub(super) async fn delete_target(&self, credential: &Credential, id: &str) -> Answer {
        match self
            .edit_target(credential, id, TargetFields::default(), true)
            .await
        {
            Ok(_) => Answer::NoContent,
            Err(error) => Answer::Refused(error.into()),
        }
    }
}

/// The client-info of a relay key or the admin: no personal data.
fn synthetic_client_info(id: &str, name: &str, hook: &str) -> Answer {
    Answer::json(&serde_json::json!({
        "clientId": id,
        "name": name,
        "webHookUrl": hook,
        "permissions": "",
        "accounts": [],
        "jars": [],
    }))
}

/// The bank's client-info with its `webHookUrl` replaced by `hook`; every other member
/// as the bank sent it. `None` when it is not one JSON object.
fn with_webhook(profile: &[u8], hook: &str) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(profile).ok()?;
    let members: super::body::RawMembers<'_> = serde_json::from_str(text).ok()?;
    let quoted = serde_json::to_string(hook).ok()?;
    let mut out: Vec<(String, Box<RawValue>)> = Vec::with_capacity(members.0.len() + 1);
    let mut replaced = false;
    for (key, value) in members.0 {
        if key == "webHookUrl" {
            out.push((key, RawValue::from_string(quoted.clone()).ok()?));
            replaced = true;
        } else {
            out.push((key, value.to_owned()));
        }
    }
    if !replaced {
        out.push(("webHookUrl".to_owned(), RawValue::from_string(quoted).ok()?));
    }
    let mut body = Vec::with_capacity(profile.len() + hook.len());
    body.push(b'{');
    for (n, (key, value)) in out.iter().enumerate() {
        if n > 0 {
            body.push(b',');
        }
        body.extend_from_slice(serde_json::to_string(key).ok()?.as_bytes());
        body.push(b':');
        body.extend_from_slice(value.get().as_bytes());
    }
    body.push(b'}');
    Some(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_info_keeps_the_banks_members_and_replaces_the_webhook() {
        let profile = br#"{"clientId":"c1","name":"X","webHookUrl":"https://old.example/","accounts":[{"id":"a"}]}"#;
        let body = with_webhook(profile, "https://new.example/h").unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            r#"{"clientId":"c1","name":"X","webHookUrl":"https://new.example/h","accounts":[{"id":"a"}]}"#
        );
        let body = with_webhook(br#"{"clientId":"c1"}"#, "").unwrap();
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            r#"{"clientId":"c1","webHookUrl":""}"#
        );
        assert!(with_webhook(b"[1]", "").is_none());
        assert!(with_webhook(b"", "").is_none());
        assert!(with_webhook(br#"{"a":1,"a":2}"#, "").is_none());
    }
}
