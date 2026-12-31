//! The webhook relay: passing the bank's verified events on to other programs, and
//! registering a receiver with a relay instead of with the bank (protocol `relay/1`,
//! the same as go-monobank-sdk's relay).
//!
//! monobank keeps one webhook URL per personal token, and people run more than one
//! program on one account. A [`Receiver`](super::Receiver) with relay targets forwards
//! each new event it verified to other URLs, each with its own [`Filter`]:
//!
//! ```no_run
//! use std::time::Duration;
//!
//! use monobank_personal::Client;
//! use monobank_personal::webhook::relay::{Direction, Filter, Source};
//! use monobank_personal::webhook::{Receiver, WebhookEvent};
//!
//! # async fn run() -> monobank_personal::Result<()> {
//! let receiver = Receiver::builder()
//!     // The account's client: only events of its own accounts and jars are relayed.
//!     .source(Source::Bank(Client::new(std::env::var("MONO_TOKEN").unwrap_or_default())))
//!     // Money in, to the budget app.
//!     .relay_to(
//!         "https://budget.example/mono",
//!         Filter::default().direction(Direction::Credit),
//!     )
//!     // Spending over 1000 UAH, to a notifier, chosen in code.
//!     .relay_to_with("https://notifier.example/hook", |event| {
//!         event.statement_item.amount <= -1000_00
//!     })
//!     .build()?;
//!
//! // In the webhook's POST handler, as without a relay: the event is queued for the
//! // targets, then your handler runs.
//! # let (headers, body) = (monobank_personal::webhook::HeaderMap::new(), Vec::<u8>::new());
//! receiver
//!     .handle(&headers, &body, |event: WebhookEvent| async move {
//!         let _ = event;
//!         Ok::<_, std::convert::Infallible>(())
//!     })
//!     .await
//!     .ok();
//!
//! // When the app stops: no more events, and the queued deliveries get 10 s.
//! receiver.relay().shutdown(Duration::from_secs(10)).await;
//! # Ok(())
//! # }
//! ```
//!
//! # What a target gets
//!
//! The bank's request **as it came**: the body byte for byte, with the bank's `X-Sign`
//! and `X-Key-Id`, so every target checks the event against the bank's own key, exactly
//! as if the bank had sent it, and any receiver that checks the bank's signature works
//! as a target unchanged. The relay cannot forge or change an event. It adds
//! `X-Mono-Relay-Hops` ([`HOPS_HEADER`]), `Content-Type: application/json` and
//! `User-Agent: monobank-relay/<version>`. A target that receives through a relay must
//! still fetch the bank's key from `https://api.monobank.ua`, never from the relay,
//! which is what [`Receiver`](super::Receiver) does whatever its [`Source`].
//!
//! Filters read that body too, not the SDK's typed event ([`Filter`]). An event the bank
//! signed that the SDK cannot parse (a field missing or `null`, a fractional amount) is
//! still relayed to the targets whose filter does not test the broken key, and your
//! handler gets it as [`WebhookEvent::Unparsed`]; the
//! bank's redeliveries of it are not relayed again.
//!
//! The targets see the personal data in the events their filter lets through: say so
//! to whoever runs them.
//!
//! # Whose events
//!
//! The webhook of a token also carries events of accounts that are not the owner's:
//! cards others shared with the owner, jars of others the owner follows. A relay passes
//! on only the owner's own accounts and jars (read from client-info with the
//! [`Source::Bank`] client, at most once a minute, when an event names an account it does
//! not know yet) and the ids listed with
//! [`relay_accounts`](super::ReceiverBuilder::relay_accounts). An event of any other
//! account, or of a type the SDK does not know yet, is processed by your handler as
//! usual and answered 200, but not relayed (a `debug` event without ids says so).
//! [`relay_any_account`](super::ReceiverBuilder::relay_any_account) relays all of them.
//! A receiver with targets and none of the three does not build.
//!
//! An event of an account the relay knows already is relayed however late it came in,
//! as long as the relay is not stopping, and the event is neither at the hop limit nor
//! older than `max_event_age` (see "Events relayed once"). For any other, the list is
//! read or a read in progress waited for, until 3 s after the delivery arrived; with no
//! time left, no read is started. When it cannot be told in time whose the account is
//! (the time was over, the read failed or listed no accounts, or the last read was under
//! a minute ago), the event is not relayed, and a `warn` event says so: one for each
//! event, with the reason and without the account. It is still answered 200
//! (an error answer could make the bank switch the webhook off), so the bank never
//! delivers it again. Only while the relay is stopping is the answer 503, with no
//! warning: a redelivery may reach the next process.
//!
//! An account a read has listed stays known until the process ends, also when a later
//! answer leaves it out.
//!
//! A read is one request, never repeated, whatever the client's retry policy. Reads
//! share the token's limit of one client-info call a minute:
//! if your app read client-info less than a minute ago, the relay's first read gets 429,
//! the list stays empty, and for up to a minute **no** event is relayed, the owner's
//! included. Later, the first events of a brand-new account or jar can be missed the
//! same way. When no event may be missed, list the owner's ids with `relay_accounts`
//! too: listed ids need no read.
//! Give the source a [`Client`] of its own, not a clone that shares a
//! rate limiter with your app: a read holds the limiter's slot and delays your app's
//! next call. A read goes on, for at most 5 s, when its event stops waiting, so its
//! answer counts for the events after it.
//!
//! An id a read did not list is remembered as someone else's (up to 1024 of them), so
//! events of a shared card or a followed jar do not cause a read a minute. Several
//! receivers built from one token each read client-info on their own.
//!
//! # Delivery
//!
//! - A POST with a 5 s timeout ([`DELIVERY_TIMEOUT`]) for the connection, TLS and the
//!   status line; the answer's body is read up to 4 KiB and dropped.
//! - `2xx` is delivered. A network error, a timeout, `408`, `429` or `5xx` is tried
//!   again: each event has its own schedule, the second attempt 60 s after the first
//!   ended and the third 600 s after the second ([`RETRY_DELAYS`], the bank's own
//!   timing). Any other answer, or a third failure, drops the event for that target
//!   (a `warn` event names the host only).
//! - At most 4 deliveries in flight per target ([`MAX_IN_FLIGHT`]), in no particular
//!   order (the bank promises none either), and at most 1024 waiting
//!   ([`MAX_QUEUED`]); past that the oldest is dropped.
//! - What a target has not accepted when it is removed or paused, or its URL is replaced,
//!   is dropped, with a `warn` event: the target's id and the number.
//! - A changed filter or key scope also holds for what is queued: each delivery is checked
//!   again when it is due. What is refused is gathered in one `warn` event for each
//!   reason (the target's filter, the key's scope): the target's id, the reason and the
//!   number.
//! - An event no target and no device wants when it comes is finished: a target
//!   registered later does not get it.
//! - Redirects are never followed, and the proxies of the environment (`HTTP_PROXY`,
//!   `HTTPS_PROXY`) are never used.
//! - Targets are trusted (they are in your code): any address, `https`, or plain `http`
//!   to this machine or with
//!   [`allow_insecure_relay_targets`](super::ReceiverBuilder::allow_insecure_relay_targets)
//!   (a container network like `http://budget:8080/hook`).
//!
//! The queue is in memory: deliveries not sent when the process stops are lost.
//!
//! # Background work
//!
//! The rest of the SDK starts no tasks. A relay does: each target has one task that
//! sends its deliveries, started on the tokio runtime the receiver is called from by
//! the first event for it (and again if that runtime has gone away). A read of
//! client-info runs in a short task too (at most 5 s). Stop the targets' tasks with
//! [`Relay::shutdown`]: the receiver then answers every delivery 503
//! ([`WebhookError::ShuttingDown`]) and the queued deliveries get until the timeout.
//! The spec does not say whether the bank delivers again after a 503.
//!
//! # Events relayed once
//!
//! - Forged events, duplicates, and a GET to the receiver are never relayed.
//! - If your handler fails, the receiver releases the event so a redelivery, if one
//!   comes, runs it again; that redelivery is not relayed again. The relay keeps its own
//!   record of events it queued, with the same key as the receiver's deduper prefixed
//!   with `relay|`, in a [`Deduper`]
//!   ([`relay_record`](super::ReceiverBuilder::relay_record); a
//!   [`MemoryDeduper`](super::MemoryDeduper) unless you give one).
//! - With relay targets, or registered with a relay, the receiver ignores events older
//!   than [`max_event_age`](super::ReceiverBuilder::max_event_age) (24 h) by the time
//!   they carry: answered 200, not processed, not relayed. So someone who captured a
//!   signed event cannot replay it after the deduper has forgotten it. Keep your
//!   deduper's and the relay record's confirmed keys at least that long; the in-memory
//!   ones are bounded by count, not time, and forget everything on a restart.
//! - The record is replay protection, not a delivery guarantee. An event is recorded
//!   once it is queued, and the queue is in memory. If the process stops after that
//!   but before the targets got the event, they may never get it: the bank delivers
//!   again only if your receiver had not answered 200 yet, and then a persistent
//!   record makes that redelivery skip the targets, while an in-memory one has
//!   forgotten the event and relays it again. Neither gives at-least-once delivery to
//!   targets across a crash; a persistent record keeps duplicates and replays out at
//!   the cost of that loss. On a planned stop call [`Relay::shutdown`], which drains
//!   the queue.
//! - `X-Mono-Relay-Hops` counts the relays an event went through: absent is 0, and a
//!   relay sends the value it got plus 1. A malformed value, or one of
//!   [`MAX_HOPS`] (4) or more, means the event is processed here and not relayed, so
//!   relays pointed at each other cannot loop. A `warn` event says so, once for each event.
//!   Connect applications to one relay directly, not through a chain of relays.
//! - An event that was not passed on because of its hop count is passed on when it comes
//!   again with a lower one, once; your handler does not run for it again. The relay
//!   remembers such events in its record, with `relay-hops|` before the receiver's dedup
//!   key, for as long as the record keeps its confirmed keys. Give the record the same
//!   kind of store as the [`deduper`](super::ReceiverBuilder::deduper): over stores that
//!   outlive the process, or that several instances share, it does not matter which
//!   process got the first delivery. With both in memory, a restart forgets the event
//!   whole, and the second delivery is a new event (your handler runs again). With a
//!   persistent deduper and a record in memory, the second delivery after a restart is
//!   only a duplicate, and the event is not passed on. The same when a shared record cannot
//!   be reached at the moment another process gets the second delivery: it is answered 200
//!   with a `warn`, and the event is passed on only if it comes once more. The process that
//!   knows the event is waiting answers 503.
//! - Before your handler runs, the [`deduper`](super::ReceiverBuilder::deduper) and the
//!   record have until 4 s after the delivery arrived, or 2 s together if the bank's key took
//!   longer to come, and 2 s for one answer. Past that a new event is answered 503 and
//!   is not handled (the ready routes log it at `warn`, `handle` returns the error); a
//!   repeat is 200. Once an event is queued, the record has
//!   what is left, and at least 1 s, to confirm it; if it does not, a `warn` says so and your
//!   handler runs.
//!
//! # HTTP API
//!
//! With [`relay_api`](super::ReceiverBuilder::relay_api), the relay also answers the
//! `/relay/v1` endpoints of protocol `relay/1` and the bank-compatible
//! `/personal/webhook` and `/personal/client-info` ([`Relay::serve`], or with the `axum`
//! feature [`Receiver::relay_api_router`]), issues
//! keys in code ([`Relay::issue_key`]) and takes over the account's webhook
//! ([`Relay::adopt_existing`]). Bodies are JSON; times are unix
//! seconds, `null` when unset. Every answer carries `X-Mono-Relay: 1`
//! ([`PROTOCOL_HEADER`]) and `Cache-Control: no-store`.
//!
//! | Method and path | Who | Answer |
//! |---|---|---|
//! | `POST /personal/webhook` | any credential | `{"webHookUrl"}`, optional `"filter"` → `200`, no body; slots below |
//! | `GET /personal/client-info` | any credential | `200`: the account gets the bank's answer with its slot's `webHookUrl`; a key or the admin `{"clientId","name","webHookUrl","permissions":"","accounts":[],"jars":[]}` |
//! | `GET /relay/v1/info` | anyone | `200 {"protocol":"relay/1","features":["pull"]}` |
//! | `GET /relay/v1/whoami` | any credential | `200 {"kind","id","name","scope","maxTargets","expiresAt"}` |
//! | `GET /relay/v1/keys` | account, admin | `200 {"keys":[…]}`, no secrets |
//! | `POST /relay/v1/keys` | account, admin | `{"name","scope","maxTargets","expiresAt"}`, all optional → `200 {"id","key"}`; the key is shown only here |
//! | `PATCH /relay/v1/keys/<id>` | account, admin | the fields to change → `200` with the key |
//! | `DELETE /relay/v1/keys/<id>` | account, admin | `204`, no body |
//! | `GET /relay/v1/targets` | any credential | `200 {"targets":[…]}`: its own; the account and admin all |
//! | `POST /relay/v1/targets` | account, admin | `{"url","filter"}` → `200` with the target, outside the slot |
//! | `PATCH /relay/v1/targets/<id>` | its owner, account, admin | `{"filter","paused"}`, both optional → `200` with the target |
//! | `DELETE /relay/v1/targets/<id>` | its owner, account, admin | `204`, no body; its queued deliveries are dropped |
//! | `GET /relay/v1/events/next?after=<cursor>&wait=<0..25>` | a relay key | `200` with the next event, or `204`; see "Pulling events" |
//!
//! A key is `{"id","name","scope","maxTargets","expiresAt","createdAt","lastUsedAt"}`.
//! `whoami` of the admin is `kind`, `id` and `name` `"admin"` with `maxTargets` `null`;
//! of the account, `"account"` with `maxTargets` 1; both have the scope `{}`.
//!
//! A target is `{"id","url","filter","owner","paused","createdAt","lastSuccessAt",
//! "failingSince","queued","dropped"}` ([`TargetStatus`] in code): `owner` is a key
//! id, `"account"`, `"admin"`, `"adopted"` or `"static"` ([`TargetOwner`]), and `id` 16
//! characters of `[a-z2-7]` ([`TargetId`]).
//!
//! `POST /personal/webhook` works as at the bank: the account's token has one slot, a
//! key [`max_targets`](KeyRequest::max_targets) of them, the admin as many as it likes.
//! A URL fills the slot (one slot: in place of what was there) after a `GET` to it
//! answers `200` within 5 s, redirects not followed; a URL the credential has already
//! only takes the `filter`, if one is sent, with no `GET`; `""` empties its slots. The
//! target gets the events its own filter and its key's scope both let through: a
//! filter that cannot pass the scope is `403 OUT_OF_SCOPE`.
//!
//! Targets registered over HTTP must be `https` on port 443 or above 1024, with no user
//! info, not the relay's ingress, and every address of the host must be globally
//! reachable, checked on every connection: the IPv4 ranges of protocol `relay/1`; for
//! IPv6, the rule Go uses (an allow-list). The host is ASCII (an international name in its
//! `xn--` form), and nothing in the URL may be read otherwise than it is written: a space,
//! a backslash or a `..` segment is `400 BAD_REQUEST`.
//! [`allow_private_targets`](RelayApi::allow_private_targets) lifts the address rule
//! for the account and the admin. A target is removed once it has been failing for
//! longer than [`failure_ttl`](RelayApi::failure_ttl) (24 h), counted from the first
//! failure after its last success, and at least three different events were given up in
//! that time; the relay holds at most
//! [`max_targets`](RelayApi::max_targets) (256, static targets included). Static
//! targets are listed too and can be paused or deleted until the process restarts.
//! With a [`state_file`](RelayApi::state_file) the targets are saved with the keys; a
//! saved target the options no longer allow is held back (listed as paused) and kept.
//! While a revocation or a target removal is being saved, the key's targets (or the
//! removed target) keep queueing but send nothing; the queue is dropped once the save
//! commits, and delivered if it fails, so a failed save loses no event. A target whose
//! slot gets another URL is not held: it gets events until the save commits.
//!
//! Credentials come in `X-Token`:
//!
//! - a relay key, `mrk_` + 10 characters of `[a-z2-7]` + `_` + 43 of `[A-Za-z0-9_-]`
//!   (only its SHA-256 is kept, in memory or in
//!   [`state_file`](RelayApi::state_file));
//! - the admin secret, if set (at least 32 characters, visible ASCII without whitespace at
//!   either end, not in the key form);
//! - the account's own monobank token, if
//!   [`account_token_check`](RelayApi::account_token_check) is on: the relay asks the
//!   bank's `GET /personal/client-info` and compares the `clientId` (the owner's, read
//!   with the [`Source::Bank`] client, or
//!   [`account_client_id`](RelayApi::account_client_id)). The relay asks the bank at
//!   most once per 5 s, except for a token it accepted within a day; only the bank's
//!   401 and its own 403 (JSON or blank) refuse a token. The page 403 of monobank's
//!   edge blocking the relay's IP ([`ApiError::is_edge_block`](crate::ApiError::is_edge_block))
//!   is 503, and pauses every bank check of the relay for its `Retry-After`, at least
//!   5 s; answers already kept still hold. The token is never stored or logged.
//!
//! Errors have the bank's shape, `{"errCode","errText"}`:
//!
//! | Status | `errCode` | When |
//! |---|---|---|
//! | 400 | `BAD_REQUEST` | Not one JSON object, a repeated or unknown field, a wrong type, a name over 256 bytes, `expiresAt` past or above 253402207200, `maxTargets` out of 1..=2147483647 or below the targets the key has, a body over 64 KiB |
//! | 400 | `BAD_FILTER` | `scope` or `filter` is not a valid [`Filter`] |
//! | 401 | `UNAUTHORIZED` | No `X-Token`, or an empty one |
//! | 403 | `FORBIDDEN` | The credential is not accepted, or may not do this |
//! | 404 | `NOT_FOUND` | No such key or path; any `/bank/*` path, always |
//! | 405 | `METHOD_NOT_ALLOWED` | The path does not take the method; `Allow` lists those it takes |
//! | 403 | `OUT_OF_SCOPE` | A target's filter cannot pass its key's scope |
//! | 408 | `BAD_REQUEST` | The body did not arrive whole within the receiver's [`body_timeout`](super::ReceiverBuilder::body_timeout) (the ready routes) |
//! | 409 | `KEY_FULL` | The key's targets fill its slots |
//! | 409 | `TOO_MANY_KEYS` | [`max_keys`](RelayApi::max_keys) are issued |
//! | 409 | `TOO_MANY_TARGETS` | The relay holds [`max_targets`](RelayApi::max_targets) targets |
//! | 409 | `PULL_IN_PROGRESS` | The key already has a pull waiting; `Retry-After: 1` |
//! | 422 | `TARGET_CHECK_FAILED` | The target did not answer the `GET` with `200` within 5 s |
//! | 422 | `TARGET_ADDRESS_FORBIDDEN` | The URL breaks the address rules above |
//! | 429 | `RATE_LIMITED` | 10 failed credentials a minute from the address, or too many validation `GET`s (16 at once, one at a time and 10 a minute per owner); `Retry-After` |
//! | 500 | `INTERNAL_ERROR` | The state file could not be written; nothing changed |
//! | 503 | `BANK_UNAVAILABLE` | The bank could not check an account token; `Retry-After` |
//! | 503 | `SHUTTING_DOWN` | After [`Relay::shutdown`]; also changes in code ([`KeyError::ShuttingDown`]) |
//!
//! Only a refused credential counts toward the limit, so a valid key still works from
//! an address that is limited. Behind a reverse proxy, give its address to
//! [`trusted_proxies`](RelayApi::trusted_proxies): `X-Forwarded-For` is read only from
//! those. An error text names nothing of the request but an unknown field of its body,
//! and that only once the credential is accepted: the body is read after it.
//!
//! The once-per-5-s bank check is the relay's whole budget for new account tokens: a
//! few addresses that each stay under the limit of failed credentials can keep using
//! it, and new account tokens get 503 meanwhile. Tokens accepted within a day, the
//! admin secret and relay keys are not affected.
//!
//! `relay_api` needs one of the rules of "Whose events" (a [`Source::Bank`],
//! `relay_accounts`, `relay_any_account`), or the receiver does not build.
//!
//! # Pulling events
//!
//! A device behind NAT cannot receive webhooks: with its own relay key it pulls its
//! events from `GET /relay/v1/events/next`, still signed by the bank, and checks them
//! with the same code as a pushed webhook. `GET /relay/v1/info` names the feature:
//! `"features":["pull"]`.
//!
//! - The key's mailbox is made on its first pull; it gets what push targets get, then
//!   the key's scope. At most 1024 events per key, and
//!   [`max_pull_bytes`](RelayApi::max_pull_bytes) (64 MiB) of bodies over all keys;
//!   past either, the oldest go first. It is removed with its key, or after a day
//!   with no pull. In memory only.
//! - `200`: the bank's body, byte for byte, with the bank's `X-Sign` and `X-Key-Id`,
//!   and `X-Mono-Relay-Cursor: <epoch>.<seq>`. `204` when nothing came within `wait`
//!   seconds (default 0, at most 25), with the cursor for the next pull.
//! - Delivery is at least once: an event stays until a pull sends a later cursor as
//!   `after`. Store the cursor after the event is processed, and drop repeats by the
//!   event's id, as for push. An epoch other than the one sent, a gap in `seq`, or a
//!   `204` cursor above the `after` sent means events may be lost: catch up with one
//!   statement call. A gap or such a `204` may also be events the key's scope no longer
//!   lets through. Every drop, and every removed mailbox that still held events, is
//!   logged as a `warn` with the key id and the count.
//! - One pull per key at a time (`409 PULL_IN_PROGRESS`); a pull whose client goes
//!   away frees its place when the server drops its request: `axum` does within half a
//!   second, `actix-web` does not, so there the place is taken until the pull's `wait` is
//!   over (at most 25 s). While the revocation of its key is being saved, a waiting
//!   pull goes on waiting and gets no event (a new pull is refused at once): it answers
//!   `403` once the revocation is saved, and goes on as before if the save fails. It
//!   answers `403` at the end of its wait when the key expired meanwhile, and `503`
//!   at [`Relay::shutdown`]; the events in the mailboxes are lost then.
//! - The server must let a request take 26 s: a read or write timeout under that cuts
//!   a pull that waits 25 s. `axum::serve` and hyper have none unless you add one;
//!   actix-web's `client_request_timeout` covers only reading the request's head.
//!
//! # Registering with a relay
//!
//! A receiver whose [`Source`] is [`Source::Relay`] registers with the relay's API
//! instead of with the bank ([`Receiver::register`](super::Receiver::register)): the
//! same `POST /personal/webhook`, with its relay key in `X-Token`. The relay checks the
//! URL with a GET before it saves it.
//!
// Without `axum` the method is not in this build: the link goes to the docs built with
// every feature, so the text reads the same.
#![cfg_attr(
    feature = "axum",
    doc = "[`Receiver::relay_api_router`]: super::Receiver::relay_api_router"
)]
#![cfg_attr(
    not(feature = "axum"),
    doc = concat!(
        "[`Receiver::relay_api_router`]: https://docs.rs/monobank-personal/",
        env!("CARGO_PKG_VERSION"),
        "/monobank_personal/webhook/struct.Receiver.html#method.relay_api_router"
    )
)]

