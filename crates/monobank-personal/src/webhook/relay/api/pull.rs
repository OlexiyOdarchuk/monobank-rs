//! `GET /relay/v1/events/next`: a device behind NAT pulls its events (#169). The wire
//! is in plans/webhook-relay.md ("Pulling events").

use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use tokio::time::Instant;

use super::super::Forward;
use super::super::filter::Filter;
use super::super::mailbox::{Cursor, MAX_WAIT, Mailboxes, NoTurn, Step};
use super::super::raw::RawEvent;
use super::super::registry::TargetId;
use super::credentials::Credential;
use super::keys::{KeyId, KeyStore};
use super::{Answer, Api, Refusal};

pub(super) const PATH_EVENTS: &str = "/relay/v1/events/next";
/// The answer's header with the cursor of the event, or the cursor for the next pull.
pub(super) const CURSOR_HEADER: &str = "x-mono-relay-cursor";

/// The query of a pull.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct PullQuery {
    pub(super) after: Option<Cursor>,
    pub(super) wait: u64,
}

/// Reads `after` and `wait`; other parameters are ignored. Names and values are
/// decoded as `application/x-www-form-urlencoded` (`+` is a space; `;` is an ordinary
/// character). The errors come in a fixed order, whatever the order of the pairs: a pair
/// that cannot be decoded (a broken `%` escape, or bytes that are not UTF-8), then
/// `after`, then `wait`.
pub(super) fn read_pull_query(query: Option<&str>) -> Result<PullQuery, Refusal> {
    let mut pairs = Vec::new();
    for pair in query
        .unwrap_or_default()
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (Some(name), Some(value)) = (form_decode(name), form_decode(value)) else {
            return Err(Refusal::bad_request("the query has a malformed escape"));
        };
        pairs.push((name, value));
    }
    let values = |wanted: &str| -> Vec<&str> {
        pairs
            .iter()
            .filter(|(name, _)| name == wanted)
            .map(|(_, value)| value.as_str())
            .collect()
    };
    let after = match values("after").as_slice() {
        [] => None,
        [value] => Some(Cursor::parse(value).ok_or_else(not_a_cursor)?),
        _ => return Err(not_a_cursor()),
    };
    let wait = match values("wait").as_slice() {
        [] => 0,
        [value] => read_wait(value).ok_or_else(bad_wait)?,
        _ => return Err(bad_wait()),
    };
    Ok(PullQuery { after, wait })
}

fn not_a_cursor() -> Refusal {
    Refusal::bad_request("the parameter \"after\" is not a cursor")
}

fn bad_wait() -> Refusal {
    Refusal::bad_request("the parameter \"wait\" must be 0 to 25")
}

/// One or two ASCII digits, 0 to [`MAX_WAIT`].
fn read_wait(value: &str) -> Option<u64> {
    if value.is_empty() || value.len() > 2 || !value.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|&seconds| seconds <= MAX_WAIT)
}

fn form_decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        match byte {
            b'%' => {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                out.push(u8::try_from(high * 16 + low).ok()?);
            }
            b'+' => out.push(b' '),
            byte => out.push(byte),
        }
    }
    String::from_utf8(out).ok()
}

fn pull_in_progress() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "PULL_IN_PROGRESS",
        "the key already has a pull waiting",
    )
    .waiting(Duration::from_secs(1))
}

fn shutting_down() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "SHUTTING_DOWN",
        "the relay is stopping",
    )
}

fn key_gone() -> Refusal {
    Refusal::forbidden()
}

impl KeyStore {
    pub(super) fn mailboxes(&self) -> Arc<Mailboxes> {
        Arc::clone(&self.read().mailboxes)
    }

    /// The keys with a mailbox that wants `raw`: held, not expired, their scope lets it
    /// through.
    pub(super) fn pull_keys(&self, raw: &RawEvent<'_>) -> Vec<KeyId> {
        let map = self.read();
        let now = self.now();
        map.mailboxes
            .keys()
            .into_iter()
            .filter(|id| {
                // Also while the key's revocation is being saved: no pull gets an event
                // then, and a failed save finds every one in the mailbox.
                map.held_or_revoking(id)
                    .is_some_and(|key| !key.expired(now) && key.meta.scope.matches_raw(raw))
            })
            .collect()
    }

