//! `GET /relay/v1/events/next`: a device behind NAT pulls its events (#169). The wire
//! is in plans/webhook-relay.md ("Pulling events").

use std::sync::Arc;
use std::time::Duration;

use http::StatusCode;
use tokio::time::Instant;

use super::super::Forward;
use super::super::filter::Filter;
use super::super::mailbox::{Cursor, MAX_WAIT, Mailboxes, Step};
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
/// percent-decoded (`+` is a space), as a form is.
pub(super) fn read_pull_query(query: Option<&str>) -> Result<PullQuery, Refusal> {
    let mut after = None;
    let mut wait = None;
    for pair in query
        .unwrap_or_default()
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let (Some(name), Some(value)) = (form_decode(name), form_decode(value)) else {
            return Err(Refusal::bad_request("the query has a malformed escape"));
        };
        match name.as_str() {
            "after" => {
                let cursor = Cursor::parse(&value)
                    .filter(|_| after.is_none())
                    .ok_or_else(|| {
                        Refusal::bad_request("the parameter \"after\" is not a cursor")
                    })?;
                after = Some(cursor);
            }
            "wait" => {
                let seconds = (wait.is_none()
                    && !value.is_empty()
                    && value.len() <= 2
                    && value.bytes().all(|c| c.is_ascii_digit()))
                .then(|| value.parse::<u64>().ok())
                .flatten()
                .filter(|&seconds| seconds <= MAX_WAIT)
                .ok_or_else(|| Refusal::bad_request("the parameter \"wait\" must be 0 to 25"))?;
                wait = Some(seconds);
            }
            _ => {}
        }
    }
    Ok(PullQuery {
        after,
        wait: wait.unwrap_or(0),
    })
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
                map.keys
                    .get(id)
                    .is_some_and(|key| !key.expired(now) && key.meta.scope.matches_raw(raw))
            })
            .collect()
    }

    /// The key's scope as it is now; `None` once it is revoked or expired.
    fn live_scope(&self, id: &KeyId) -> Option<Filter> {
        let now = self.now();
        self.read()
            .keys
            .get(id)
            .filter(|key| !key.expired(now))
            .map(|key| key.meta.scope.clone())
    }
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
        let Ok(epoch) = TargetId::random() else {
            return Answer::Refused(Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "the system's random number generator failed",
            ));
        };
        let started = Instant::now();
        let mailboxes = self.keys.mailboxes();
        let Some(turn) = mailboxes.begin(&id, started, || epoch.as_str().to_owned()) else {
            return Answer::Refused(pull_in_progress());
        };
        let deadline = started + Duration::from_secs(query.wait);
        let notify = turn.notify();
        loop {
            // Made before the look, so an event that comes after it wakes this pull.
            let woken = notify.notified();
            // Read before the mailbox is locked: a revocation locks the keys first, then
            // the mailboxes.
            let Some(scope) = self.keys.live_scope(&id) else {
                return Answer::Refused(key_gone());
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
                Step::Stopped => {
                    return Answer::Refused(Refusal::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "SHUTTING_DOWN",
                        "the relay is stopping",
                    ));
                }
                Step::Empty(cursor) => {
                    if Instant::now() >= deadline {
                        return Answer::NoEvent(cursor.to_string());
                    }
                }
            }
            tokio::select! {
                () = woken => {}
                () = tokio::time::sleep_until(deadline) => {}
            }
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
}