mod accounts;
mod address;
mod api;
#[cfg(fuzzing)]
pub(crate) use api::{fuzz_read_bodies, fuzz_read_pull_query};

/// A pull cursor read and written back, for the fuzz targets.
#[cfg(fuzzing)]
pub(crate) fn fuzz_cursor(text: &str) -> Option<String> {
    mailbox::Cursor::parse(text).map(|cursor| cursor.to_string())
}
mod deliver;
mod filter;
mod known;
mod mailbox;
mod notice;
mod raw;
mod registry;
#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use http::{HeaderMap, HeaderValue};
use monobank_core::webhook::{
    Claim, DedupKey, Deduper, Delivery, Pending, StoreTime, WebhookError, claim,
};
use monobank_core::{
    Error, InvalidRequest, Result, Secret, ensure_explicit_host, ensure_secure_url,
    ensure_url_as_written,
};
use sha2::{Digest as _, Sha256};
use tokio::runtime::Handle;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use url::Url;

pub(crate) use accounts::Accounts;
pub(crate) use accounts::OwnerAccounts;
pub use api::{
    AdoptError, BankAnswer, DEFAULT_FAILURE_TTL, DEFAULT_MAX_KEYS, DEFAULT_MAX_TARGETS, IssuedKey,
    KeyError, KeyId, KeyInfo, KeyRequest, KeyUpdate, PROTOCOL_HEADER, RelayApi,
};
pub(crate) use api::{Api, CheckedApi, Patience, StateLock};
pub use filter::{Direction, Filter, FilterError};
pub use registry::{TargetId, TargetOwner};