    /// What a pull of the key may do now.
    fn access(&self, id: &KeyId) -> Access {
        let now = self.now();
        let map = self.read();
        match map.held_or_revoking(id) {
            Some(key) if key.expired(now) => Access::Gone,
            Some(_) if map.revoked.contains_key(id) => Access::Revoking,
            Some(key) => Access::Live(key.meta.scope.clone()),
            None => Access::Gone,
        }
    }
}

/// What a pull of a key may do: see [`KeyStore::access`].
enum Access {
    /// Look into the mailbox, with the key's scope as it is now.
    Live(Filter),
    /// The key's revocation is being saved: go on waiting, without a look.
    Revoking,
    /// Revoked or expired.
    Gone,
}

impl Api {
    /// Answers `GET /relay/v1/events/next`.
    pub(super) async fn pull(&self, credential: &Credential, query: Option<&str>) -> Answer {
        let Credential::Key(key) = credential else {
            return Answer::Refused(Refusal::new(
                StatusCode::FORBIDDEN,
                "FORBIDDEN",
                "only a relay key can pull events",
            ));
        };
        let query = match read_pull_query(query) {
            Ok(query) => query,
            Err(refusal) => return Answer::Refused(refusal),
        };
        let id = key.id.clone();
        let started = Instant::now();
        let mailboxes = self.keys.mailboxes();
        let new_epoch = || TargetId::random().ok().map(|id| id.as_str().to_owned());
        let turn = match mailboxes.begin(&id, started, new_epoch) {
            Ok(turn) => turn,
            Err(NoTurn::Busy) => return Answer::Refused(pull_in_progress()),
            Err(NoTurn::Stopped) => return Answer::Refused(shutting_down()),
            Err(NoTurn::NoEpoch) => {
                return Answer::Refused(Refusal::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "INTERNAL_ERROR",
                    "the system's random number generator failed",
                ));
            }
        };
        let deadline = started + Duration::from_secs(query.wait);
        let notify = turn.notify();
        // Where the last look ended: nothing that came after it was seen.
        let mut seen = None;
        loop {
            // Made before the look, so an event that comes after it wakes this pull.
            let woken = notify.notified();
            // Read before the mailbox is locked: a revocation locks the keys first, then
            // the mailboxes.
            let scope = match self.keys.access(&id) {
                Access::Live(scope) => scope,
                Access::Gone => return Answer::Refused(key_gone()),
                Access::Revoking => {
                    // A pull that had not looked yet is a new one: refused. One that
                    // waits gets no event, and its cursor covers none that came since.
                    let Some(cursor) = seen.take() else {
                        return Answer::Refused(key_gone());
                    };
                    if mailboxes.is_stopped() {
                        return Answer::Refused(shutting_down());
                    }
                    if Instant::now() >= deadline {
                        return Answer::NoEvent(cursor);
                    }
                    seen = Some(cursor);
                    let _ = tokio::time::timeout_at(deadline, woken).await;
                    continue;
                }
            };
            let step = turn.step(query.after.as_ref(), Instant::now(), |forward: &Forward| {
                scope.matches_raw(&RawEvent::from_body(&forward.body))
            });
            match step {
                Step::Event(cursor, forward) => {
                    return Answer::Event {
                        body: forward.body.clone(),
                        x_sign: forward.x_sign.clone(),
                        x_key_id: forward.x_key_id.clone(),
                        cursor: cursor.to_string(),
                    };
                }
                Step::Ahead => {
                    return Answer::Refused(Refusal::bad_request(
                        "the cursor is ahead of the relay",
                    ));
                }
                Step::Gone => return Answer::Refused(key_gone()),
                Step::Stopped => return Answer::Refused(shutting_down()),
                Step::Empty(cursor) => {
                    if Instant::now() >= deadline {
                        return Answer::NoEvent(cursor.to_string());
                    }
                    seen = Some(cursor.to_string());
                }
            }
            // Either way the loop looks once more: at the deadline that look answers.
            let _ = tokio::time::timeout_at(deadline, woken).await;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn read(query: &str) -> Result<PullQuery, String> {
        read_pull_query(Some(query)).map_err(|refusal| refusal.text.into_owned())
    }

    #[test]
    fn the_query_has_after_and_wait_and_ignores_the_rest() {
        assert_eq!(
            read(""),
            Ok(PullQuery {
                after: None,
                wait: 0
            })
        );
        assert_eq!(
            read_pull_query(None).ok(),
            Some(PullQuery {
                after: None,
                wait: 0
            })
        );
        assert_eq!(
            read("after=aaaaaaaaaaaaaaaa.3&wait=25&x=%zz"),
            Err("the query has a malformed escape".into()),
            "a pair that cannot be read is refused, whatever its name"
        );
        assert_eq!(
            read("x=1&&after=aaaaaaaaaaaaaaaa%2E3&wait=7"),
            Ok(PullQuery {
                after: Cursor::parse("aaaaaaaaaaaaaaaa.3"),
                wait: 7
            })
        );
        for wait in ["26", "100", "-1", "+1", " 1", "1.0", "", "007", "1e1"] {
            assert_eq!(
                read(&format!("wait={wait}")),
                Err("the parameter \"wait\" must be 0 to 25".into()),
                "{wait:?}"
            );
        }
        assert_eq!(read("wait=00").map(|q| q.wait), Ok(0), "two digits at most");
        assert!(read("wait=1&wait=1").is_err());
        assert_eq!(
            read("after=aaaaaaaaaaaaaaaa.1&after=aaaaaaaaaaaaaaaa.1"),
            Err("the parameter \"after\" is not a cursor".into())
        );
        assert!(
            read("after").is_err(),
            "a name with no value is an empty one"
        );
    }

    const ESCAPE: &str = "the query has a malformed escape";
    const AFTER: &str = "the parameter \"after\" is not a cursor";
    const WAIT: &str = "the parameter \"wait\" must be 0 to 25";

    #[test]
    fn errors_come_in_one_order_whatever_the_order_of_the_pairs() {
        for (pairs, want) in [
            (["wait=99", "after=x", "y=%zz"], ESCAPE),
            (["wait=99", "after=x", "y=%ff"], ESCAPE),
            (["wait=99", "after=x", "y=1"], AFTER),
            (["wait=99", "after=x", "after=x"], AFTER),
            (["wait=99", "wait=1", "y=1"], WAIT),
        ] {
            for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
                let query = order.map(|i| pairs[i]).join("&");
                assert_eq!(read(&query), Err(want.into()), "{query}");
            }
        }
    }

