//! Receiving the company's webhook: the bank's POST for each new transaction of every
//! client who gave access.
//!
//! One webhook per company (per key), set with
//! [`Client::set_webhook`](crate::Client::set_webhook) (`POST /personal/corp/webhook`).
//! Its events are those of the personal API's webhook: the same body
//! (`{"type": "StatementItem", "data": {"account": ..., "statementItem": ...}}`), signed
//! the same way with the bank's key of `GET /bank/sync` (`X-Key-Id`, and `X-Sign` over
//! SHA-256 of the body; the spec `v261113` documents this for the corporate webhook).
//! So the receiver is `monobank-personal`'s [`Receiver`], re-exported here; its docs
//! show axum, Laravel for Rust and other frameworks. Build it with
//! [`corporate`](ReceiverBuilder::corporate), as below. `account` is an id from
//! [`ClientInfo::accounts`](crate::ClientInfo::accounts) or
//! [`ClientInfo::jars`](crate::ClientInfo::jars): map it to your client.
//!
//! What differs from the personal webhook (the spec):
//!
//! - When the webhook is set, the bank sends a test **POST without a body** (not a
//!   GET), with a 5 s timeout. The receiver answers it 200 itself: see
//!   [The bank's test POST](#the-banks-test-post). `GET` and `HEAD` are answered 405 with
//!   `Allow: POST`.
//! - The deduper's keys begin with `corporate|`, so a service that also has the personal
//!   webhook can keep both in one store.
//! - A failed delivery is tried at most 3 times (at once, after 60 s and after 600 s),
//!   and the webhook is never switched off. Delivery is not guaranteed: fetch the
//!   statements now and then.
//! - The same transaction can come more than once (retries, several accesses of one
//!   client); the receiver's deduper drops repeats.
//! - A signed event the SDK cannot parse reaches your handler as
//!   [`WebhookEvent::Unparsed`], answered 200 once the handler succeeds, as on the
//!   personal webhook (see `monobank-personal`'s webhook docs, "Events this SDK cannot
//!   read"). Store its body and send its report.
//! - Run the receiver in a task of its own, as below: the bank hangs up after 5 s and
//!   frameworks then drop the request's future. See `monobank-personal`'s webhook
//!   docs for why, and for 503 answers while the same event is being processed.
//!
//! To hand your handler only some clients' accounts, give their ids to
//! [`ReceiverBuilder::accounts`]: an event of any other account is answered 200 and
//! does not reach the handler ([`Delivery::OtherAccount`] from `receive`). The
//! callbacks of monoКЕП ([`parse_callback`](crate::signature::parse_callback)) come to
//! their own URL, carry no account and are not filtered.
//!
//! Mount the receiver at a path with a secret segment that outsiders cannot guess,
//! such as `/webhooks/monobank/corporate/<secret>` (see `monobank-personal`'s webhook
//! docs), and set that URL with `set_webhook`.
//!
//! ```no_run
//! use monobank_corporate::webhook::{HeaderMap, Receiver, WebhookError, WebhookEvent};
//!
//! /// One for the process: its clones share the bank's key and the deduper.
//! fn receiver() -> monobank_corporate::Result<Receiver> {
//!     Receiver::builder().corporate().build()
//! }
//!
//! async fn on_post(receiver: Receiver, headers: HeaderMap, body: Vec<u8>) -> u16 {
//!     // The bank's test POST when the webhook is set has no body: `handle` answers it
//!     // `Ok` without the handler.
//!     // A task of its own: it finishes even if the bank hangs up after 5 s.
//!     let result = tokio::spawn(async move {
//!         receiver
//!             .handle(&headers, &body, |event| async move {
//!                 if let WebhookEvent::StatementItem(event) = event {
//!                     println!("{:?}: {} kopiyky", event.account, event.statement_item.amount);
//!                 }
//!                 Ok::<_, std::convert::Infallible>(())
//!             })
//!             .await
//!     })
//!     .await
//!     .map_err(WebhookError::handler);
//!     match result {
//!         Ok(Ok(())) => 200,
//!         Ok(Err(error)) | Err(error) => error.status().as_u16(),
//!     }
//! }
//! ```
//!
//! # The bank's test POST
//!
//! [`Client::set_webhook`](crate::Client::set_webhook) makes the bank POST to the URL
//! with no body (so no `X-Sign` either) and wait 5 s; the spec says the call fails only
//! if that request cannot connect or times out. So serve the URL before you call
//! `set_webhook`. [`Receiver::handle`] and [`Receiver::receive`] (and `into_router`)
//! answer that POST 200 on their own, before the signature, so it costs no key fetch,
//! and it never reaches the handler, the deduper or the relay: `handle` returns `Ok`,
//! `receive` returns [`Delivery::Duplicate`] (answer 200 for both). It is neither a
//! forgery to reject nor a rejection to log: `on_rejected` is not called, and the only
//! trace is a `debug` event without data. No event has an empty body, so this lets
//! nothing through that the signature check would stop. Do not test for an empty body
//! yourself.

// The same receiver, so everything of personal's webhook module, and nothing else.
pub use monobank_personal::webhook::*;