use self::accounts::Whose;
pub(crate) use self::deliver::Sender;
use self::known::{Known, State};
use self::mailbox::Mailboxes;
use self::notice::{Notice, Notices, RefusedBy};
pub(crate) use self::raw::RawEvent;
pub(crate) use self::raw::event_time;
pub(crate) use self::registry::Registration;
use super::{StatementEvent, WebhookEvent};
use crate::client::Client;
use crate::redact::UrlOrigin;

/// The header that counts the relays an event went through: `X-Mono-Relay-Hops`.
pub const HOPS_HEADER: &str = "x-mono-relay-hops";

/// The hop limit: an event that has been through this many relays is processed but
/// not relayed again.
pub const MAX_HOPS: u32 = 4;

/// How old an event may be before a receiver with relay targets, or registered with a
/// relay, ignores it: 24 h. See [`max_event_age`](super::ReceiverBuilder::max_event_age).
pub const DEFAULT_MAX_EVENT_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// The longest a target has to accept a connection, finish TLS and send its status
/// line: 5 s, as the bank gives its webhooks.
pub const DELIVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// When a failed delivery is tried again: the second attempt 60 s after the first one
/// ended, the third 600 s after the second. Then the event is dropped for the target.
pub const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(60), Duration::from_secs(600)];

/// Deliveries to one target at the same time.
pub const MAX_IN_FLIGHT: usize = 4;

