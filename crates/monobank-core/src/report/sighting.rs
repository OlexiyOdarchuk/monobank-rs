//! What a webhook receiver saw in a signed body, kept until the bank's answer is known.

use std::fmt;

use http::HeaderMap;
use serde::de::DeserializeOwned;

use super::{Action, Via, webhook, webhook_unknown_type};

/// The answers a report can name. One of another status (503: the handler did not run) is
/// not reported.
const ANSWERS: [u16; 3] = [200, 400, 500];

/// Something undocumented in a delivery, to be reported once the delivery is answered: a
/// report says what the bank got. Dropped, it reports nothing, which is right for a
/// delivery whose answer is not known (a handler that was cut, an application that answers
/// itself) or that needed no handler (a repeat, an event that is too old).
///
/// Make one only after the signature was checked. It copies the headers and the body; the
/// report takes names and JSON types from them. Internal to the SDK's crates.
#[doc(hidden)]
#[must_use = "it reports nothing until it is given the answer"]
pub struct Sighting(Box<dyn FnOnce(u16) + Send + Sync>);

impl fmt::Debug for Sighting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sighting")
    }
}

impl Sighting {
    pub(crate) fn new(report: impl FnOnce(u16) + Send + Sync + 'static) -> Self {
        tracing::trace!(
            target: "monobank::report",
            "monobank: a signed webhook has something to report once it is answered"
        );
        Self(Box::new(report))
    }

    /// Of a body the receiver could not read into its model `T`.
    pub fn unread<T: DeserializeOwned>(
        kind: &'static str,
        via: &Via,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Self {
        let (via, headers, body) = (via.clone(), headers.clone(), body.to_vec());
        Self::new(move |answer| {
            let action = match answer {
                200 => Action::Answered200ToOnUnparsed,
                400 => Action::Answered400,
                _ => Action::Answered500,
            };
            webhook::<T>(kind, &via, &headers, &body, answer, Some(action), false);
        })
    }

    /// Of a body read into `T`, if there may be something to report: a value kept as
    /// `Unknown`, or, with `autoreport`, fields the model does not have.
    #[must_use]
    pub fn read<T: DeserializeOwned>(
        kind: &'static str,
        via: &Via,
        headers: &HeaderMap,
        body: &[u8],
        saw_unknown: bool,
    ) -> Option<Self> {
        if !saw_unknown && !super::may_have_new_fields::<T>(kind) {
            return None;
        }
        let (via, headers, body) = (via.clone(), headers.clone(), body.to_vec());
        Some(Self::new(move |answer| {
            webhook::<T>(kind, &via, &headers, &body, answer, None, saw_unknown);
        }))
    }

    /// Of an event of the type `value`, at `path`, which the SDK does not know. Reported
    /// if it was answered 200.
    pub fn of_unknown_type(
        kind: &'static str,
        via: &Via,
        headers: &HeaderMap,
        body: &[u8],
        path: &'static str,
        value: &str,
    ) -> Self {
        let (via, headers, body) = (via.clone(), headers.clone(), body.to_vec());
        let value = value.to_owned();
        Self::new(move |answer| {
            if answer == 200 {
                webhook_unknown_type(kind, &via, &headers, &body, path, &value);
            }
        })
    }

    /// Reports it, the delivery being answered with `status`. The answer does not wait:
    /// neither a large body nor a slow logger holds it back. Outside a tokio runtime the
    /// report is made at once.
    pub fn answered(self, status: u16) {
        if !ANSWERS.contains(&status) {
            return;
        }
        // The logger of this thread, which need not be the process's.
        let logger = tracing::dispatcher::get_default(Clone::clone);
        let report = move || tracing::dispatcher::with_default(&logger, || (self.0)(status));
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(report)),
            Err(_) => report(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// The logger, or whatever the report does, takes its time: the answer does not.
    #[tokio::test]
    async fn the_answer_does_not_wait_for_the_report() {
        let (go_on, wait) = mpsc::channel::<()>();
        let (given, reports) = mpsc::channel();
        let wait = std::sync::Mutex::new(wait);
        let sighting = Sighting::new(move |status| {
            wait.lock().unwrap().recv().unwrap();
            given.send(status).unwrap();
        });
        sighting.answered(200);
        assert!(reports.try_recv().is_err());
        go_on.send(()).unwrap();
        assert_eq!(reports.recv_timeout(Duration::from_secs(5)), Ok(200));
    }

    /// Only these answers are in the format shared with go-monobank-sdk and the Worker.
    #[test]
    fn an_answer_without_a_handler_run_is_not_reported() {
        for (status, given) in [(200, 1), (400, 1), (500, 1), (503, 0), (401, 0), (408, 0)] {
            let (send, reports) = mpsc::channel();
            Sighting::new(move |status| send.send(status).unwrap()).answered(status);
            assert_eq!(reports.iter().count(), given, "{status}");
        }
    }
}