    #[test]
    fn the_query_is_decoded_as_a_form() {
        let cursor = Cursor::parse("aaaaaaaaaaaaaaaa.3");
        // `%ff` decodes to a byte that is not UTF-8: refused as an escape.
        assert_eq!(read("x=%ff"), Err(ESCAPE.into()));
        assert_eq!(read("x%ff=1"), Err(ESCAPE.into()));
        assert_eq!(read("x=%f"), Err(ESCAPE.into()));
        // `+` is a space and `%20` too; `%2B` is a plus: none belongs in a cursor.
        assert_eq!(read("after=aaaaaaaaaaaaaaaa.+3"), Err(AFTER.into()));
        assert_eq!(read("after=aaaaaaaaaaaaaaaa.%203"), Err(AFTER.into()));
        assert_eq!(read("after=aaaaaaaaaaaaaaaa.%2B3"), Err(AFTER.into()));
        assert_eq!(read("wait=+1"), Err(WAIT.into()));
        assert_eq!(read("wait=%31%30").map(|q| q.wait), Ok(10));
        assert_eq!(
            read("%61fter=aaaaaaaaaaaaaaaa.3").map(|q| q.after),
            Ok(cursor)
        );
        // `;` is an ordinary character: `wait=1;x=2` is one value, and not a number.
        assert_eq!(read("wait=1;x=2"), Err(WAIT.into()));
        assert_eq!(
            read("x=1;after=aaaaaaaaaaaaaaaa.3").map(|q| q.after),
            Ok(None)
        );
        assert_eq!(read("wait=0").map(|q| q.wait), Ok(0), "an explicit 0");
    }
}