/// Deliveries waiting for one target (new ones and retries); past it the oldest is
/// dropped.
pub const MAX_QUEUED: usize = 1024;

/// How many different events must have failed before a target that keeps failing is
/// removed: one or two say little about a target that gets few.
const MIN_FAILED_EVENTS: usize = 3;

/// The `User-Agent` of deliveries: `monobank-relay/<version>`.
const RELAY_USER_AGENT: &str = concat!("monobank-relay/", env!("CARGO_PKG_VERSION"));

/// Where a [`Receiver`](super::Receiver) registers its URL with
/// [`register`](super::Receiver::register).
///
/// Registering with a relay differs from registering with the bank only by the address
/// and the credential. Either way the receiver checks events with the bank's key from
/// `https://api.monobank.ua` (its [`key_client`](super::ReceiverBuilder::key_client)),
/// never with anything the source serves.
///
/// `Debug` shows only the origin of a relay's `api_url` (its path may carry a secret)
/// and never the key.
#[derive(Clone)]
#[non_exhaustive]
pub enum Source {
    /// The bank: `POST /personal/webhook` with this client and its account token.
    Bank(Client),
    /// A relay: `POST /personal/webhook` at the relay's API base URL, with a relay key
    /// it issued (or the account token) in `X-Token`.
    Relay {
        /// The relay's API base URL, such as `https://relay-api.example`: the
        /// bank-compatible endpoints are at the root of its host. `https`, or plain
        /// `http` to this machine.
        api_url: String,
        /// The relay key (`mrk_...`) or the account token.
        key: Secret,
    },
}

/// What [`Source`] became when the receiver was built: the client that registers.
#[derive(Debug, Clone)]
pub(crate) struct SourceClient {
    pub(crate) client: Client,
    pub(crate) to_relay: bool,
}

impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bank(client) => f.debug_tuple("Bank").field(client).finish(),
            Self::Relay { api_url, .. } => f
                .debug_struct("Relay")
                .field("api_url", &UrlOrigin(api_url))
                .field("key", &"***")
                .finish(),
        }
    }
}

impl Source {
    pub(crate) fn into_registration(self) -> Result<SourceClient> {
        match self {
            Self::Bank(client) => Ok(SourceClient {
                client,
                to_relay: false,
            }),
            Self::Relay { api_url, key } => Ok(SourceClient {
                client: Client::builder(key).base_url(api_url).build()?,
                to_relay: true,
            }),
        }
    }
}

/// Which events a static target gets.
#[derive(Clone)]
pub(crate) enum Rule {
    Filter(Filter),
    Predicate(Predicate),
}

/// A static target's choice made in code.
pub(crate) type Predicate = Arc<dyn Fn(&StatementEvent) -> bool + Send + Sync>;

/// A target's URL. `Debug` shows only the scheme, host and port: the path and the query
/// of a webhook URL are often its secret.
#[derive(Clone)]
pub(crate) struct TargetUrl {
    /// `None` for a target of the state file whose URL cannot be sent to: it is held
    /// back, and nothing is sent.
    url: Option<Url>,
    /// As it was given: what the state file and the API's answers hold, and what URLs
    /// are compared by.
    raw: String,
}

impl TargetUrl {
    /// Checks a static target's URL: absolute, with a host, no user name or password, no
    /// fragment, nothing that the parser reads otherwise than it is written; `https`, or
    /// `http` to this machine or when `allow_insecure`.
    pub(crate) fn parse(url: &str, allow_insecure: bool) -> Result<Self> {
        // Before parsing, which would make a host of the path in `https:/path`, and
        // another path of one with `..`. No user name, password or fragment passes it.
        ensure_url_as_written(url, "a relay target")?;
        let parsed = Url::parse(url).map_err(|_| invalid("a relay target is not a valid URL"))?;
        if parsed.host_str().is_none_or(str::is_empty) {
            return Err(invalid("a relay target has no host"));
        }
        ensure_secure_url(&parsed, allow_insecure)?;
        Ok(Self {
            url: Some(parsed),
            raw: url.to_owned(),
        })
    }

    /// The URL of a target registered over HTTP, which the address rules have checked:
    /// `None` when it cannot be sent to.
    pub(crate) fn registered(raw: &str) -> Option<Self> {
        ensure_explicit_host(raw, "a relay target").ok()?;
        let url = Url::parse(raw).ok()?;
        url.host_str().filter(|host| !host.is_empty())?;
        Some(Self {
            url: Some(url),
            raw: raw.to_owned(),
        })
    }

    /// The URL of a target of the state file, kept as it is even when it cannot be sent
    /// to ([`is_usable`](Self::is_usable)).
    pub(crate) fn stored(raw: String) -> Self {
        let url = Self::registered(&raw).and_then(|target| target.url);
        Self { url, raw }
    }

    /// Whether it can be sent to.
    pub(crate) fn is_usable(&self) -> bool {
        self.url.is_some()
    }

    fn host(&self) -> &str {
        self.url.as_ref().and_then(Url::host_str).unwrap_or("")
    }

    pub(crate) fn raw(&self) -> &str {
        &self.raw
    }
}

impl fmt::Debug for TargetUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&UrlOrigin(&self.raw), f)
    }
}

/// A URL for `Debug`: its origin, without the path and query that hold its secret (see
/// [`UrlOrigin`]).
pub(crate) fn masked_url(raw: &str) -> String {
    format!("{:?}", UrlOrigin(raw))
}

/// One event to forward, shared by the targets that get it.
pub(crate) struct Forward {
    body: Vec<u8>,
    x_sign: HeaderValue,
    x_key_id: Option<HeaderValue>,
    /// The value of `X-Mono-Relay-Hops` to send: what came in plus one.
    hops: u32,
}

/// A delivery of one event to one target.
pub(crate) struct Job {
    forward: Arc<Forward>,
    /// Attempts made so far.
    attempts: u8,
    not_before: Instant,
    /// Its place in the target's queue, given when it is queued.
    place: u64,
}

/// What a target dropped because its filter, or its key's scope, no longer let it through,
/// since the last warning about it.
#[derive(Default)]
struct Refused {
    by_filter: u64,
    by_key: u64,
    /// When the first of them was dropped.
    since: Option<Instant>,
}

impl Refused {
    fn add(&mut self, by: RefusedBy, now: Instant) {
        match by {
            RefusedBy::Filter => self.by_filter += 1,
            RefusedBy::Key => self.by_key += 1,
        }
        self.since.get_or_insert(now);
    }

    /// The warnings, one for each reason; the count starts again.
    fn take(&mut self, id: &TargetId) -> impl Iterator<Item = Notice> + use<> {
        let all = std::mem::take(self);
        let id = id.clone();
        [
            (RefusedBy::Filter, all.by_filter),
            (RefusedBy::Key, all.by_key),
        ]
        .into_iter()
        .filter(|(_, lost)| *lost > 0)
        .map(move |(by, lost)| Notice::Refused {
            id: id.clone(),
            by,
            lost,
        })
    }
}

#[derive(Default)]
struct TargetState {
    /// By `place`, ascending.
    waiting: VecDeque<Job>,
    /// The place of the next job queued.
    next_place: u64,
    in_flight: usize,
    delivered: u64,
    dropped: u64,
    /// Those of `dropped` that a changed filter refused and no warning has named yet.
    refused: Refused,
    worker: Option<JoinHandle<()>>,
    /// Removed from the relay: it gets nothing more. Keeps an event chosen just before
    /// the change out of the queue.
    removed: bool,
    /// Paused (by its owner, or held back): it queues nothing until reopened.
    paused: bool,
    /// Removals of it, or revocations of its key, being saved: it queues as usual but sends
    /// nothing until each is released (the save failed) or it is closed (it committed).
    held: u32,
    /// When a delivery last succeeded, and when the first one after it failed, in unix
    /// seconds; `None` for never.
    last_success: Option<i64>,
    failing_since: Option<i64>,
    /// The SHA-256 of the bodies of different events given up since then, at most
    /// [`MIN_FAILED_EVENTS`]. Not in the state file: a restart counts anew.
    given_up: Vec<[u8; 32]>,
}

impl TargetState {
    /// Failures count anew.
    fn recover(&mut self) {
        self.failing_since = None;
        self.given_up.clear();
    }

