//! Redeliveries of webhooks with a deduper of your own: the table a database would
//! keep, its `Deduper`, and a receiver that uses it. Runs offline, with the testkit's
//! local bank and signer.
//!
//! ```sh
//! cargo run -p monobank --example webhook_dedup
//! cargo test -p monobank --example webhook_dedup
//! ```
//!
//! The pieces between `// region: name` and `// endregion` are shown on the
//! documentation site (webhooks in production).

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use monobank::personal::BoxFuture;
use monobank::webhook::{Claim, ClaimToken, Deduper};
use monobank_testkit::{MockMonobank, PersonalWebhookSigner, SignedBody, fixtures};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

// region: table
/// One row per webhook key, as a SQL table with `key` (unique), `token`, `state` and
/// `expires_at` would hold it. Times are offsets from a start the caller picks, so
/// the rules are tested without a clock.
#[derive(Default)]
struct Table {
    rows: HashMap<String, Row>,
}

struct Row {
    state: State,
    /// In progress: when the lease runs out. Done: when the key is forgotten.
    expires_at: Duration,
}

enum State {
    InProgress(ClaimToken),
    Done,
}

impl Table {
    /// `DELETE` the key's row if it has expired, then `INSERT ... ON CONFLICT DO
    /// NOTHING`: a free key is taken in one step, so two deliveries are never both
    /// processed.
    fn claim(&mut self, key: &str, token: ClaimToken, now: Duration, lease: Duration) -> Claim {
        if self.rows.get(key).is_some_and(|row| row.expires_at <= now) {
            self.rows.remove(key);
        }
        match self.rows.get(key) {
            Some(Row {
                state: State::Done, ..
            }) => Claim::Done,
            Some(Row {
                state: State::InProgress(_),
                ..
            }) => Claim::InProgress,
            None => {
                let row = Row {
                    state: State::InProgress(token.clone()),
                    expires_at: now + lease,
                };
                self.rows.insert(key.to_owned(), row);
                Claim::Claimed(token)
            }
        }
    }

    /// Upsert `done` for the dedup window. No token: the event was processed, even by
    /// a holder whose lease ran out.
    fn confirm(&mut self, key: &str, now: Duration, window: Duration) {
        let row = Row {
            state: State::Done,
            expires_at: now + window,
        };
        self.rows.insert(key.to_owned(), row);
    }

    /// `DELETE ... WHERE key = ? AND token = ? AND state = 'in-progress'`: only this
    /// claim, never a later one, never a done key.
    fn release(&mut self, key: &str, token: &ClaimToken) {
        let held = matches!(
            self.rows.get(key),
            Some(Row { state: State::InProgress(own), .. }) if own == token
        );
        if held {
            self.rows.remove(key);
        }
    }

    /// The scheduled cleanup, `DELETE ... WHERE expires_at <= now`: without it, done
    /// keys nobody asks about again would stay forever.
    fn sweep(&mut self, now: Duration) {
        self.rows.retain(|_, row| row.expires_at > now);
    }
}
// endregion

// region: deduper
/// The table behind a lock, as the `Deduper` a receiver calls. A real one runs the
/// SQL of `Table`'s comments against a database every instance shares.
struct TableDeduper {
    table: Mutex<Table>,
    started: Instant,
    /// How long a done key is kept: at least the bank's redelivery span.
    window: Duration,
}

impl TableDeduper {
    fn new(window: Duration) -> Self {
        Self {
            table: Mutex::default(),
            started: Instant::now(),
            window,
        }
    }

    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    /// Each change above is one step, so a panic elsewhere leaves the table whole:
    /// keep serving webhooks.
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Deduper for TableDeduper {
    fn claim<'a>(
        &'a self,
        key: &'a str,
        lease: Duration,
    ) -> BoxFuture<'a, monobank::Result<Claim>> {
        Box::pin(async move {
            // Unique across instances. A store that fails returns `Error::Deduper`,
            // which the receiver answers 503, so the bank delivers again later.
            let token = ClaimToken::random()?;
            let now = self.now();
            let mut table = self.table();
            // In one process the cleanup is cheap enough to run on every claim; a
            // database runs it on a schedule instead.
            table.sweep(now);
            Ok(table.claim(key, token, now, lease))
        })
    }

    fn confirm<'a>(&'a self, key: &'a str) -> BoxFuture<'a, monobank::Result<()>> {
        Box::pin(async move {
            self.table().confirm(key, self.now(), self.window);
            Ok(())
        })
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
        token: &'a ClaimToken,
    ) -> BoxFuture<'a, monobank::Result<()>> {
        Box::pin(async move {
            self.table().release(key, token);
            Ok(())
        })
    }
}
// endregion

#[cfg(not(test))]
#[tokio::main]
async fn main() -> Result {
    redelivery().await?;
    in_progress().await?;
    println!("a redelivery was dropped, and a delivery in progress was answered 503");
    Ok(())
}

/// A local bank, its signer, and a receiver with the table's deduper.
async fn setup() -> Result<(
    MockMonobank,
    PersonalWebhookSigner,
    monobank::personal::webhook::Receiver,
)> {
    let bank = MockMonobank::start().await;
    let signer = PersonalWebhookSigner::new()?;
    bank.mount_server_key(&signer).await;
    let key_client = monobank::personal::PublicClient::builder()
        .base_url(bank.base_url())
        .build()?;
    // region: receiver
    use monobank::personal::webhook::Receiver;

    let receiver = Receiver::builder()
        .key_client(key_client)
        // Done keys for a day: longer than the bank's redeliveries (60 and 600 s).
        .deduper(TableDeduper::new(Duration::from_secs(24 * 60 * 60)))
        // A claim left by a crash runs out before the bank's next try, 60 s later.
        .dedup_lease(Duration::from_secs(30))
        .build()?;
    // endregion
    Ok((bank, signer, receiver))
}