    /// Counts an event whose delivery failed for good; a repeat of one counted already
    /// is not counted again. Nothing is counted while the target is not failing (static
    /// targets, or another delivery just succeeded).
    fn give_up(&mut self, body: &[u8]) {
        if self.failing_since.is_none() || self.given_up.len() >= MIN_FAILED_EVENTS {
            return;
        }
        let event = Sha256::digest(body).into();
        if !self.given_up.contains(&event) {
            self.given_up.push(event);
        }
    }
}

/// A target with its queue.
pub(crate) struct Target {
    id: TargetId,
    url: TargetUrl,
    /// A static target's choice made in code: it gets only the transactions the SDK
    /// parsed that pass it.
    predicate: Option<Predicate>,
    /// The filter a static target was given in code.
    filter: Filter,
    /// For targets registered over HTTP and adopted ones: a client that checks the
    /// address of every connection. `None`: the relay's own (static targets).
    sender: Option<Sender>,
    state: Mutex<TargetState>,
    /// Wakes the target's task: a new delivery, or shutdown.
    wake: Notify,
}

impl Target {
    /// A static target; [`Relay::new`] gives it its id.
    pub(crate) fn new(url: TargetUrl, rule: Rule) -> Self {
        let (filter, predicate) = match rule {
            Rule::Filter(filter) => (filter, None),
            Rule::Predicate(predicate) => (Filter::default(), Some(predicate)),
        };
        Self {
            id: TargetId::of_static(url.raw(), 0),
            url,
            predicate,
            filter,
            sender: None,
            state: Mutex::new(TargetState::default()),
            wake: Notify::new(),
        }
    }

    /// A target registered over HTTP, or adopted, sent to with `sender`.
    pub(crate) fn registered(id: TargetId, url: TargetUrl, sender: Sender) -> Self {
        Self {
            id,
            url,
            predicate: None,
            filter: Filter::default(),
            sender: Some(sender),
            state: Mutex::new(TargetState::default()),
            wake: Notify::new(),
        }
    }

    pub(crate) fn id(&self) -> &TargetId {
        &self.id
    }

    pub(crate) fn url(&self) -> &TargetUrl {
        &self.url
    }

    /// Whether it was registered over HTTP or adopted, not given in code.
    pub(crate) fn is_registered(&self) -> bool {
        self.sender.is_some()
    }

    fn lock(&self) -> MutexGuard<'_, TargetState> {
        // Nothing panics while the lock is held; if something ever did, the counters
        // are still usable.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues a job at the end, dropping the oldest waiting one when the queue is full.
    #[must_use = "the warning is written once the locks of deliveries are free"]
    fn push(&self, state: &mut TargetState, mut job: Job) -> Option<Notice> {
        job.place = state.next_place;
        state.next_place = state.next_place.saturating_add(1);
        self.put_back(state, job)
    }

    /// Puts a job taken from the queue back in its place, dropping the oldest waiting one
    /// (which may be this one) when the queue got full meanwhile.
    #[must_use = "the warning is written once the locks of deliveries are free"]
    fn put_back(&self, state: &mut TargetState, job: Job) -> Option<Notice> {
        let at = state
            .waiting
            .partition_point(|other| other.place < job.place);
        state.waiting.insert(at, job);
        if state.waiting.len() <= MAX_QUEUED {
            return None;
        }
        state.waiting.pop_front()?;
        state.dropped += 1;
        Some(Notice::QueueFull {
            host: self.url.host().to_owned(),
        })
    }

    /// Whether a static target's choice made in code wants `event` (the body as the SDK
    /// parsed it, `None` when it could not). A target without one wants every event.
    fn predicate_wants(&self, event: Option<&WebhookEvent>) -> bool {
        match &self.predicate {
            None => true,
            // A code predicate reads transactions the SDK could parse; other events go
            // only to filters.
            Some(wants) => event
                .and_then(WebhookEvent::as_statement_item)
                .is_some_and(|e| wants(e)),
        }
    }

    /// Drops what it has queued; the warning says how much. A target that is removed gets nothing
    /// more, and its task ends once nothing is in flight; a paused one gets events again
    /// after [`reopen`](Self::reopen).
    #[must_use = "the warning is written once the locks of deliveries are free"]
    pub(crate) fn close(&self, removed: bool) -> Vec<Notice> {
        let mut state = self.lock();
        let refused = state.refused.take(&self.id);
        state.removed = state.removed || removed;
        state.paused = true;
        let lost = u64::try_from(state.waiting.len()).unwrap_or(u64::MAX);
        state.waiting.clear();
        state.dropped += lost;
        drop(state);
        self.wake.notify_one();
        let gone = (lost > 0).then(|| Notice::TargetGone {
            id: self.id.clone(),
            removed,
            lost,
        });
        refused.chain(gone).collect()
    }

    pub(crate) fn reopen(&self) {
        self.lock().paused = false;
    }

    /// Stops sending while its removal, or its key's revocation, is being saved; what
    /// comes meanwhile is queued as usual (the queue's bound applies).
    pub(crate) fn hold(&self) {
        let mut state = self.lock();
        state.held = state.held.saturating_add(1);
    }

    /// The save of a removal failed: sends again what it queued meanwhile.
    #[must_use = "the warning is written once the locks of deliveries are free"]
    pub(crate) fn release(&self) -> Option<Notice> {
        let mut state = self.lock();
        let held = state.held > 0;
        state.held = state.held.saturating_sub(1);
        drop(state);
        self.wake.notify_one();
        // A release with no hold is a bug in the relay: say so, and send on.
        (!held).then(|| Notice::NotHeld {
            host: self.url.host().to_owned(),
        })
    }

    /// Forgets since when it has failed, and how many events.
    pub(crate) fn forgive(&self) {
        self.lock().recover();
    }

    /// Starts paused: a target of the state file that is paused or held back.
    pub(crate) fn set_paused(&self, paused: bool) {
        self.lock().paused = paused;
    }

    /// Its health as the state file keeps it.
    pub(crate) fn health(&self) -> (Option<i64>, Option<i64>) {
        let state = self.lock();
        (state.last_success, state.failing_since)
    }

    pub(crate) fn set_health(&self, last_success: Option<i64>, failing_since: Option<i64>) {
        let mut state = self.lock();
        state.last_success = last_success;
        state.failing_since = failing_since;
    }

    /// Records what an attempt says about it at `now` (unix seconds): whether it began
    /// to fail or stopped failing. A failure that ends after it was paused says nothing:
    /// failures count anew after the pause.
    pub(crate) fn note_health(&self, ok: bool, now: i64) -> bool {
        let mut state = self.lock();
        let was_ok = state.failing_since.is_none();
        if ok {
            state.last_success = Some(now);
            state.recover();
        } else if was_ok && !state.paused && !state.removed {
            state.failing_since = Some(now);
        }
        state.failing_since.is_none() != was_ok
    }

    /// Whether it is to be removed at `now` (unix seconds): no attempt succeeded for
    /// more than `ttl` since one failed, and at least [`MIN_FAILED_EVENTS`] different
    /// events were given up since. Not while it is paused: failures count anew after that.
    pub(crate) fn failed_for_good(&self, ttl: Duration, now: i64) -> bool {
        let ttl = i64::try_from(ttl.as_secs()).unwrap_or(i64::MAX);
        let state = self.lock();
        !state.paused
            && state.given_up.len() >= MIN_FAILED_EVENTS
            && state
                .failing_since
                .is_some_and(|since| now.saturating_sub(since) > ttl)
    }

    /// Its queue and counters, for answers and [`TargetStatus`].
    pub(crate) fn counters(&self) -> (usize, usize, u64, u64) {
        let state = self.lock();
        (
            state.waiting.len(),
            state.in_flight,
            state.delivered,
            state.dropped,
        )
    }
}

impl fmt::Debug for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let rule = match &self.predicate {
            Some(_) => "<code>".to_owned(),
            None => format!("{:?}", self.filter),
        };
        f.debug_struct("Target")
            .field("id", &self.id)
            .field("url", &self.url)
            .field("rule", &rule)
            .finish_non_exhaustive()
    }
}

/// How one relay target is doing, from [`Relay::targets`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TargetStatus {
    /// The target's id, as `/relay/v1/targets` shows it. A static target's is the same
    /// after a restart.
    pub id: TargetId,
    /// Who registered it.
    pub owner: TargetOwner,
    /// The target's host (never its path or query, which may be secret).
    pub host: String,
    /// Deliveries waiting: new ones and retries not due yet.
    pub queued: usize,
    /// Deliveries being sent now (at most [`MAX_IN_FLIGHT`]).
    pub in_flight: usize,
    /// Events the target accepted with `2xx` since the receiver was built.
    pub delivered: u64,
    /// Events dropped for the target: failed three times, refused with an answer that
    /// is not retried, pushed out of a full queue, queued when it was paused or removed,
    /// no longer let through by a changed filter or key scope, or not sent by
    /// [`shutdown`](Relay::shutdown) in time.
    pub dropped: u64,
}

/// The relay of a [`Receiver`](super::Receiver): its targets, their queues, and
/// [`shutdown`](Self::shutdown). Get it with
/// [`Receiver::relay`](super::Receiver::relay).
///
/// `Debug` shows each target's scheme, host and port, never its path or query.
pub struct Relay {
    /// The static targets. With the HTTP API they are in its list too, and that list is
    /// the one read.
    statics: Vec<Registration>,
    /// `None` only without static targets.
    sender: Option<Sender>,
    /// Whose events are passed on.
    accounts: Accounts,
    /// Set by `shutdown`; read on every delivery and by the target tasks.
    stop: Arc<Stop>,
    /// Read from the stop check of a delivery to its last `enqueue` (synchronous code
    /// only); written by `shutdown` once the flag is set, so it knows every delivery
    /// that got past the check is queued before it takes the target tasks.
    gate: tokio::sync::RwLock<()>,
    /// One `shutdown` at a time: a second one waits for the first, instead of
    /// counting the queue the first is still draining as lost.
    shutting_down: tokio::sync::Mutex<()>,
    record: Arc<dyn Deduper>,
    /// What this process did with the events, whatever became of their handlers; the
    /// record has it for the other processes.
    known: Known,
    /// The HTTP API; `None` without `relay_api`.
    api: Option<Api>,
}

/// The shutdown state the target tasks read.
#[derive(Default)]
pub(crate) struct Stop {
    flag: AtomicBool,
    /// When the running `shutdown` stops waiting. Set only once `shutdown` holds the
    /// gate, so no delivery can queue anything more: a task that ended on the flag
    /// alone could leave behind an event a delivery still inside the gate queues.
    deadline: Mutex<Option<Instant>>,
    /// Set when the relay is dropped: nothing more can be queued.
    dropped: AtomicBool,
}

impl Stop {
    fn is_set(&self) -> bool {
        // SeqCst: a plain flag for the deliveries' stop check; the gate orders it
        // against their enqueues, and the target tasks read the deadline instead.
        self.flag.load(Ordering::SeqCst)
    }

    /// Whether a target task may end with `waiting` left: `shutdown` holds the gate
    /// (nothing more can be queued) and none of them is due before it stops waiting
    /// (those are dropped then). Or the relay is gone and nothing is left: the task would
    /// wait for ever, and keep the state file.
    pub(crate) fn lets_end(&self, waiting: &VecDeque<Job>) -> bool {
        // SeqCst: a plain flag, set before the task is woken.
        if waiting.is_empty() && self.dropped.load(Ordering::SeqCst) {
            return true;
        }
        let deadline = *self.deadline.lock().unwrap_or_else(PoisonError::into_inner);
        deadline.is_some_and(|deadline| waiting.iter().all(|job| job.not_before > deadline))
    }
}

impl Drop for Relay {
    /// Without `shutdown` the target tasks send what is queued, then end.
    fn drop(&mut self) {
        self.stop.dropped.store(true, Ordering::SeqCst);
        for registration in self.registrations(false) {
            registration.target.wake.notify_one();
        }
    }
}

impl fmt::Debug for Relay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let targets: Vec<Arc<Target>> = self
            .registrations(true)
            .into_iter()
            .map(|registration| registration.target)
            .collect();
        f.debug_struct("Relay")
            .field("targets", &targets)
            .field("shutting_down", &self.is_shutting_down())
            .finish_non_exhaustive()
    }
}

impl Relay {
    /// A relay with static targets, which it gives their ids.
    pub(crate) fn new(
        targets: Vec<Target>,
        sender: Option<Sender>,
        record: Arc<dyn Deduper>,
    ) -> Self {
        let mut statics: Vec<Registration> = Vec::with_capacity(targets.len());
        for mut target in targets {
            // Targets with one URL are told apart by how many come before.
            let n = statics
                .iter()
                .filter(|before| before.target.url.raw() == target.url.raw())
                .count();
            target.id = TargetId::of_static(target.url.raw(), n);
            let filter = target.filter.clone();
            statics.push(Registration {
                target: Arc::new(target),
                owner: TargetOwner::Static,
                slot: false,
                paused: false,
                held_back: false,
                created: jiff::Timestamp::now().as_second(),
                filter,
                revision: 0,
                recovered: false,
            });
        }
        Self {
            statics,
            sender,
            accounts: Accounts::Any,
            stop: Arc::new(Stop::default()),
            gate: tokio::sync::RwLock::new(()),
            shutting_down: tokio::sync::Mutex::new(()),
            record,
            known: Known::default(),
            api: None,
        }
    }

    /// The static targets, for the HTTP API's list.
    pub(crate) fn statics(&self) -> &[Registration] {
        &self.statics
    }

    /// The relay with its HTTP API.
    pub(crate) fn with_api(mut self, api: Option<Api>) -> Self {
        self.api = api;
        self
    }

    /// The relay with `accounts` as the accounts whose events it passes on.
    pub(crate) fn with_accounts(mut self, accounts: Accounts) -> Self {
        self.accounts = accounts;
        self
    }

    /// Whether the relay has targets, or an API to register them with.
    pub(crate) fn has_targets(&self) -> bool {
        !self.statics.is_empty() || self.api.is_some()
    }

    /// Whether [`shutdown`](Self::shutdown) has been called: the receiver then answers
    /// every delivery 503.
    #[must_use]
    pub fn is_shutting_down(&self) -> bool {
        self.stop.is_set()
    }

    /// The targets there are now; with `live`, without those of a key that has expired
    /// or is being revoked.
    fn registrations(&self, live: bool) -> Vec<Registration> {
        match &self.api {
            Some(api) => api.registrations(live),
            None => self.statics.clone(),
        }
    }

    /// How each target is doing: the static ones in the order they were added, then
    /// those registered over HTTP and adopted.
    #[must_use]
    pub fn targets(&self) -> Vec<TargetStatus> {
        self.registrations(true)
            .into_iter()
            .map(|registration| {
                let (queued, in_flight, delivered, dropped) = registration.target.counters();
                TargetStatus {
                    id: registration.target.id.clone(),
                    owner: registration.owner,
                    host: registration.target.url.host().to_owned(),
                    queued,
                    in_flight,
                    delivered,
                    dropped,
                }
            })
            .collect()
    }

    /// Stops the relay: the receiver answers every delivery from now on with 503
    /// ([`WebhookError::ShuttingDown`]), and the deliveries already queued get up to
    /// `timeout` to be sent. The spec does not say whether the bank delivers again after
    /// a 503: if it does, the next instance of your app takes the event. What is not sent
    /// by then is dropped (counted in [`TargetStatus::dropped`], with a `warn` event per
    /// target). Retries due after the timeout are not hurried: they are dropped too.
    ///
    /// A delivery the receiver is relaying while `shutdown` starts is either queued
    /// before `shutdown` takes the queues (and gets the timeout like the rest) or
    /// answered 503. It returns early when everything is sent, or when all that is
    /// left are retries due after the timeout.
    ///
    /// With [`relay_api`](crate::webhook::ReceiverBuilder::relay_api), changes of keys
    /// and targets are refused from now on ([`KeyError::ShuttingDown`], 503 over HTTP),
    /// and `shutdown` waits for one that is being saved, even past `timeout`: once it
    /// returns, the state file is not written again and its lock is released, so the next
    /// process may have it (see [`RelayApi::state_file`]). A `shutdown` whose future is
    /// dropped releases nothing: the relay keeps the file until it is dropped itself.
    ///
    /// Call it when your app stops, before the tokio runtime goes away. A second call
    /// waits for the first one to end, then finds nothing left to wait for. A receiver
    /// without relay targets stops accepting events too.
    pub async fn shutdown(&self, timeout: Duration) {
        let _one_at_a_time = self.shutting_down.lock().await;
        let deadline = Instant::now() + timeout;
        self.stop.flag.store(true, Ordering::SeqCst);
        if let Some(api) = &self.api {
            api.stop_changes();
        }
        // Every delivery that passed the stop check before the flag was set holds the
        // gate until its events are queued; once the gate is ours, all of them are,
        // and the target tasks may end (they are woken below).
        let gate = self.gate.write().await;
        *self
            .stop
            .deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(deadline);
        drop(gate);
        // Also those of an expired key: their tasks have to end too.
        let targets: Vec<Arc<Target>> = self
            .registrations(false)
            .into_iter()
            .map(|registration| registration.target)
            .collect();
        let workers: Vec<_> = targets
            .iter()
            .map(|target| {
                target.wake.notify_one();
                target.lock().worker.take()
            })
            .collect();
        for worker in workers {
            if let Some(mut worker) = worker
                && tokio::time::timeout_at(deadline, &mut worker)
                    .await
                    .is_err()
            {
                worker.abort();
                // Wait for the abort to land, so the task no longer touches the counts.
                let _ = worker.await;
            }
        }
        if let Some(api) = &self.api {
            // Later changes are refused, so the state file is not written after this.
            api.close().await;
        }
        for target in &targets {
            // Whatever is left was not sent: the task ran out of time, or its runtime
            // went away before it could.
            let mut state = target.lock();
            let lost = state.waiting.len() + state.in_flight;
            state.waiting.clear();
            state.in_flight = 0;
            state.dropped += u64::try_from(lost).unwrap_or(u64::MAX);
            let refused = state.refused.take(&target.id);
            drop(state);
            refused.for_each(Notice::write);
            if lost > 0 {
                tracing::warn!(
                    host = target.url.host(),
                    lost,
                    "monobank relay: deliveries not sent before the shutdown timeout were dropped"
                );
            }
        }
    }