fn statement_post(signer: &PersonalWebhookSigner) -> Result<SignedBody> {
    let now = monobank::personal::Timestamp::now().as_second();
    let row = fixtures::statement_item("coffee", now, -4200);
    Ok(signer.sign(fixtures::statement_event("0", &row).to_string())?)
}

#[cfg_attr(test, tokio::test)]
async fn redelivery() -> Result {
    let (_bank, signer, receiver) = setup().await?;
    let post = statement_post(&signer)?;
    let runs = AtomicUsize::new(0);
    // The same delivery twice: the handler runs once, and both are answered 200.
    for _ in 0..2 {
        receiver
            .handle(&post.headers, &post.body, |_event| async {
                runs.fetch_add(1, Ordering::Relaxed);
                Ok::<_, Infallible>(())
            })
            .await?;
    }
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    Ok(())
}

#[cfg_attr(test, tokio::test)]
async fn in_progress() -> Result {
    let (_bank, signer, receiver) = setup().await?;
    let post = statement_post(&signer)?;
    // region: in_progress
    use monobank::webhook::Delivery;

    // `receive` claims the event and hands it over; nothing is confirmed yet.
    let Delivery::New(pending) = receiver.receive(&post.headers, &post.body).await? else {
        return Err("the first delivery is new".into());
    };
    // The bank's next try while the first is still being processed: 503, try later.
    match receiver.receive(&post.headers, &post.body).await {
        Err(error) => assert_eq!(error.status().as_u16(), 503),
        Ok(_) => return Err("a second delivery must wait".into()),
    }
    // Processed: confirm it, and every later delivery is a duplicate, answered 200.
    pending.confirm().await;
    let again = receiver.receive(&post.headers, &post.body).await?;
    assert!(matches!(again, Delivery::Duplicate));
    // endregion
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEASE: Duration = Duration::from_secs(30);
    const WINDOW: Duration = Duration::from_secs(600);

    fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn token(n: u64) -> ClaimToken {
        ClaimToken::from(n)
    }

    // The rules come from `Deduper`'s docs (monobank-core, webhook/dedup.rs): a free key
    // is claimed, an unexpired claim is in progress, a confirmed key is done for the
    // window, a release frees only its own claim, a lease that ran out frees the key.

    #[test]
    fn a_free_key_is_claimed_with_the_given_token() {
        let mut table = Table::default();
        assert_eq!(
            table.claim("k", token(1), at(0), LEASE),
            Claim::Claimed(token(1))
        );
    }

    #[test]
    fn a_claimed_key_is_in_progress_until_its_lease_runs_out() {
        let mut table = Table::default();
        table.claim("k", token(1), at(0), LEASE);
        assert_eq!(table.claim("k", token(2), at(29), LEASE), Claim::InProgress);
        // At now + lease the claim has run out, and a redelivery takes the key.
        assert_eq!(
            table.claim("k", token(3), at(30), LEASE),
            Claim::Claimed(token(3))
        );
    }

    #[test]
    fn a_confirmed_key_is_done_for_the_window_then_forgotten() {
        let mut table = Table::default();
        table.claim("k", token(1), at(0), LEASE);
        table.confirm("k", at(5), WINDOW);
        assert_eq!(table.claim("k", token(2), at(604), LEASE), Claim::Done);
        assert_eq!(
            table.claim("k", token(3), at(605), LEASE),
            Claim::Claimed(token(3))
        );
    }

    #[test]
    fn a_release_frees_the_key_for_the_next_delivery() {
        let mut table = Table::default();
        table.claim("k", token(1), at(0), LEASE);
        table.release("k", &token(1));
        assert_eq!(
            table.claim("k", token(2), at(1), LEASE),
            Claim::Claimed(token(2))
        );
    }

    #[test]
    fn a_late_release_never_frees_a_later_claim() {
        let mut table = Table::default();
        table.claim("k", token(1), at(0), LEASE);
        // The first holder's lease ran out and a redelivery claimed the key.
        table.claim("k", token(2), at(40), LEASE);
        table.release("k", &token(1));
        assert_eq!(table.claim("k", token(3), at(41), LEASE), Claim::InProgress);
    }

    #[test]
    fn a_release_never_undoes_a_confirm() {
        let mut table = Table::default();
        table.claim("k", token(1), at(0), LEASE);
        table.confirm("k", at(1), WINDOW);
        table.release("k", &token(1));
        assert_eq!(table.claim("k", token(2), at(2), LEASE), Claim::Done);
    }

    #[test]
    fn a_confirm_after_the_lease_ran_out_still_counts() {
        let mut table = Table::default();
        table.claim("k", token(1), at(0), LEASE);
        table.confirm("k", at(45), WINDOW);
        assert_eq!(table.claim("k", token(2), at(46), LEASE), Claim::Done);
    }

    #[test]
    fn keys_are_independent() {
        let mut table = Table::default();
        table.claim("a", token(1), at(0), LEASE);
        assert_eq!(
            table.claim("b", token(2), at(0), LEASE),
            Claim::Claimed(token(2))
        );
    }

    #[test]
    fn sweep_drops_only_expired_rows() {
        let mut table = Table::default();
        table.claim("claim", token(1), at(0), LEASE);
        table.claim("done", token(2), at(0), LEASE);
        table.confirm("done", at(0), WINDOW);
        table.sweep(at(30));
        assert!(!table.rows.contains_key("claim"));
        assert!(table.rows.contains_key("done"));
        table.sweep(at(600));
        assert!(table.rows.is_empty());
    }
}