    /// The static targets whose choice made in code does not want `event`, the body as
    /// the SDK parsed it. Asked once per event, and never with a lock held: it is the
    /// app's code.
    fn refused_in_code(&self, event: Option<&WebhookEvent>) -> Vec<&Arc<Target>> {
        self.statics
            .iter()
            .map(|registration| &registration.target)
            .filter(|target| !target.predicate_wants(event))
            .collect()
    }

    /// Gives `then` who gets the event `raw` (the body as the bank sent it) now: the
    /// targets, without `refused`, and the mailboxes with the keys whose devices pull it.
    /// With the HTTP API no target or key changes until `then` returns, so it must not
    /// wait, nor ask the relay for its targets.
    fn with_wanted<T>(
        &self,
        raw: &RawEvent<'_>,
        refused: &[&Arc<Target>],
        then: impl FnOnce(&[&Arc<Target>], Option<(&Mailboxes, &[KeyId])>) -> T,
    ) -> T {
        let wants = |target: &Arc<Target>| !refused.iter().any(|no| Arc::ptr_eq(no, target));
        if let Some(api) = &self.api {
            return api.with_wanted(raw, |targets, mailboxes, keys| {
                let targets: Vec<_> = targets.into_iter().filter(|t| wants(t)).collect();
                then(&targets, Some((mailboxes, keys)))
            });
        }
        let targets: Vec<_> = self
            .statics
            .iter()
            .filter(|registration| registration.filter.matches_raw(raw))
            .map(|registration| &registration.target)
            .filter(|target| wants(target))
            .collect();
        then(&targets, None)
    }

    /// Queues `event` for every target that wants it, once per event: what a receiver
    /// does with a new event before its handler runs.
    ///
    /// `headers` and `body` are the bank's request, already verified; `event` is the
    /// body as the SDK parsed it, or `None` when it could not. Filters read the body
    /// itself (protocol `relay/1`), so an event the SDK cannot parse still goes to the
    /// targets whose filter does not test the key it cannot read.
    ///
    /// For an event that no other store was asked about; [`relay_within`](Self::relay_within)
    /// takes the time its stores have left.
    pub(crate) async fn relay(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        event: Option<&WebhookEvent>,
        lease: Duration,
        arrived: Instant,
    ) -> std::result::Result<(), WebhookError> {
        let store_time = StoreTime::new(arrived);
        self.relay_within(headers, body, event, lease, arrived, &store_time)
            .await
    }

    /// [`relay`](Self::relay) with the time the record has for its answers.
    pub(crate) async fn relay_within(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        event: Option<&WebhookEvent>,
        lease: Duration,
        arrived: Instant,
        store_time: &StoreTime,
    ) -> std::result::Result<(), WebhookError> {
        if !self.has_targets() {
            return Ok(());
        }
        let raw = RawEvent::from_body(body);
        let refused = self.refused_in_code(event);
        // An event nobody wants costs no account check and no record. Who gets it is
        // decided again below, where it is queued: the targets may change meanwhile.
        let wanted = self.with_wanted(&raw, &refused, |targets, pulls| {
            !targets.is_empty() || pulls.is_some_and(|(_, keys)| !keys.is_empty())
        });
        if !wanted {
            return Ok(());
        }
        let known_key = known_key(event, body);
        let known = known_key
            .as_deref()
            .and_then(|key| self.known.get(key, arrived));
        // Its handler failed, or it is of an account nobody dedups for.
        if known == Some(State::Done) {
            return Ok(());
        }
        let Some(hops) = hops_below_the_limit(headers) else {
            if known == Some(State::Waiting) {
                return Ok(());
            }
            return self
                .note_skipped(known_key, lease, arrived, store_time)
                .await;
        };
        // The receiver checked the signature, so `X-Sign` is there.
        let Some(x_sign) = headers.get("x-sign").cloned() else {
            return Ok(());
        };
        match self.accounts.whose(raw.account.as_deref(), arrived).await {
            Whose::Relayed => {}
            Whose::Other => {
                tracing::debug!(
                    "monobank relay: an event of an account outside the relayed accounts was \
                     processed but not relayed"
                );
                return Ok(());
            }
            // Not lost yet: a redelivery may go to the next process.
            Whose::Untold(_) if self.is_shutting_down() => {
                return Err(WebhookError::ShuttingDown);
            }
            // One for each event, as for one that a full queue drops.
            Whose::Untold(why) => {
                Notice::Untold(why).write();
                return Ok(());
            }
        }
        let runtime = Handle::try_current().map_err(|_| WebhookError::handler(NoRuntime))?;
        if self.is_shutting_down() {
            return Err(WebhookError::ShuttingDown);
        }
        // Recorded so that a redelivery after a failed handler is not relayed again.
        // Claimed outside the gate: the record's store may hang, and `shutdown` must not
        // wait for it past its timeout.
        // An event the SDK could not parse, or could not when the relay was made (the state
        // of a payment), keeps the record key it had then: one store may already hold it.
        let key = match event {
            Some(WebhookEvent::Payment(_) | WebhookEvent::Unparsed(_)) | None => {
                Relayed::Unparsed(body)
            }
            Some(event) => Relayed::Event(event),
        };
        let claimed = store_time
            .run(async { Ok(claim(&*self.record, key, lease).await) })
            .await
            .map_err(WebhookError::Deduper)?;
        let record = match claimed {
            Ok(Delivery::New(record)) => record,
            // Relayed already.
            Ok(Delivery::Duplicate) => {
                self.set_known(known_key, State::Done, arrived);
                return Ok(());
            }
            // `InProgress` too: another delivery is relaying it, or took the record and
            // never got to the queue (its claim came back too late). 503 brings the event
            // again, where a 200 could lose it for the targets.
            Err(error) => return Err(error),
        };
        let forward = Arc::new(Forward {
            body: body.to_vec(),
            x_sign,
            x_key_id: headers.get("x-key-id").filter(|id| !id.is_empty()).cloned(),
            hops: hops + 1,
        });
        // Held from the stop check to the last `enqueue`, with no await in between:
        // `shutdown` takes the write side after setting the flag, so an event never
        // lands in a queue nobody drains, and it waits only for synchronous code.
        let gate = self.gate.read().await;
        if self.is_shutting_down() {
            drop(gate);
            free(record, store_time).await;
            return Err(WebhookError::ShuttingDown);
        }
        // Picked and queued in one step: a target replaced meanwhile is either still
        // there and gets the event, or gone, and the new one gets it.
        let mut notices = Notices::default();
        let queued = self.with_wanted(&raw, &refused, |targets, pulls| {
            let mut queued = false;
            for target in targets {
                queued |= self.enqueue(target, &forward, &runtime, &mut notices);
            }
            if let Some((mailboxes, keys)) = pulls {
                queued |= mailboxes.push(keys, &forward, Instant::now(), &mut notices);
            }
            queued
        });
        drop(gate);
        // Written now that nothing is locked.
        drop(notices);
        if queued {
            self.set_known(known_key, State::Done, arrived);
            // Without it the event would go out again after a restart, so it has time also
            // when the claims took all of theirs.
            let confirm = async {
                record.confirm().await;
                Ok(())
            };
            if let Err(error) = store_time.run_at_least(CONFIRM_TIME, confirm).await {
                tracing::warn!(
                    %error,
                    "monobank relay: an event was queued but could not be recorded; another \
                     process, or this one after a restart, may pass its redelivery on again"
                );
            }
        } else {
            // Nobody wants it any more. As with an event nobody wanted from the start,
            // no record stays, so a redelivery goes to whoever wants it then.
            free(record, store_time).await;
        }
        Ok(())
    }

    /// Whether a delivery with these headers may be passed on after all when its event is
    /// a duplicate: see [`relay_skipped`](Self::relay_skipped).
    pub(crate) fn may_relay_skipped(&self, headers: &HeaderMap) -> bool {
        self.has_targets() && hops_below_the_limit(headers).is_some()
    }

    /// [`relay`](Self::relay) for a duplicate: an event that was not passed on because of
    /// its hop count is passed on when it comes again with a lower one. The record of
    /// relayed events holds for this too: once it is passed on, it is not again.
    ///
    /// A repeat of an event that is done must not fail because the record's store cannot be
    /// reached, so an error is the answer only for an event known to be waiting.
    pub(crate) async fn relay_skipped(
        &self,
        headers: &HeaderMap,
        body: &[u8],
        event: &WebhookEvent,
        lease: Duration,
        arrived: Instant,
        store_time: &StoreTime,
    ) -> std::result::Result<(), WebhookError> {
        if !self.may_relay_skipped(headers) {
            return Ok(());
        }
        let Some(key) = known_key(Some(event), body) else {
            return Ok(());
        };
        let waiting = match self.known.get(&key, arrived) {
            Some(State::Done) => false,
            Some(State::Waiting) => true,
            // Another process, or this one before a restart, may have kept it.
            None => match self.was_skipped(&key, lease, store_time).await {
                Ok(skipped) => skipped,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "monobank relay: the record could not be asked about a repeated event; \
                         it is taken as done"
                    );
                    false
                }
            },
        };
        if !waiting {
            return Ok(());
        }
        self.relay_within(headers, body, Some(event), lease, arrived, store_time)
            .await
    }

    fn set_known(&self, key: Option<String>, state: State, now: Instant) {
        if let Some(key) = key {
            self.known.set(key, state, now);
        }
    }

    /// Keeps in the relay's record that the event `key` was not passed on because of its hop
    /// count, and warns, once for each event. The store has to keep it before the receiver
    /// confirms the event, so its failure is the delivery's.
    async fn note_skipped(
        &self,
        key: Option<String>,
        lease: Duration,
        now: Instant,
        store_time: &StoreTime,
    ) -> std::result::Result<(), WebhookError> {
        // An event without an id is always new, and there is nothing to keep.
        let new = match key {
            None => true,
            Some(key) => {
                let entry = format!("{SKIPPED_PREFIX}{key}");
                let found = store_time
                    .run(self.record.claim(&entry, lease))
                    .await
                    .map_err(WebhookError::Deduper)?;
                let new = found != Claim::Done;
                // Also when another delivery is at it: that one may only be looking.
                if new {
                    store_time
                        .run(self.record.confirm(&entry))
                        .await
                        .map_err(WebhookError::Deduper)?;
                }
                self.known.set(key, State::Waiting, now) && new
            }
        };
        if new {
            tracing::warn!(
                "monobank relay: a delivery at the hop limit, or with a malformed hop count, \
                 is not passed on; its event is when it comes again with fewer hops, unless \
                 it was passed on before"
            );
        }
        Ok(())
    }

    /// Whether [`note_skipped`](Self::note_skipped) kept the event `key`. The store can only
    /// be asked with a claim, which is freed again.
    async fn was_skipped(
        &self,
        key: &str,
        lease: Duration,
        store_time: &StoreTime,
    ) -> Result<bool> {
        let entry = format!("{SKIPPED_PREFIX}{key}");
        // `InProgress`: another duplicate is looking. What was kept would be `Done`, since it
        // is kept before the event is confirmed and so before it has duplicates.
        let token = match store_time.run(self.record.claim(&entry, lease)).await? {
            Claim::Done => return Ok(true),
            Claim::Claimed(token) => token,
            _ => return Ok(false),
        };
        if let Err(error) = store_time.run(self.record.release(&entry, &token)).await {
            // Harmless: the claim runs out with its lease.
            tracing::debug!(%error, "monobank relay: a look into the record was not freed");
        }
        Ok(false)
    }

    /// Queues `forward` for `target`; whether it did.
    fn enqueue(
        &self,
        target: &Arc<Target>,
        forward: &Arc<Forward>,
        runtime: &Handle,
        notices: &mut Notices,
    ) -> bool {
        let Some(sender) = target.sender.as_ref().or(self.sender.as_ref()) else {
            return false;
        };
        let job = Job {
            forward: Arc::clone(forward),
            attempts: 0,
            not_before: Instant::now(),
            place: 0,
        };
        let mut state = target.lock();
        if state.removed || state.paused {
            return false;
        }
        notices.add(target.push(&mut state, job));
        // A task whose runtime went away (or that ended) is started again.
        if state.worker.as_ref().is_none_or(JoinHandle::is_finished) {
            state.worker = Some(runtime.spawn(deliver::run(
                Arc::clone(target),
                sender.clone(),
                Arc::clone(&self.stop),
                self.api.as_ref().map(Api::registry),
            )));
        }
        drop(state);
        target.wake.notify_one();
        true
    }
}

/// Frees the relay record of an event that was not queued, so that the bank's redelivery
/// of it is relayed.
async fn free(record: Pending<Relayed<'_>, &dyn Deduper>, store_time: &StoreTime) {
    let released = store_time
        .run(async { Ok(record.release().await) })
        .await
        .unwrap_or_else(|error| Err(WebhookError::Deduper(error)));
    if let Err(error) = released {
        tracing::warn!(
            %error,
            "monobank relay: the relay record of an event that was not queued could not be \
             released; its redelivery is relayed once the lease runs out"
        );
    }
}

/// The relay's record key of an event: the receiver's dedup key prefixed with
/// `relay|`, so one store can hold both. An event the SDK could not parse
/// ([`WebhookEvent::Unparsed`]) is `relay-body|<hex SHA-256 of the body>`, so the bank's
/// redeliveries of it are not relayed again.
enum Relayed<'a> {
    Event(&'a WebhookEvent),
    Unparsed(&'a [u8]),
}

impl DedupKey for Relayed<'_> {
    fn dedup_key(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::Event(event) => event
                .dedup_key()
                .map(|key| Cow::Owned(format!("relay|{key}"))),
            Self::Unparsed(body) => Some(Cow::Owned(format!(
                "relay-body|{}",
                super::event::hex(&Sha256::digest(body))
            ))),
        }
    }
}

/// Before the receiver's dedup key of an event that was not passed on because of its hop
/// count, in the relay's record.
/// Not the prefix of any other key, of this version or an earlier one (`relay|`,
/// `relay-body|`, the receivers' own): in a shared store the entry must never stand for an
/// event that was passed on or handled.
const SKIPPED_PREFIX: &str = "relay-hops|";

/// The receiver's dedup key of the event, by which [`Known`] and the entries of
/// [`SKIPPED_PREFIX`] tell events apart; `None` for an event without one.
fn known_key(event: Option<&WebhookEvent>, body: &[u8]) -> Option<String> {
    let key = match event {
        Some(event) => event.dedup_key()?.into_owned(),
        None => Relayed::Unparsed(body).dedup_key()?.into_owned(),
    };
    (!key.is_empty()).then_some(key)
}

/// The least time the record has to confirm an event that was queued.
const CONFIRM_TIME: Duration = Duration::from_secs(1);

/// The hops of a delivery that may be passed on.
fn hops_below_the_limit(headers: &HeaderMap) -> Option<u32> {
    incoming_hops(headers).filter(|&hops| hops < MAX_HOPS)
}

/// The most digits of a hop count: a number any implementation reads into 32 bits.
const MAX_HOPS_DIGITS: usize = 9;

/// `X-Mono-Relay-Hops` as it came: absent is 0; `None` when it is malformed (not
/// decimal digits, repeated, longer than [`MAX_HOPS_DIGITS`]).
fn incoming_hops(headers: &HeaderMap) -> Option<u32> {
    let mut values = headers.get_all(HOPS_HEADER).iter();
    let Some(value) = values.next() else {
        return Some(0);
    };
    if values.next().is_some() {
        return None;
    }
    let text = value.to_str().ok()?;
    if text.is_empty() || text.len() > MAX_HOPS_DIGITS || !text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    text.parse().ok()
}

fn invalid(message: &'static str) -> Error {
    Error::InvalidRequest(InvalidRequest::new(message))
}

/// The relay was called outside a tokio runtime, so it cannot start its tasks.
#[derive(Debug)]
struct NoRuntime;

impl fmt::Display for NoRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the webhook relay needs a tokio runtime to deliver events")
    }
}

impl std::error::Error for NoRuntime {}
